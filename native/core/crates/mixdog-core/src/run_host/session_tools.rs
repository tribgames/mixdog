use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::coerce::{args_fit_schema, coerce_args_to_schema};
use mixdog_core_api::domain::approval::ActionKind;
use mixdog_core_api::domain::tool::{Freeform, StoredTool, Tool, ToolContext, ToolOutcome, ToolSpec};
use mixdog_js::{JsRegex, js_trim};
use mixdog_mcp::McpHub;
use mixdog_mcp::hub::normalize_scope;
use mixdog_mcp::mcp_glue::McpScopes;
use mixdog_mcp::scopes::ExtensionScopes;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::SessionSurface;
use mixdog_tools::policy::Withdrawal;
use mixdog_tools::policy::surface::{READONLY_FS_TOOL_NAMES, SessionClass};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::agent_variants::{VariantError, check_pool};
use super::assemble::SessionTools;
use super::tool_surface::{
    ROUTE_TOOL_ORDER, bind_edit_dialect, filter_model_edit_tool_names, fixed_surface_mode, lists_edit_tool, unused_model_edit_tool_name,
};
use mixdog_tools::fs::READ_LINE_NOTE;

type Tools = Vec<Arc<dyn Tool>>;

/// `BUILTIN_TOOLS` in definition order.
const BUILTIN: [&str; 8] = ["read", "edit", "shell", "task", "grep", "glob", "find", "list"];
const PATCH: &str = "apply_patch";
const CODE_GRAPH: &str = "code_graph";
/// `FILESYSTEM_TOOL_NAMES`.
const FILESYSTEM: [&str; 8] = ["code_graph", "find", "glob", "list", "grep", "read", "edit", "apply_patch"];
const TODO: &str = "todo";
const SKILL: &str = "Skill";
/// The bridge exposure's own tools: appended to a bridge surface whatever the policy lets through.
pub(super) const BRIDGE: [&str; 2] = ["load_tool", "call_tool"];
/// Rank of a tool the route order does not name.
const UNRANKED: usize = 10_000;

fn name(tool: &Arc<dyn Tool>) -> &str {
    &tool.spec().name
}

/// `SESSION_ROUTE_TOOL_RANK`: the route order, then the web tools.
pub(super) fn route_rank(name: &str) -> usize {
    ROUTE_TOOL_ORDER.iter().chain(&["web_search", "web_fetch"]).position(|n| *n == name).unwrap_or(UNRANKED)
}

fn rank(tool: &Arc<dyn Tool>) -> usize {
    route_rank(name(tool))
}

/// `orderSessionTools`: stable by route rank.
fn ordered(mut tools: Tools) -> Tools {
    tools.sort_by_key(rank);
    tools
}

/// `_dedupByName`: the first of each name; nameless tools are dropped.
fn dedup(tools: impl IntoIterator<Item = Arc<dyn Tool>>) -> Tools {
    let mut seen = HashSet::new();
    tools.into_iter().filter(|t| !name(t).is_empty() && seen.insert(name(t).to_owned())).collect()
}

fn named(pool: &[Arc<dyn Tool>], names: &[&str]) -> Tools {
    names.iter().filter_map(|n| pool.iter().find(|t| name(t) == *n).cloned()).collect()
}

fn is_builtin(name: &str) -> bool {
    BUILTIN.contains(&name) || name == PATCH || name == CODE_GRAPH
}

/// What a session's tool set is resolved from (`resolveSessionTools` and `finalizeSessionToolList`
/// inputs).
pub struct Resolve<'a> {
    /// The header's `toolSpec` (`full` when absent or unknown).
    pub tool_spec: Option<&'a Value>,
    /// The session's model: it decides whether `edit` or `apply_patch` is offered.
    pub model: &'a str,
    /// Skills are listed for the session's folder (a non-agent session carries `Skill` only then).
    pub skills_listed: bool,
    pub agent_owned: bool,
    pub schema_allowed: Option<&'a [String]>,
    pub disallowed: &'a [String],
}

/// The read-only filesystem tools in route order (`readOnlyFilesystemTools`): the explorer's list
/// and the `readonly` spec's built-ins.
pub fn readonly_filesystem_tools(pool: &[Arc<dyn Tool>]) -> Tools {
    all_builtin(pool).into_iter().filter(|t| READONLY_FS_TOOL_NAMES.contains(&name(t))).collect()
}

/// `ALL_BUILTIN_SESSION_TOOLS`.
fn all_builtin(pool: &[Arc<dyn Tool>]) -> Tools {
    ordered(dedup(named(pool, &BUILTIN).into_iter().chain(named(pool, &[PATCH])).chain(named(pool, &[CODE_GRAPH]))))
}

const STANDALONE_ORDER: &[&str] = &[
    "load_tool",
    "Skill",
    "session",
    "web_search",
    "web_fetch",
    "local_fetch",
    "image_fetch",
    "memory",
    "recall",
    "code_graph",
    "browser",
    "browser_devtools",
    "computer",
    "terminal",
    "office",
    "media",
    "tidy",
    "visualize",
    "worktree",
    "explore",
    "setup",
    "ask_user",
    "handoff_user",
    "react",
    "goal",
    "agent",
];

