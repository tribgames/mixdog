//! The `tools` domain service: `tools/toolsStatus`, the readout of a thread's tool surface
//! (every catalog tool with its kind, measured usage and whether it is active now), ported from
//! Node's `toolsStatus` in `session-runtime/turn/agent-ops.mjs` and `toolRow` /
//! `toolSearchMatches` in `tool-catalog.mjs`. What the surface *is* (the catalog, the eager
//! tools, the discovered ones, the mode) is the session's: [`ToolSurfaceStatus`] supplies it.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_js::locale_compare;
use mixdog_protocol::ThreadId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// Canonical route order: the single surface order wherever tools serialize.
const ROUTE_TOOL_ORDER: [&str; 11] = ["explore", "find", "glob", "list", "grep", "code_graph", "read", "edit", "apply_patch", "shell", "task"];

/// Measured call counts (`MEASURED_TOOL_USAGE`); orders the unrouted tail.
const MEASURED_TOOL_USAGE: [(&str, u64); 14] = [
    ("read", 710),
    ("code_graph", 520),
    ("grep", 500),
    ("find", 480),
    ("glob", 460),
    ("list", 430),
    ("edit", 400),
    ("apply_patch", 400),
    ("agent", 330),
    ("shell", 81),
    ("cwd", 2),
    ("recall", 2),
    ("web_search", 2),
    ("web_fetch", 2),
];

const DESCRIPTION_MAX: usize = 220;

/// One tool of the catalog, as far as the readout looks at it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusTool {
    pub name: String,
    pub description: String,
    /// `annotations.agentHidden` is truthy.
    pub agent_hidden: bool,
    /// `annotations.mixdogKind`.
    pub mixdog_kind: Option<String>,
}

/// A thread's tool surface at the moment of the call.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusSurface {
    pub mode: String,
    /// The deferred catalog when the surface has one, else its eager tools.
    pub catalog: Vec<StatusTool>,
    /// Eager tool names and the deferred tools callable now.
    pub active: Vec<String>,
    /// Deferred tools the thread has discovered.
    pub discovered: Vec<String>,
    /// `getTools()` of the skills API: the names of the eager tools, the deferred catalog and the
    /// late deferred catalog, in that order, each once.
    pub listed: Vec<String>,
}

#[async_trait]
pub trait ToolSurfaceStatus: Send + Sync {
    /// The surface of `thread` (or of the current thread when none is named). An empty thread
    /// is first brought to the settings, so the list is what its first turn sends.
    async fn surface(&self, thread: Option<&ThreadId>) -> Result<StatusSurface, CoreError>;

    /// The surface `thread` holds now, read without changing the session (no reconcile).
    async fn peek(&self, thread: Option<&ThreadId>) -> Result<StatusSurface, CoreError> {
        self.surface(thread).await
    }

    /// The provider request `thread`'s next send would carry (`tools/toolsStatus` with `snapshot`): the
    /// surface's tool documents, the request's system texts and tools, and the body its route's codec
    /// encodes. A surface that cannot build requests refuses.
    async fn request_snapshot(&self, _thread: &ThreadId, _user_message: Option<&str>) -> Result<Value, CoreError> {
        Err(invalid("snapshot", "a surface that builds the thread's provider request"))
    }
}

pub struct ToolsService {
    surfaces: Arc<dyn ToolSurfaceStatus>,
}

impl ToolsService {
    pub fn new(surfaces: Arc<dyn ToolSurfaceStatus>) -> Self {
        Self { surfaces }
    }
}