pub fn internal_tools(pool: &[Arc<dyn Tool>]) -> Tools {
    let mut tools: Tools = pool
        .iter()
        .filter(|t| t.spec().public && (!is_builtin(name(t)) || name(t) == CODE_GRAPH) && ![TODO, "call_tool"].contains(&name(t)))
        .cloned()
        .collect();
    tools.sort_by_key(|t| STANDALONE_ORDER.iter().position(|n| *n == name(t)).unwrap_or(STANDALONE_ORDER.len()));
    tools
}

pub(super) fn offers_apply_patch(model: &str) -> bool {
    unused_model_edit_tool_name(model) == "edit"
}

/// Takes the line-edit note out of `read` for a model offered `apply_patch`, which takes no line numbers. Only for
/// definitions being given now, never a stored list's.
pub(super) fn drop_read_line_note(docs: &mut [Value], model: &str) {
    if !offers_apply_patch(model) {
        return;
    }
    for doc in docs.iter_mut().filter(|doc| doc.get("name").and_then(Value::as_str) == Some("read")) {
        let Some(description) = doc.get("description").and_then(Value::as_str) else { continue };
        doc["description"] = Value::String(description.replace(READ_LINE_NOTE, ""));
    }
}

pub fn session_doc(pool: &[Arc<dyn Tool>], tool: &Arc<dyn Tool>) -> Value {
    // The tool's stored entry: payload and publisher together, the unit every stored catalog holds.
    let mut doc = tool.stored().encode();
    if let Some(freeform) = tool.freeform() {
        doc["freeformDescription"] = json!(freeform.description);
        doc["freeform"] = freeform.grammar.clone();
    }
    if name(tool) == CODE_GRAPH || !internal_tools(pool).iter().any(|internal| name(internal) == name(tool)) {
        return doc;
    }
    let mut projected = Map::new();
    projected.insert("name".to_owned(), doc["name"].clone());
    projected.insert("description".to_owned(), Value::String(doc.get("description").and_then(Value::as_str).unwrap_or_default().to_owned()));
    projected.insert(
        "inputSchema".to_owned(),
        doc.get("inputSchema").filter(|schema| !schema.is_null()).cloned().unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
    );
    projected.insert("annotations".to_owned(), doc.get("annotations").cloned().unwrap_or_else(|| json!({})));
    Value::Object(projected)
}

/// The tools a session's spec resolves to, in the order they are sent. `mcp` are the connected
/// servers' tools.
pub fn resolve(pool: &[Arc<dyn Tool>], mcp: Tools, request: &Resolve<'_>) -> Tools {
    static SEARCH: std::sync::LazyLock<JsRegex> = std::sync::LazyLock::new(|| JsRegex::new_static("search", "i"));
    let builtin = all_builtin(pool);
    // `_getMcpTools`: the MCP tools and the internal ones, sorted by code point (UTF-8 byte order).
    let mut merged = mcp;
    merged.extend(internal_tools(pool));
    merged.sort_by(|a, b| name(a).cmp(name(b)));
    let skill_tools: Tools = if request.agent_owned || request.skills_listed { named(pool, &[SKILL]) } else { Vec::new() };
    let readonly = readonly_filesystem_tools(pool);
    let with = |lists: &[&Tools]| ordered(dedup(lists.iter().flat_map(|l| l.iter().cloned())));

    let base = match request.tool_spec {
        Some(Value::Array(tags)) if tags.is_empty() => dedup(skill_tools.clone()),
        Some(Value::Array(tags)) if tags.iter().any(|t| t.as_str() == Some("full")) => with(&[&builtin, &merged, &skill_tools]),
        Some(Value::Array(tags)) => {
            let mut chosen: Tools = Vec::new();
            for tag in tags {
                let tag = js_trim(&mixdog_js::value_to_string(tag)).to_owned();
                let by_names = |names: &[&str]| builtin.iter().filter(|t| names.contains(&name(t))).cloned().collect::<Tools>();
                match tag.as_str() {
                    "tools:filesystem" => chosen.extend(by_names(&FILESYSTEM)),
                    "tools:readonly" => chosen.extend(readonly.iter().cloned()),
                    "tools:shell" | "tools:analysis" => chosen.extend(by_names(&["shell", "task"])),
                    // Git runs in the shell; the managed worktrees are the deferred `worktree` tool's.
                    "tools:git" => {
                        chosen.extend(by_names(&["shell", "task"]));
                        chosen.extend(merged.iter().filter(|t| name(t) == mixdog_tools::git::WORKTREE_TOOL).cloned());
                    }
                    "tools:mcp" => chosen.extend(merged.iter().cloned()),
                    // Name-pattern match: `recall` is reached through `tools:mcp` only.
                    "tools:websearch" => chosen.extend(merged.iter().filter(|t| SEARCH.is_match(name(t))).cloned()),
                    other => mixdog_rt::node_stderr!("[session] unknown toolset id \"{other}\" (profile.tools); skipping"),
                }
            }
            with(&[&dedup(chosen), &skill_tools])
        }
        Some(Value::String(spec)) if spec == "mcp" => with(&[&merged, &skill_tools]),
        Some(Value::String(spec)) if spec == "readonly" => with(&[&readonly, &merged, &skill_tools]),
        _ => with(&[&builtin, &merged, &skill_tools]),
    };
    // `withTodoTool`: every session that has tools owns a step list.
    let no_tools = matches!(request.tool_spec, Some(Value::Array(tags)) if tags.is_empty());
    let base = if no_tools { base } else { dedup(base.into_iter().chain(named(pool, &[TODO]))) };
    // `filterModelEditTools`: only the edit dialect the model can call.
    let kept = filter_model_edit_tool_names(&base.iter().map(|t| name(t).to_owned()).collect::<Vec<_>>(), request.model);
    let base: Tools = base.into_iter().filter(|t| kept.iter().any(|k| k == name(t))).collect();
    finalize(base, request)
}

/// `finalizeSessionToolList`: the caller's allowlist and denylist, then the agent worker's
/// removal of the Lead-only control tools.
fn finalize(mut tools: Tools, request: &Resolve<'_>) -> Tools {
    if mixdog_mcp::skill_catalog::skills_disabled_by_env() {
        tools.retain(|t| name(t) != SKILL);
    }
    if let Some(allowed) = request.schema_allowed {
        tools.retain(|t| allowed.iter().any(|a| a.to_lowercase() == name(t).to_lowercase()));
    }
    tools.retain(|t| {
        let lower = name(t).to_lowercase();
        let gate = if matches!(lower.as_str(), "local_fetch" | "image_fetch") { "web_fetch" } else { lower.as_str() };
        !request.disallowed.iter().any(|d| d.eq_ignore_ascii_case(gate))
    });
    if request.agent_owned {
        tools.retain(|t| !SessionClass::Agent.denies_tool_name(name(t)));
        tools = ordered(tools);
    }
    tools
}

struct EditDialect {
    spec: ToolSpec,
    agent: Option<ToolSpec>,
    inner: Arc<dyn Tool>,
}

#[async_trait]
impl Tool for EditDialect {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn agent_spec(&self) -> Option<&ToolSpec> {
        self.agent.as_ref()
    }

    fn freeform(&self) -> Option<&Freeform> {
        self.inner.freeform()
    }

    fn outbound_kind(&self, args: &Value) -> Option<ActionKind> {
        self.inner.outbound_kind(args)
    }

    fn bot_outbound_kinds(&self, args: &Value, attended: bool) -> Vec<ActionKind> {
        self.inner.bot_outbound_kinds(args, attended)
    }

    fn outbound_question(&self, args: &Value, attended: bool) -> Option<ActionKind> {
        self.inner.outbound_question(args, attended)
    }

    async fn outbound_text(&self, args: &Value, cwd: &std::path::Path, limit: usize) -> Option<String> {
        self.inner.outbound_text(args, cwd, limit).await
    }

    fn settled_args(&self, args: &Value) -> Value {
        self.inner.settled_args(args)
    }

    async fn call(&self, ctx: &ToolContext, args: Value) -> ToolOutcome {
        self.inner.call(ctx, args).await
    }
}

/// `tool` as `model`'s session holds it: itself, or its dialect-bound twin when a definition of it has the token
/// (`held`: the session holds that edit tool).
fn bound_to_model(tool: Arc<dyn Tool>, model: &str, held: bool) -> Arc<dyn Tool> {
    let rewrite = |spec: &ToolSpec| bind_edit_dialect(&spec.description, model, held).map(|description| ToolSpec { description, ..spec.clone() });
    let spec = rewrite(tool.spec());
    let agent = tool.agent_spec().and_then(rewrite);
    if spec.is_none() && agent.is_none() {
        return tool;
    }
    Arc::new(EditDialect { spec: spec.unwrap_or_else(|| tool.spec().clone()), agent: agent.or_else(|| tool.agent_spec().cloned()), inner: tool })
}

/// The connected MCP servers' tools a session of MCP scope `scope` at `cwd` may see
/// (`getMcpTools(scopeId)` and `filterMcpToolsForSession`). `scope` is the header's `mcpScopeId`;
/// none is the default scope.
pub trait SessionMcp: Send + Sync + 'static {
    fn tools(&self, scope: Option<&str>, cwd: &Path) -> Tools;
    /// One reading of what the servers have published, as the judgement `(name, owner)` of whether `owner` (the server recorded
    /// with the stored definition of the MCP tool `name`) has withdrawn it (published a catalog without it). A server that is
    /// down or a scope that moved withdraws nothing.
    fn withdrawal(&self) -> Withdrawal {
        Arc::new(|_, _| false)
    }
    /// The tools and the withdrawal judgement of one reading. A source that can read both at once overrides this; the default
    /// reads them one after the other.
    fn read(&self, scope: Option<&str>, cwd: &Path) -> (Tools, Withdrawal) {
        (self.tools(scope, cwd), self.withdrawal())
    }
    /// Whether `scope` is on its first connect: the tools read now do not yet say what the scope has.
    fn connecting(&self, _scope: Option<&str>) -> bool {
        false
    }
    /// Returns once `scope`'s first connect settled or its startup budget passed: the tools read after it say what the
    /// scope has. A source with no connect to wait for returns at once.
    fn settled<'a>(&'a self, _scope: Option<&'a str>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async {})
    }
    /// Monotonic generation of the live MCP tool set for `(scope, cwd)`, when the source tracks one.
    /// `None` means callers compare live tool handles directly.
    fn tool_generation(&self, _scope: Option<&str>, _cwd: &Path) -> Option<u64> {
        None
    }
}

/// The `mcpScopeId` a header names, trimmed; none when it is absent, null or empty
/// (`normalizeMcpScopeId` reads those as the default scope).
pub(super) fn header_scope(header: &Header) -> Option<&str> {
    header.get("mcpScopeId").and_then(Value::as_str).map(js_trim).filter(|scope| !scope.is_empty())
}