#[async_trait]
impl DomainService for ToolsService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            "tools/toolsStatus" => {
                let (thread, query, snapshot, user_message) = parse_params(&req.params)?;
                // A snapshot hands out the whole system prompt and request; Node has no counterpart reachable from another
                // device, so only a client on this machine may ask for one.
                if (snapshot || user_message.is_some()) && req.ctx.origin != mixdog_protocol::Origin::Local {
                    return Err(CoreError::PermissionDenied { method: "tools/toolsStatus".into(), origin: req.ctx.origin });
                }
                // A snapshot is a read: it must not bring an empty thread to the current settings.
                let surface = if snapshot { self.surfaces.peek(thread.as_ref()).await? } else { self.surfaces.surface(thread.as_ref()).await? };
                let mut status = tools_status(&surface, &query);
                if snapshot {
                    let thread = thread.ok_or_else(|| invalid("threadId", "a thread for a snapshot"))?;
                    status["requestSnapshot"] = self.surfaces.request_snapshot(&thread, user_message.as_deref()).await?;
                }
                Ok(Reply::Value(status))
            }
            _ => Err(invalid("method", "tools/*")),
        }
    }

    fn methods(&self) -> &'static [&'static str] {
        &["tools/toolsStatus"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

fn parse_params(params: &Value) -> Result<(Option<ThreadId>, String, bool, Option<String>), CoreError> {
    let optional_string = |key: &str| match params.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(invalid(key, "string")),
    };
    let snapshot = match params.get("snapshot") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => return Err(invalid("snapshot", "boolean")),
    };
    let thread = optional_string("threadId")?.map(ThreadId::from);
    Ok((thread, optional_string("query")?.unwrap_or_default(), snapshot, optional_string("snapshotUserMessage")?))
}

fn clean(value: &str) -> &str {
    mixdog_js::js_trim(value)
}

fn tool_kind(tool: &StatusTool) -> &'static str {
    let name = clean(&tool.name);
    if name.starts_with("mcp__") {
        "mcp"
    } else if name.starts_with("skill:")
        || tool.mixdog_kind.as_deref() == Some("skill")
        || name == "Skill"
        || name.starts_with("skill_")
        || name == "skills_list"
        || name == "skill_view"
    {
        "skill"
    } else if tool.agent_hidden {
        "control"
    } else if ["edit", "apply_patch", "shell"].contains(&name) {
        "mutation"
    } else {
        "tool"
    }
}

fn measured_usage(name: &str) -> u64 {
    let name = clean(name);
    MEASURED_TOOL_USAGE.iter().find(|(n, _)| *n == name).map_or(0, |(_, u)| *u)
}

fn route_rank(name: &str) -> usize {
    let name = clean(name);
    ROUTE_TOOL_ORDER.iter().position(|n| *n == name).unwrap_or(usize::MAX)
}

/// `compactToolSearchDescription`: whitespace runs folded, cut to 220 UTF-16 units with `…`.
fn compact_description(value: &str) -> String {
    let text = mixdog_js::js_words(value).collect::<Vec<_>>().join(" ");
    if mixdog_js::utf16_len(&text) > DESCRIPTION_MAX { format!("{}…", mixdog_js::slice_utf16(&text, DESCRIPTION_MAX - 1)) } else { text }
}

/// `sortedNamesByMeasuredUsage`.
fn sorted_names<'a>(names: impl IntoIterator<Item = &'a String>) -> Vec<String> {
    let mut sorted: Vec<&String> = names.into_iter().collect();
    sorted.sort_by(|a, b| route_rank(a).cmp(&route_rank(b)).then_with(|| measured_usage(b).cmp(&measured_usage(a))).then_with(|| locale_compare(a, b)));
    sorted.into_iter().cloned().collect()
}