/// Whether skills are listed for a folder (`skills.length` of `resolveSessionTools`).
/// Answered from a collection that is current (Node collects before it filters), so it is async;
/// a collection that fails is the error, not "none".
#[async_trait]
pub trait SkillsListed: Send + Sync + 'static {
    async fn any_for(&self, cwd: &Path) -> Result<bool, String>;
}

/// [`SessionMcp`] over the hub: the tools of every ready server of the session's scope whose own
/// extension scope admits the folder (`filterMcpToolsForCwd`). An agent's connectors never narrow
/// the list.
pub struct HubMcp {
    pub hub: Arc<McpHub>,
    /// The live `extensionScopes` setting.
    pub scopes: Arc<dyn Fn() -> ExtensionScopes + Send + Sync>,
    /// The scopes' connection work, waited for by a call of a tool whose server is still connecting.
    pub connects: Arc<dyn McpScopes>,
}

impl SessionMcp for HubMcp {
    fn tools(&self, scope: Option<&str>, cwd: &Path) -> Tools {
        self.hub.tools_for_cwd(&normalize_scope(scope), &(self.scopes)(), cwd)
    }

    fn withdrawal(&self) -> Withdrawal {
        let published = self.hub.published();
        Arc::new(move |name, owner| published.withdrawn(name, owner))
    }

    fn read(&self, scope: Option<&str>, cwd: &Path) -> (Tools, Withdrawal) {
        let (tools, published) = self.hub.read_for_cwd(&normalize_scope(scope), &(self.scopes)(), cwd);
        (tools, Arc::new(move |name, owner| published.withdrawn(name, owner)))
    }

    fn connecting(&self, scope: Option<&str>) -> bool {
        scope.is_some_and(|scope| !self.connects.first_connect_settled(scope))
    }

    fn settled<'a>(&'a self, scope: Option<&'a str>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
        Box::pin(async move {
            if let Some(scope) = scope {
                self.connects.await_initial(scope).await;
            }
        })
    }
}

/// The `tools` seam: a session's tools from its header and surface.
pub struct SessionToolBuilder {
    /// Every registered tool (`orch::register::tools` and the file, shell, git, web and graph tools).
    pool: Tools,
    mcp: Arc<dyn SessionMcp>,
    skills: Arc<dyn SkillsListed>,
}

impl SessionToolBuilder {
    /// The pool must give a delegated agent its `git` and `task` definitions (`check_pool`): a pool
    /// without them is refused here, not at an agent's first turn.
    pub fn new(pool: Tools, mcp: Arc<dyn SessionMcp>, skills: Arc<dyn SkillsListed>) -> Result<Self, VariantError> {
        check_pool(&pool)?;
        Ok(Self { pool, mcp, skills })
    }

    /// The tools the session sends: its spec's resolved set, in the order of the surface's active
    /// tools (the header's `tools`, after the deferred surface chose them), without what the
    /// provider's route rejected. A bridge surface adds the bridge's own tools.
    pub async fn tools(&self, header: &Header, surface: &SessionSurface) -> Result<SessionTools, String> {
        let cwd = header.get("cwd").and_then(Value::as_str).map(PathBuf::from).unwrap_or_default();
        let model = header.get("model").and_then(Value::as_str).map_or("", js_trim);
        let skills_listed = self.skills.any_for(&cwd).await?;
        // Read before the tools: a connect that settles in between leaves a list read while it was connecting.
        let connecting = self.mcp.connecting(header_scope(header));
        let listed = self.mcp.tools(header_scope(header), &cwd);
        let resolved = resolve(
            &self.pool,
            listed,
            &Resolve { tool_spec: header.get("toolSpec"), model, skills_listed, agent_owned: surface.agent_owned, schema_allowed: None, disallowed: &[] },
        );
        let bridge = if surface.bridge { named(&self.pool, &BRIDGE) } else { Vec::new() };
        let class = surface.session_class();
        let standalone: Tools = if class.policy().standalone_internal { internal_tools(&self.pool) } else { Vec::new() };
        let fixed = fixed_surface_mode(header.get("deferredProviderMode"), header.get("toolExposureMode"));
        let held_edit = lists_edit_tool(header, model);
        let skills_off = mixdog_mcp::skill_catalog::skills_disabled_by_env();
        let excluded: HashSet<&str> = surface.route_excluded.iter().map(|(name, _)| name.as_str()).collect();
        // First occurrence wins across resolved -> bridge -> standalone, matching `.chain().find()`.
        let mut live_by_name: HashMap<&str, &Arc<dyn Tool>> = HashMap::with_capacity(resolved.len() + bridge.len() + standalone.len());
        for tool in resolved.iter().chain(&bridge).chain(&standalone) {
            live_by_name.entry(name(tool)).or_insert(tool);
        }
        let mut stored_by_name: HashMap<&str, &Value> = HashMap::new();
        for doc in header.get("tools").and_then(Value::as_array).into_iter().flatten() {
            if let Some(tool_name) = doc.get("name").and_then(Value::as_str) {
                stored_by_name.entry(tool_name).or_insert(doc);
            }
        }
        // A tool switched off since the list was sent stays in it and is refused when called (`SessionSurface`).
        let tools: Tools = surface
            .active_tools
            .iter()
            .filter(|active| !excluded.contains(active.as_str()) && !class.denies_tool_name(active))
            .filter_map(|active| {
                let live = live_by_name.get(active.as_str()).copied().filter(|_| !skills_off || active != SKILL).cloned();
                let entry = stored_by_name.get(active.as_str()).copied();
                // Fixed surfaces keep the stored MCP definition even on reconnect. Bind it here, before any request
                // assembly, so a caller that doesn't run the boundary snapshot sees the same definition.
                if (live.is_none() || (fixed && active.starts_with("mcp__")))
                    && let Some(entry) = Self::stored_entry_from(&stored_by_name, active)
                {
                    let late = (connecting && live.is_none() && active.starts_with("mcp__")).then(|| Late {
                        mcp: self.mcp.clone(),
                        scope: header_scope(header).map(str::to_owned),
                        cwd: cwd.clone(),
                    });
                    let retained: Arc<dyn Tool> = Arc::new(Retained { late, ..Retained::new(entry).with_handler(live) });
                    return Some(if fixed { retained } else { bound_to_model(retained, model, held_edit) });
                }
                // The definition goes out as the session's list holds it, whatever build stored it.
                live.map(|tool| {
                    let tool = bound_to_model(tool, model, held_edit);
                    match entry {
                        Some(entry) => as_sent(tool, entry, surface.agent_owned, model, held_edit),
                        None => tool,
                    }
                })
            })
            .collect();
        let builtins = tools.iter().map(name).filter(|n| is_builtin(n)).map(str::to_owned).collect();
        // A `public: false` tool is in no list a model is sent, but a call the runtime rewrites onto it
        // (`web_fetch` to `local_fetch` / `image_fetch`) is dispatched by name, whatever the session.
        let unlisted = self.pool.iter().filter(|t| !t.spec().public).cloned();
        Ok(SessionTools { tools: tools.into_iter().chain(unlisted).collect(), builtins, agent: surface.agent_owned })
    }

    fn stored_entry_from(stored_by_name: &HashMap<&str, &Value>, active: &str) -> Option<StoredTool> {
        let doc = *stored_by_name.get(active)?;
        if !active.starts_with("mcp__") && doc.get("inputSchema").is_none() {
            return None;
        }
        Some(StoredTool::decode(doc))
    }
}

/// A tool the model holds an older definition of, run by the one served now: `spec` is what the session is sent, and a call is
/// checked against the current schema before it runs.
struct Outdated {
    entry: StoredTool,
    spec: ToolSpec,
    freeform: Option<Freeform>,
    /// The schema served now, where the session was sent another.
    current: Option<Value>,
    tool: Arc<dyn Tool>,
}

fn spec_of(tool: &Arc<dyn Tool>, agent: bool) -> &ToolSpec {
    if agent { tool.agent_spec().unwrap_or_else(|| tool.spec()) } else { tool.spec() }
}

/// `tool` with its calls checked against its own schema: the model may call it by one served no more.
pub(super) fn checked(tool: Arc<dyn Tool>, agent: bool) -> Arc<dyn Tool> {
    let spec = spec_of(&tool, agent).clone();
    Arc::new(Outdated { entry: tool.stored(), current: Some(spec.input_schema.clone()), spec, freeform: tool.freeform().cloned(), tool })
}

/// `tool` as the session was sent it: itself while `entry` still reads the same, else its handler under the stored definition.
#[allow(clippy::cmp_owned, reason = "the serialized schemas are compared: a reordered key moves the request's bytes, which Value equality does not see")]
fn as_sent(tool: Arc<dyn Tool>, entry: &Value, agent: bool, model: &str, held: bool) -> Arc<dyn Tool> {
    let live = spec_of(&tool, agent);
    let Some(schema) = entry.get("inputSchema") else { return tool };
    let stored = entry.get("description").and_then(Value::as_str).unwrap_or_default();
    let description = bind_edit_dialect(stored, model, held).unwrap_or_else(|| stored.to_owned());
    let freeform = Freeform::from_definition(entry).or_else(|| tool.freeform().cloned());
    let same_schema = live.input_schema.to_string() == schema.to_string();
    if live.description == description && same_schema && freeform.as_ref() == tool.freeform() {
        return tool;
    }
    let spec = ToolSpec { description, input_schema: schema.clone(), ..live.clone() };
    let current = (!same_schema).then(|| live.input_schema.clone());
    Arc::new(Outdated { entry: StoredTool::decode(entry), current, spec, freeform, tool })
}

#[async_trait]
impl Tool for Outdated {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn stored(&self) -> StoredTool {
        self.entry.clone()
    }

    fn freeform(&self) -> Option<&Freeform> {
        self.freeform.as_ref()
    }

    fn runnable(&self) -> bool {
        self.tool.runnable()
    }

    fn outbound_kind(&self, args: &Value) -> Option<ActionKind> {
        self.tool.outbound_kind(args)
    }

    fn bot_outbound_kinds(&self, args: &Value, attended: bool) -> Vec<ActionKind> {
        self.tool.bot_outbound_kinds(args, attended)
    }

    fn outbound_question(&self, args: &Value, attended: bool) -> Option<ActionKind> {
        self.tool.outbound_question(args, attended)
    }

    async fn outbound_text(&self, args: &Value, cwd: &std::path::Path, limit: usize) -> Option<String> {
        self.tool.outbound_text(args, cwd, limit).await
    }

    fn settled_args(&self, args: &Value) -> Value {
        self.tool.settled_args(args)
    }

    fn projection(&self) -> Option<&dyn mixdog_core_api::domain::tool::CallProjection> {
        self.tool.projection()
    }