/// The reply of `tools/toolsStatus` for `surface` filtered by `query`.
pub fn tools_status(surface: &StatusSurface, query: &str) -> Value {
    let active: BTreeSet<&String> = surface.active.iter().filter(|n| !n.is_empty()).collect();
    let rows: Vec<(Map<String, Value>, String)> = surface
        .catalog
        .iter()
        .filter_map(|tool| {
            let name = clean(&tool.name);
            if name.is_empty() {
                return None;
            }
            let description = compact_description(&tool.description);
            let row = json!({
                "name": name,
                "kind": tool_kind(tool),
                "usage": measured_usage(name),
                "active": active.contains(&name.to_owned()),
                "description": description,
            });
            let Value::Object(row) = row else { unreachable!("object literal") };
            Some((row, format!("{name} {description}").to_lowercase()))
        })
        .collect();
    let kind = |row: &Map<String, Value>| row["kind"].as_str().unwrap_or_default().to_owned();
    let regular = rows.iter().filter(|(r, _)| !["mcp", "skill"].contains(&kind(r).as_str()));
    let count = regular.clone().count();
    let active_count = regular.filter(|(r, _)| r["active"] == Value::Bool(true)).count();
    let mcp = rows.iter().filter(|(r, _)| kind(r) == "mcp");
    let mcp_count = mcp.clone().count();
    let active_mcp = mcp.filter(|(r, _)| r["active"] == Value::Bool(true)).count();
    let needle = clean(query).to_lowercase();
    let tools: Vec<Value> =
        rows.into_iter().filter(|(_, haystack)| needle.is_empty() || haystack.contains(&needle)).map(|(row, _)| Value::Object(row)).collect();
    json!({
        "mode": surface.mode,
        "count": count,
        "activeCount": active_count,
        "mcpToolCount": mcp_count,
        "activeMcpToolCount": active_mcp,
        "tools": tools,
        "activeTools": sorted_names(active.iter().copied()),
        "discoveredTools": sorted_names(&surface.discovered),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A surface that builds the thread's provider request.
    struct Requests(StatusSurface);

    #[async_trait]
    impl ToolSurfaceStatus for Requests {
        async fn surface(&self, _: Option<&ThreadId>) -> Result<StatusSurface, CoreError> {
            Ok(self.0.clone())
        }
        async fn request_snapshot(&self, thread: &ThreadId, user_message: Option<&str>) -> Result<Value, CoreError> {
            Ok(json!({ "thread": thread.as_str(), "userMessage": user_message }))
        }
    }

    /// Only a client on this machine is given a snapshot; an SSH-forwarded or relayed one is refused, and keeps the plain readout.
    #[tokio::test]
    async fn a_snapshot_is_given_to_a_local_client_only() {
        use mixdog_core_api::call::CallContext;
        use mixdog_core_api::call::WindowRole;
        use mixdog_core_api::call::WindowScope;
        use mixdog_core_api::ids::ConnectionId;
        use mixdog_protocol::Origin;
        let surface = StatusSurface { mode: "lead".into(), ..StatusSurface::default() };
        let service = ToolsService::new(Arc::new(Requests(surface)));
        let from = |origin: Origin, params: Value| CoreRequest {
            method: Method("tools/toolsStatus"),
            params,
            op: None,
            ctx: CallContext::connection(ConnectionId(1), origin, Default::default()),
        };
        for (origin, given) in [(Origin::Local, true), (Origin::Ssh, false), (Origin::Relay, false)] {
            for params in [json!({"threadId": "t1", "snapshot": true}), json!({"threadId": "t1", "snapshotUserMessage": "hi"})] {
                match service.call(from(origin, params.clone())).await {
                    Ok(_) => assert!(given, "{origin:?} was given {params}"),
                    Err(CoreError::PermissionDenied { origin: refused, .. }) => assert!(!given && refused == origin, "{origin:?} refused {params}"),
                    Err(other) => panic!("{origin:?} {params}: {other:?}"),
                }
            }
            assert!(service.call(from(origin, json!({"threadId": "t1"}))).await.is_ok(), "{origin:?}: the plain readout");
        }
        // A local window's socket is a `Local` connection (its main or its server-role socket): it is given the snapshot as main gave it.
        for role in [WindowRole::Main, WindowRole::Server { connection_id: "c1".into() }] {
            let mut req = from(Origin::Local, json!({"threadId": "t1", "snapshot": true}));
            req.ctx = req.ctx.with_window(Some(WindowScope { id: "w1".into(), role: role.clone() }));
            assert!(service.call(req).await.is_ok(), "{role:?}: a local window is given the snapshot");
        }
    }
}