    async fn call(&self, ctx: &ToolContext, mut args: Value) -> ToolOutcome {
        match self.current.as_ref().and_then(|current| misfit(&*self.tool, current, &mut args)) {
            Some(refusal) => Err(refusal),
            None => self.tool.call(ctx, args).await,
        }
    }
}

/// The answer to a call of `tool` whose `args`, as the tool reads them, do not fit the schema served now; a freeform call
/// carries its raw text, which no schema describes.
fn misfit(tool: &dyn Tool, current: &Value, args: &mut Value) -> Option<mixdog_core_api::domain::tool::ToolError> {
    if !args.is_object() {
        return None;
    }
    coerce_args_to_schema(args, current);
    if args_fit_schema(&tool.settled_args(args), current) {
        return None;
    }
    let name = &tool.spec().name;
    let reason = "the arguments do not fit the tool's current definition".to_owned();
    let text = format!(
        "Error: tool \"{name}\" was not run: {reason}, which changed since this conversation was given it. Call it again by its current input schema: {current}"
    );
    Some(mixdog_core_api::domain::tool::ToolError::new(mixdog_core_api::domain::tool::ToolErrorCode::InvalidArgs { field: String::new(), reason }, text))
}

/// A cached definition with a separate execution handler, if one is available.
struct Retained {
    entry: StoredTool,
    spec: ToolSpec,
    freeform: Option<Freeform>,
    handler: Option<Arc<dyn Tool>>,
    /// Where a server's tool with no handler is looked for when it is called: its server may still be connecting.
    late: Option<Late>,
}

/// The session's MCP scope and folder, as its tools were read with.
struct Late {
    mcp: Arc<dyn SessionMcp>,
    scope: Option<String>,
    cwd: PathBuf,
}

impl Retained {
    fn new(entry: StoredTool) -> Self {
        let spec = retained_spec(entry.stored());
        let freeform = Freeform::from_definition(entry.stored());
        Self { entry, spec, freeform, handler: None, late: None }
    }

    /// Whether the tool's server is connected once the scope's first connect, under way when the session's tools were
    /// read, settled. `false`: the call was cancelled meanwhile, the server is not connected after it, or the scope
    /// was not connecting then (the session holds no handler for another reason, which no wait changes).
    async fn connected_late(&self, cancel: &CancellationToken) -> bool {
        let Some(late) = &self.late else { return false };
        tokio::select! {
            biased;
            () = cancel.cancelled() => return false,
            () = late.mcp.settled(late.scope.as_deref()) => {}
        }
        late.mcp.tools(late.scope.as_deref(), &late.cwd).iter().any(|tool| name(tool) == self.spec.name)
    }

    fn with_handler(mut self, handler: Option<Arc<dyn Tool>>) -> Self {
        self.handler = handler;
        self
    }
}

/// The spec of a stored definition (`ToolSpec::definition` read back), so the request's bytes for it are the stored ones.
fn retained_spec(doc: &Value) -> ToolSpec {
    use mixdog_core_api::domain::tool::ToolAnnotations;
    let text = |key: &str| doc.get(key).and_then(Value::as_str).map(str::to_owned);
    let hints = doc.get("annotations");
    let flag = |key: &str| hints.and_then(|hints| hints.get(key)).and_then(Value::as_bool);
    ToolSpec {
        name: text("name").unwrap_or_default(),
        title: text("title"),
        aliases: Vec::new(),
        description: text("description").unwrap_or_default(),
        trigger: text("trigger"),
        public: doc.get("public") != Some(&Value::Bool(false)),
        input_schema: doc.get("inputSchema").cloned().unwrap_or_else(|| json!({})),
        annotations: ToolAnnotations {
            title: hints.and_then(|hints| hints.get("title")).and_then(Value::as_str).map(str::to_owned),
            read_only_hint: flag("readOnlyHint"),
            destructive_hint: flag("destructiveHint"),
            idempotent_hint: flag("idempotentHint"),
            open_world_hint: flag("openWorldHint"),
            compressible: flag("compressible"),
            compressible_lossless: flag("compressibleLossless"),
            agent_hidden: flag("agentHidden"),
        },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }
}

impl Retained {
    /// What a call is answered with: unavailable, with why.
    fn refusal(&self) -> mixdog_core_api::domain::tool::ToolError {
        let name = &self.spec.name;
        let (capability, reason) = if name.starts_with("mcp__") {
            ("mcp", format!("the MCP server of {name} is not connected right now"))
        } else {
            let successor = super::tool_surface::successor(name).map_or_else(String::new, |tool| format!("; {tool} took over its work"));
            ("tools", format!("the tool {name} is no longer registered{successor}"))
        };
        mixdog_core_api::domain::tool::ToolError::new(
            mixdog_core_api::domain::tool::ToolErrorCode::Unavailable { capability: capability.to_owned(), reason: reason.clone() },
            format!("Error: tool \"{name}\" is unavailable: {reason}."),
        )
    }
}

#[async_trait]
impl Tool for Retained {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// The entry as stored, publisher included: never rebuilt from the derived spec.
    fn stored(&self) -> StoredTool {
        self.entry.clone()
    }

    fn freeform(&self) -> Option<&Freeform> {
        self.freeform.as_ref()
    }

    fn outbound_kind(&self, args: &Value) -> Option<ActionKind> {
        self.handler.as_ref().and_then(|tool| tool.outbound_kind(args))
    }

    fn bot_outbound_kinds(&self, args: &Value, attended: bool) -> Vec<ActionKind> {
        self.handler.as_ref().map(|tool| tool.bot_outbound_kinds(args, attended)).unwrap_or_default()
    }

    fn outbound_question(&self, args: &Value, attended: bool) -> Option<ActionKind> {
        self.handler.as_ref().and_then(|tool| tool.outbound_question(args, attended))
    }

    async fn outbound_text(&self, args: &Value, cwd: &std::path::Path, limit: usize) -> Option<String> {
        self.handler.as_ref()?.outbound_text(args, cwd, limit).await
    }

    fn settled_args(&self, args: &Value) -> Value {
        self.handler.as_ref().map_or_else(|| args.clone(), |tool| tool.settled_args(args))
    }

    fn runnable(&self) -> bool {
        self.handler.as_ref().is_some_and(|tool| tool.runnable())
    }

    async fn call(&self, ctx: &ToolContext, args: Value) -> ToolOutcome {
        if let Some(tool) = &self.handler {
            return tool.call(ctx, args).await;
        }
        if !self.connected_late(&ctx.cancel).await {
            return Err(self.refusal());
        }
        // The call was judged with no connected tool (its permissions, its account, what it sends out): it is not run
        // on that judgement. The next request holds the connected tool, and the call made again is judged with it.
        let name = &self.spec.name;
        let reason = format!("the MCP server of {name} finished connecting just now");
        Err(mixdog_core_api::domain::tool::ToolError::new(
            mixdog_core_api::domain::tool::ToolErrorCode::Unavailable { capability: "mcp".to_owned(), reason: reason.clone() },
            format!("Error: tool \"{name}\" was not run: {reason}. Call it again."),
        ))
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use mixdog_core_api::domain::tool::{ToolAnnotations, ToolContext, ToolOutcome, ToolOutput, ToolSpec};
    use serde_json::json;

    use super::*;

    struct Stub(ToolSpec);

    #[async_trait]
    impl Tool for Stub {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
            Ok(ToolOutput::default())
        }
    }

    /// A tool that has a definition for delegated agents (its own, here: only that it has one counts).
    struct Agented(ToolSpec);

    #[async_trait]
    impl Tool for Agented {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn agent_spec(&self) -> Option<&ToolSpec> {
            Some(&self.0)
        }
        async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
            Ok(ToolOutput::default())
        }
    }

    fn spec_of(name: &str) -> ToolSpec {
        ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: String::new(),
            input_schema: json!({}),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        }
    }

    fn stub(name: &str) -> Arc<dyn Tool> {
        // `worktree` and `task` have the definition delegated agents are sent, as the real ones do.
        if matches!(name, "worktree" | "task") { Arc::new(Agented(spec_of(name))) } else { Arc::new(Stub(spec_of(name))) }
    }

    /// A scope whose connect settles when the test says so, with `tools` connected after it.
    struct Connecting {
        settled: tokio::sync::watch::Sender<bool>,
        tools: Tools,
    }

    impl SessionMcp for Connecting {
        fn tools(&self, _: Option<&str>, _: &Path) -> Tools {
            if *self.settled.borrow() { self.tools.clone() } else { Vec::new() }
        }
        fn settled<'a>(&'a self, _: Option<&'a str>) -> Pin<Box<dyn Future<Output = ()> + Send + 'a>> {
            let mut settled = self.settled.subscribe();
            Box::pin(async move {
                let _ = settled.wait_for(|settled| *settled).await;
            })
        }
    }

    /// A call of a server's tool the session holds while that server is still connecting waits for the connect, and one
    /// that connected before the call was made is found connected. A server that is not there after the connect, and a cancelled call, are not.
    #[tokio::test]
    async fn a_held_server_tool_called_while_its_server_connects_waits_for_the_connect() {
        let held = |mcp: &Arc<Connecting>| Retained {
            late: Some(Late { mcp: mcp.clone(), scope: Some("scope".into()), cwd: PathBuf::new() }),
            ..Retained::new(StoredTool::decode(&json!({ "name": "mcp__unity__scene", "inputSchema": {} })))
        };
        let mcp = Arc::new(Connecting { settled: tokio::sync::watch::channel(false).0, tools: vec![stub("mcp__unity__scene")] });
        let tool = held(&mcp);
        let cancel = CancellationToken::new();
        let mut connected = std::pin::pin!(tool.connected_late(&cancel));
        assert!(futures::poll!(connected.as_mut()).is_pending(), "the connect has not settled");
        mcp.settled.send_replace(true);
        assert!(connected.await);
        assert!(tool.connected_late(&cancel).await, "a server that connected while the model wrote its reply");

        let gone = Arc::new(Connecting { settled: tokio::sync::watch::channel(true).0, tools: Vec::new() });
        assert!(!held(&gone).connected_late(&cancel).await, "the server did not connect");
        let waiting = Arc::new(Connecting { settled: tokio::sync::watch::channel(false).0, tools: vec![stub("mcp__unity__scene")] });
        cancel.cancel();
        assert!(!held(&waiting).connected_late(&cancel).await, "a cancelled call waits no longer");
    }

    /// Takes a null as not sent, which its schema does not say.
    struct Lenient(ToolSpec);

    #[async_trait]
    impl Tool for Lenient {
        fn spec(&self) -> &ToolSpec {
            &self.0
        }
        fn settled_args(&self, args: &Value) -> Value {
            let mut args = args.clone();
            args.as_object_mut().expect("arguments").retain(|_, value| !value.is_null());
            args
        }
        async fn call(&self, _: &ToolContext, _: Value) -> ToolOutcome {
            Ok(ToolOutput::default())
        }
    }

    #[test]
    fn a_call_by_an_older_definition_is_judged_as_the_tool_itself_reads_it() {
        let input_schema =
            json!({ "type": "object", "properties": { "command": { "type": "string" }, "cwd": { "type": "string" } }, "additionalProperties": false });
        let live: Arc<dyn Tool> = Arc::new(Lenient(ToolSpec { input_schema: input_schema.clone(), ..spec_of("shell") }));
        let retained = Retained::new(StoredTool::decode(&live.spec().definition())).with_handler(Some(live.clone()));
        let dialect = EditDialect { spec: live.spec().clone(), agent: None, inner: live.clone() };
        for tool in [live.clone(), checked(live, false), Arc::new(retained), Arc::new(dialect)] {
            let mut sent = json!({ "command": "ls", "cwd": null });
            assert!(misfit(&*tool, &input_schema, &mut sent).is_none());
            assert_eq!(sent, json!({ "command": "ls", "cwd": null }), "the tool is given what was sent");
            assert!(misfit(&*tool, &input_schema, &mut json!({ "command": "ls", "cwd": 3 })).is_some());
        }
    }

    /// A conversation given an older `edit` or `grep` definition still makes every call the tools run as they are given it.
    #[test]
    fn the_file_tools_loose_arguments_pass_the_check_of_an_older_definition() {
        use mixdog_tools::fs::{EditTool, GrepTool, ReadState};
        let edit = |on: bool| {
            let state = Arc::new(ReadState::new(None));
            state.set_line_edits(on);
            Arc::new(EditTool::new().with_state(state)) as Arc<dyn Tool>
        };
        let passes = |tool: &Arc<dyn Tool>, mut args: Value| misfit(&**tool, &tool.spec().input_schema, &mut args).is_none();
        for on in [true, false] {
            for args in [
                json!({ "file_path": "a", "old_string": "x", "new_string": "y", "replace_all": null, "view": null, "edits": null, "op": null, "to": null }),
                json!({ "path": "a", "old_str": "x", "new_str": "y", "replace_all": "True", "note": 1 }),
                json!({ "file_path": "a", "new_string": "y" }),
                json!({ "file_path": "a", "op": "delete", "old_string": null }),
                json!({ "file_path": "a", "op": "move", "to": "b", "replace_all": null }),
                json!({ "file_path": "a", "op": "overwrite", "new_string": "y", "view": null }),
                json!({ "file_path": "a", "view": null, "edits": [{ "old_string": "x", "new_string": "y", "replace_all": null, "lines": null }] }),
            ] {
                assert!(passes(&edit(on), args.clone()), "line edits {on}: {args}");
            }
        }
        for args in [
            json!({ "file_path": "a", "view": null, "edits": [{ "lines": 5, "before": null, "after": null, "text": "x" }] }),
            json!({ "file_path": "a", "view": "#0A1B2C3D", "edits": [{ "lines": [5.0], "text": "x", "old_string": "was" }, { "after": 0, "text": "x" }, { "before": 3, "text": "x" }] }),
        ] {
            assert!(passes(&edit(true), args.clone()), "{args}");
        }
        assert!(passes(&edit(false), json!({ "file_path": "a", "old_string": "x", "new_string": "y", "view": "0A1B2C3D" })));
        assert!(!passes(&edit(true), json!({ "file_path": "a", "edits": [{ "lines": "5", "text": "x" }] })), "what the tool refuses is refused");
        let grep: Arc<dyn Tool> = Arc::new(GrepTool::new());
        for args in [
            json!({ "pattern": "x", "path": null, "glob": null, "context": null, "-i": null, "mode": null, "section": null }),
            json!({ "pattern": "x", "output_mode": "content_with_context", "head_limit": 5, "type": "rust" }),
            json!({ "pattern": "x", "root": "src", "limit": "20", "context": 500, "glob": ["*.rs", "*.ts"] }),
            json!({ "pattern": (0..12).map(|n| n.to_string()).collect::<Vec<_>>(), "path": "[\"a\", \"b\"]" }),
        ] {
            assert!(passes(&grep, args.clone()), "{args}");
        }
        assert!(!passes(&grep, json!({ "path": "src" })));
    }

    #[test]
    fn only_a_native_apply_patch_route_loses_reads_edit_note_and_reads_no_loader_name() {
        use mixdog_tools::fs::{ReadState, ReadTool};
        let state = Arc::new(ReadState::new(None));
        state.set_line_edits(true);
        let whole = ReadTool::new(None, None).with_state(state).spec().description.clone();
        assert!(whole.contains(READ_LINE_NOTE));
        for (model, stays) in [("gpt-6.3", false), ("openai/gpt-6", false), ("claude-opus-5", true), ("grok-5", true)] {
            let mut docs = [json!({ "name": "read", "description": whole })];
            drop_read_line_note(&mut docs, model);
            assert_eq!(docs[0]["description"].as_str().unwrap().contains(READ_LINE_NOTE), stays, "{model}");
        }
        let roster = super::super::deferred_manifest::build_deferred_tool_manifest(&[("office".to_owned(), String::new())]);
        let openai = super::super::deferred_manifest::name_loader("openai-oauth", &roster);
        assert!(!openai.contains("load_tool"));
        assert_eq!(super::super::deferred_manifest::name_loader("anthropic-oauth", &openai), roster);
    }
}
