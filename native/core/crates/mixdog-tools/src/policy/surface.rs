//! What a session may call at all: the refusals that come before any hook or
//! approval (the schema allowlist, the session's denied tools, a setting that
//! switched a tool off, a connector the agent or project does not mount, a
//! read-only session, and the Lead-only control tools of an agent worker).
//! The lists are today's, exactly.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::LazyLock;

use serde_json::Map;
use serde_json::Value;

use crate::exec::scan::JsRegex;
use crate::exec::scan::cs;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolSpec;

/// Tools a read-only session may call by name, whatever their annotations.
pub const READONLY_TOOL_NAMES: [&str; 10] = ["read", "list", "grep", "find", "glob", "code_graph", "web_search", "web_fetch", "recall", "Skill"];

/// The `tools:readonly` schema bundle (the file-system tools that only read).
pub const READONLY_FS_TOOL_NAMES: [&str; 6] = ["code_graph", "find", "glob", "list", "grep", "read"];

/// The exclusion group the tools that write files share (`edit`, `apply_patch` and the unlisted `write`): what marks a
/// tool as one that writes files.
pub const FILE_WRITE_GROUP: &str = "fs-write";

/// Tools that delegated sub-agents (`Agent` and `ReadOnlyAgent`) never get.
/// Distinct from the `agentHidden` annotation (which marks more tools and leaves
/// `agent` and `memory` visible); `recall` stays available.
pub const AGENT_DENIED_TOOLS: [&str; 7] = ["agent", "ask_user", "handoff_user", "session", "setup", "memory", "goal"];

const READ_ONLY_AGENT_DENIED_GROUPS: [&str; 1] = [FILE_WRITE_GROUP];

/// The four session classes whose base tool surface differs by policy.
///
/// Conditions outside this table stay separate:
/// - `react` is gated by `reaction_disabled` (bot home chat or room-seat session id, not strictly every `Bot` session).
/// - `agent` on `Lead`/`Bot` can be denied by workflow config (`delegatesAgents: false` or an empty `agents` list).
/// - `noFileEdits` on a `Bot` session's assigned agent denies the same [`FILE_WRITE_GROUP`] tools via `feature_denied_parts`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum SessionClass {
    /// Coding Lead session (the default when a header marks no agent owner).
    #[default]
    Lead,
    /// Bot-mode chat (including Mixy, bot home chats, and group-room seats).
    Bot,
    /// Writable delegated sub-agent / agent worker session.
    Agent,
    /// Delegated sub-agent / agent worker session with `noFileEdits: true`.
    ReadOnlyAgent,
}

/// Declared base tool-policy entry for one [`SessionClass`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SessionClassPolicy {
    pub class: SessionClass,
    /// The class's key in `harness.json` `classDisabledTools`/`classToolLoading` and in the harness tool catalog's `classLocked`.
    pub harness_key: &'static str,
    pub denied_tools: &'static [&'static str],
    pub denied_groups: &'static [&'static str],
    /// Whether `SessionToolBuilder` includes standalone internal tools as live dispatch candidates.
    pub standalone_internal: bool,
    /// The tools a new session of the class is sent in full from its first request (in this order); every other tool,
    /// each connector's among them, is listed as deferred and loaded on request. `harness.json` `classToolLoading` overrides it.
    pub eager_tools: &'static [&'static str],
}

/// Lead and Bot eager defaults. `agent` stays deferred in solo mode and `edit`/`apply_patch` follow the model's dialect,
/// both decided where the surface is built.
pub const LEAD_EAGER_TOOLS: [&str; 19] = [
    "explore",
    "find",
    "glob",
    "list",
    "grep",
    "code_graph",
    "read",
    "edit",
    "apply_patch",
    "shell",
    "task",
    "agent",
    "ask_user",
    "web_search",
    "web_fetch",
    "todo",
    "Skill",
    "load_tool",
    "call_tool",
];

/// Sub-agent eager defaults.
pub const AGENT_EAGER_TOOLS: [&str; 17] = [
    "explore",
    "find",
    "glob",
    "list",
    "grep",
    "code_graph",
    "read",
    "edit",
    "apply_patch",
    "shell",
    "task",
    "web_search",
    "web_fetch",
    "todo",
    "Skill",
    "load_tool",
    "call_tool",
];

/// Single declared table of per-class tool differences.
pub const SESSION_CLASS_POLICIES: [SessionClassPolicy; 4] = [
    SessionClassPolicy {
        class: SessionClass::Lead,
        harness_key: "lead",
        denied_tools: &[],
        denied_groups: &[],
        standalone_internal: true,
        eager_tools: &LEAD_EAGER_TOOLS,
    },
    SessionClassPolicy {
        class: SessionClass::Bot,
        harness_key: "bot",
        denied_tools: &[],
        denied_groups: &[],
        standalone_internal: true,
        eager_tools: &LEAD_EAGER_TOOLS,
    },
    SessionClassPolicy {
        class: SessionClass::Agent,
        harness_key: "agent",
        denied_tools: &AGENT_DENIED_TOOLS,
        denied_groups: &[],
        standalone_internal: false,
        eager_tools: &AGENT_EAGER_TOOLS,
    },
    SessionClassPolicy {
        class: SessionClass::ReadOnlyAgent,
        harness_key: "readonlyAgent",
        denied_tools: &AGENT_DENIED_TOOLS,
        denied_groups: &READ_ONLY_AGENT_DENIED_GROUPS,
        standalone_internal: false,
        eager_tools: &AGENT_EAGER_TOOLS,
    },
];

/// The session header key the turn start stamps the session's [`SessionClass::harness_key`] under.
pub const SESSION_CLASS_HEADER_KEY: &str = "toolClass";

/// The session header key holding the class's `harness.json` `classToolLoading` overrides as they stood when the session was
/// seeded (an empty object when there were none): the surface reads them there, so a saved setting reaches new sessions and
/// never moves a live one's tool list. A session seeded before the key existed has none and keeps the eager set it had.
pub const TOOL_LOADING_HEADER_KEY: &str = "toolLoadingOverrides";

/// How a tool is offered to a session: its full definition from the first request, or listed and loaded on request.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolLoading {
    Eager,
    Deferred,
}

/// Whether `name` is a bridge tool (`load_tool`, `call_tool`), always offered whatever the loading settings say.
pub fn is_bridge_tool_name(name: &str) -> bool {
    BRIDGE_DISCOVERY_TOOLS.iter().any(|tool| tool.eq_ignore_ascii_case(name)) || name.eq_ignore_ascii_case(BRIDGE_CALL_TOOL)
}

/// The overrides a session header holds under [`TOOL_LOADING_HEADER_KEY`]; `None` for a session seeded before the key existed.
/// An entry that is not `eager` or `deferred` is dropped.
pub fn header_tool_loading(header: &Map<String, Value>) -> Option<BTreeMap<String, ToolLoading>> {
    header.get(TOOL_LOADING_HEADER_KEY).map(lenient_tool_loading)
}

/// The `tool -> eager|deferred` entries of `value`, an entry of any other shape dropped.
pub fn lenient_tool_loading(value: &Value) -> BTreeMap<String, ToolLoading> {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(tool, loading)| serde_json::from_value(loading.clone()).ok().map(|loading| (tool.clone(), loading)))
        .collect()
}

/// The session class a header names: its [`SESSION_CLASS_HEADER_KEY`] stamp, kept consistent with its ownership.
pub fn header_session_class(header: &Map<String, Value>) -> SessionClass {
    SessionSurface {
        class: SessionClass::from_harness_key(header_text(header, SESSION_CLASS_HEADER_KEY)).unwrap_or_default(),
        agent_owned: header_agent_owned(header),
        ..SessionSurface::default()
    }
    .session_class()
}

fn header_text<'a>(header: &'a Map<String, Value>, key: &str) -> &'a str {
    header.get(key).and_then(Value::as_str).unwrap_or("")
}

fn header_agent_owned(header: &Map<String, Value>) -> bool {
    header_text(header, "scope").starts_with("agent:") || mixdog_store::agent_mode::is_agent_owner(header)
}

/// Tools only a bot's own chat (its home chat or a room seat) is given (`reaction_disabled`): every other class never holds them.
pub const BOT_CHAT_ONLY_TOOLS: [&str; 1] = ["react"];

impl SessionClass {
    /// Every class, in [`SESSION_CLASS_POLICIES`] order.
    pub const ALL: [SessionClass; 4] = [Self::Lead, Self::Bot, Self::Agent, Self::ReadOnlyAgent];

    /// Resolves the session class from ownership, bot-mode, and `noFileEdits` flags.
    pub const fn from_flags(agent_owned: bool, bot_mode: bool, no_file_edits: bool) -> Self {
        match (agent_owned, no_file_edits) {
            (true, true) => Self::ReadOnlyAgent,
            (true, false) => Self::Agent,
            (false, _) if bot_mode => Self::Bot,
            (false, _) => Self::Lead,
        }
    }

    /// The class a declared [`SessionClassPolicy::harness_key`] names.
    pub fn from_harness_key(key: &str) -> Option<Self> {
        SESSION_CLASS_POLICIES.iter().find(|entry| entry.harness_key == key).map(|entry| entry.class)
    }

    /// [`SessionClassPolicy::harness_key`] of `self`.
    pub const fn harness_key(self) -> &'static str {
        self.policy().harness_key
    }

    /// Whether `self` is a delegated sub-agent class (`Agent` or `ReadOnlyAgent`).
    pub const fn is_agent(self) -> bool {
        matches!(self, Self::Agent | Self::ReadOnlyAgent)
    }

    /// Returns the declared policy entry for `self` from [`SESSION_CLASS_POLICIES`].
    pub const fn policy(self) -> SessionClassPolicy {
        let mut i = 0;
        while i < SESSION_CLASS_POLICIES.len() {
            if SESSION_CLASS_POLICIES[i].class as u8 == self as u8 {
                return SESSION_CLASS_POLICIES[i];
            }
            i += 1;
        }
        unreachable!()
    }

    /// How a new session of this class is offered `name` by default ([`SessionClassPolicy::eager_tools`]).
    pub fn default_loading(self, name: &str) -> ToolLoading {
        if is_bridge_tool_name(name) || self.policy().eager_tools.iter().any(|tool| tool.eq_ignore_ascii_case(name)) {
            ToolLoading::Eager
        } else {
            ToolLoading::Deferred
        }
    }

    /// How a session of this class holding `overrides` is offered `name`: its override, else the default. The bridge tools
    /// are always eager.
    pub fn loading(self, name: &str, overrides: &BTreeMap<String, ToolLoading>) -> ToolLoading {
        if is_bridge_tool_name(name) {
            return ToolLoading::Eager;
        }
        overrides.get(name).copied().unwrap_or_else(|| self.default_loading(name))
    }

    /// Whether `name` is denied by name for this class (ASCII case-insensitive).
    pub fn denies_tool_name(self, name: &str) -> bool {
        self.policy().denied_tools.iter().any(|denied| denied.eq_ignore_ascii_case(name))
    }

    /// Whether `spec` belongs to an exclusion group denied to this class.
    pub fn denies_tool_group(self, spec: &ToolSpec) -> bool {
        let groups = self.policy().denied_groups;
        !groups.is_empty() && spec.exclusive_with.iter().any(|group| groups.contains(&group.0.as_str()))
    }

    /// Whether `spec` is denied to this class by name or by exclusion group.
    pub fn denies_tool(self, spec: &ToolSpec) -> bool {
        self.denies_tool_name(&spec.name) || self.denies_tool_group(spec)
    }

    /// Whether code always keeps the tool `name` off this class (no setting can give it): its denied tools, its denied
    /// file-writing group (`writes_files`: the tool is in [`FILE_WRITE_GROUP`]), and the bot-chat-only tools outside `Bot`.
    pub fn locks_tool(self, name: &str, writes_files: bool) -> bool {
        self.denies_tool_name(name)
            || (writes_files && self.policy().denied_groups.contains(&FILE_WRITE_GROUP))
            || (self != Self::Bot && BOT_CHAT_ONLY_TOOLS.iter().any(|tool| tool.eq_ignore_ascii_case(name)))
    }
}

/// The own names of the tools of `pool` belonging to any of `groups`.
pub fn group_tool_names(pool: &[Arc<dyn Tool>], groups: &[&str]) -> Vec<String> {
    if groups.is_empty() {
        return Vec::new();
    }
    pool.iter().filter(|tool| tool.spec().exclusive_with.iter().any(|group| groups.contains(&group.0.as_str()))).map(|tool| tool.spec().name.clone()).collect()
}

/// The own names of the tools of `pool` that write files (the group denied to [`SessionClass::ReadOnlyAgent`]). A call
/// by one of their aliases is judged by the name of the tool it resolves to ([`SessionSurface::refusal_for_tool`]).
pub fn file_write_tool_names(pool: &[Arc<dyn Tool>]) -> Vec<String> {
    group_tool_names(pool, SessionClass::ReadOnlyAgent.policy().denied_groups)
}

/// Skill-list plumbing that runs in any read-only session.
const INACTIVE_INFRA: [&str; 2] = ["skills_list", "skill_view"];

/// The discovery tool the call bridge never strands behind an allowlist.
const BRIDGE_DISCOVERY_TOOLS: [&str; 1] = ["load_tool"];

/// Whether a tool is offered to a read-only session: it is named in
/// [`READONLY_TOOL_NAMES`], or declares itself read-only and not destructive.
pub fn readonly_selectable(name: &str, annotations: &ToolAnnotations) -> bool {
    READONLY_TOOL_NAMES.contains(&name) || (annotations.destructive_hint != Some(true) && annotations.read_only_hint == Some(true))
}

const BRIDGE_CALL_TOOL: &str = "call_tool";
const BRIDGE_EXPOSURE: &str = "bridge-v1";

/// `resolveDeferredSelectMode(session) === 'readonly'`: the `readonly` spec, or a list naming
/// `tools:readonly` without `full`.
fn readonly_tool_spec(spec: Option<&Value>) -> bool {
    match spec {
        Some(Value::String(spec)) => spec == "readonly",
        Some(Value::Array(items)) => {
            let has = |tag: &str| items.iter().any(|item| item.as_str() == Some(tag));
            !has("full") && has("tools:readonly")
        }
        _ => false,
    }
}

/// `resolveDeferredSelectMode(session) !== null`: the session's `toolSpec` names a tool mode.
fn tool_mode_resolved(spec: Option<&Value>) -> bool {
    match spec {
        Some(Value::String(spec)) => matches!(spec.as_str(), "readonly" | "full" | "mcp"),
        Some(Value::Array(items)) => !items.is_empty(),
        _ => false,
    }
}

/// Node's `SETTING_GATED_TOOL_NAMES` (`builtin-features.mjs`): the tools a user setting turns off. The desktop-bridge tools
/// (`browser`, `browser_devtools`, `computer`, `terminal`) are gated by bridge presence, not by this list, and `react` answers for itself.
pub const SETTING_GATED_TOOL_NAMES: [&str; 10] = ["web_search", "web_fetch", "memory", "recall", "worktree", "office", "media", "tidy", "visualize", "explore"];

/// `settingDisabledIn`'s gate name for `name`: `web_fetch` keeps its gate under the transports it is routed to
/// (`local_fetch`, `image_fetch`); `None` when no setting gates the tool.
pub fn setting_gated(name: &str) -> Option<&'static str> {
    let gated = if matches!(name, "local_fetch" | "image_fetch") { "web_fetch" } else { name };
    SETTING_GATED_TOOL_NAMES.iter().copied().find(|tool| *tool == gated)
}

/// `settingDisabledIn(name, denied)`: the setting of the live gate list `denied` that turns off `name`, if any.
pub fn setting_disabled_in(name: &str, denied: &[String]) -> Option<&'static str> {
    setting_gated(name).filter(|gated| denied.iter().any(|tool| tool == gated))
}

/// Canonical disabled name when `name` is turned off in `disabled` (`local_fetch` and `image_fetch`
/// follow `web_fetch`; `load_tool` and `call_tool` cannot be disabled).
pub fn tool_disabled_in<'a>(name: &'a str, disabled: &[String]) -> Option<&'a str> {
    let canonical = if matches!(name, "local_fetch" | "image_fetch") { "web_fetch" } else { name };
    if BRIDGE_DISCOVERY_TOOLS.iter().any(|tool| tool.eq_ignore_ascii_case(canonical)) || canonical.eq_ignore_ascii_case(BRIDGE_CALL_TOOL) {
        return None;
    }
    disabled.iter().any(|tool| tool.eq_ignore_ascii_case(canonical)).then_some(canonical)
}

/// The session's tool policy as the session actor holds it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SessionSurface {
    /// The session's `toolSpec` names a tool mode (`resolveDeferredSelectMode` is not null).
    pub mode_resolved: bool,
    /// The last MCP snapshot of the connected tools (`deferredMcpToolNames`); none before the first.
    pub mcp_names: Option<Vec<String>>,
    /// The persisted schema allowlist (also the execution allowlist).
    pub schema_allowed: Option<Vec<String>>,
    /// Tools the session denies.
    pub disallowed: Vec<String>,
    /// Tools a settings gate denies to the session.
    pub feature_denied: Vec<String>,
    /// Arbitrary tools turned off by `harness.json` `disabledTools` as staged on the session header.
    pub harness_disabled: Vec<String>,
    /// The agent's connector policy sets the tool to `disabled`.
    pub connector_disabled: bool,
    /// The project switched the connector tool off.
    pub project_disabled: bool,
    /// A read-only session.
    pub readonly: bool,
    /// The thread's tool mode is `readonly` (`toolMode`, Node's `rt.mode`), which `thread/setToolMode` moves on a
    /// conversation without moving its tool surface.
    pub mode_readonly: bool,
    /// The session's persisted deferred surface is read-only (`deferredSurfaceMode`), whatever its tool mode: the deferred-call guard
    /// counts it with `readonly` (`isBridgeReadonlySession`, `tool-bridge.mjs:187`).
    pub deferred_readonly: bool,
    /// Names of the session's active tools.
    pub active_tools: Vec<String>,
    /// Names in the deferred catalog.
    pub catalog_tools: Vec<String>,
    /// The call bridge is on (its discovery tool is never allowlisted away).
    pub bridge: bool,
    /// The class the header stamps under [`SESSION_CLASS_HEADER_KEY`]; read through [`Self::session_class`].
    pub class: SessionClass,
    /// An agent worker or sub-agent session.
    pub agent_owned: bool,
    /// Tools the provider's route left out of this session's requests, with
    /// the model text of why (the run owns this state; it is not persisted).
    pub route_excluded: Vec<(String, String)>,
    /// The workflow this conversation switched to, and the tools it refuses.
    pub workflow_name: String,
    pub workflow_denied: Vec<String>,
    /// The MCP scope the session's servers are registered under (`session.mcpScopeId`): what an MCP tool
    /// name, a connector card and a nested call resolve against, as Node reads `sessionRef.mcpScopeId`
    /// (`tool-exec/dispatch.mjs:57-59`). None: the session holds no scope, so no MCP server resolves.
    pub mcp_scope: Option<String>,
    /// The tools the user's settings switch off right now, read from the in-memory config for this call (Node's live gate list
    /// given to `settingDisabledTool`, `tool-exec/dispatch.mjs:125`, minus the machine facts: whether git is installed or a
    /// desktop bridge is up is decided at turn start for the surface, not at dispatch). The header's `featureDeniedTools` moves
    /// only at a turn start; this covers a turn already running when a setting changed. Set per call by the gate; `None`: none read.
    pub live_feature_denied: Option<Vec<String>>,
    /// Live `harness.json` `disabledTools` read per call by the gate; overrides `harness_disabled`
    /// when `Some` so stale sessions and running turns enforce updates immediately.
    pub live_harness_disabled: Option<Vec<String>>,
    /// The tools whose definition the model holds is not the one served now (`toolListOwed`): a call of one is checked against
    /// the current schema.
    pub outdated_tools: Vec<String>,
}

const COMPACTED_PATCH_REFUSAL: &str = "Error: [tool-input-validation] apply_patch received a compacted-history placeholder, not executable patch content. Re-read the current target files and submit a fresh full patch; do not replay or reconstruct the stored marker.";

/// `apply_patch` input that carries a `[mixdog compacted …]` marker line
/// outside the patch's own `+`, `-` and context lines.
fn has_compacted_patch_placeholder(name: &str, args: &Value) -> bool {
    static MARKER: LazyLock<JsRegex> = LazyLock::new(|| cs(r"^\s*\[mixdog compacted\b[^\]\n]*\]"));
    if name != "apply_patch" {
        return false;
    }
    let text = match args {
        Value::String(text) => Some(text.as_str()),
        other => other.get("patch").and_then(Value::as_str),
    };
    text.is_some_and(|text| {
        text.split('\n').any(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            !line.starts_with(['+', '-', ' ']) && MARKER.is_match(line)
        })
    })
}

fn listed(list: &[String], name: &str) -> bool {
    list.iter().any(|item| item.eq_ignore_ascii_case(name))
}

fn refused(rule: &str, text: String) -> ToolError {
    ToolError::new(ToolErrorCode::DeniedByPolicy { rule: rule.into() }, text)
}

impl SessionSurface {
    /// The session's class: the one its header stamps ([`SESSION_CLASS_HEADER_KEY`], written at each turn start once the agent's
    /// `noFileEdits` is known), kept consistent with its ownership flag (an agent-owned session is a sub-agent class, any other is not).
    pub const fn session_class(&self) -> SessionClass {
        match (self.agent_owned, self.class) {
            (true, SessionClass::ReadOnlyAgent) => SessionClass::ReadOnlyAgent,
            (true, _) => SessionClass::Agent,
            (false, SessionClass::Bot) => SessionClass::Bot,
            (false, _) => SessionClass::Lead,
        }
    }

    /// The refusal for a call to `name` (`schema_name` is the name it has in
    /// the schema when routing renamed it), or `None` when the session may
    /// call it.
    pub fn refusal(&self, name: &str, schema_name: Option<&str>) -> Option<ToolError> {
        self.refusal_for_call(name, schema_name, &Value::Null)
    }

    /// [`Self::refusal`] for a call with its arguments (the compacted-patch
    /// check reads them). The order is Node's `preDispatchDenyForSession`.
    pub fn refusal_for_call(&self, name: &str, schema_name: Option<&str>, args: &Value) -> Option<ToolError> {
        self.refusal_for_tool(name, schema_name, args, None)
    }

    /// [`Self::refusal_for_call`] for a call that runs `tool`: the session's denied tools are judged on the tool's own name
    /// as well as the name it was called by, so a denied tool called by one of its aliases is denied too. Its aliases are not
    /// judged themselves: one can be another tool's name (`terminal` of the `run` adapter), which a denial means.
    pub fn refusal_for_tool(&self, name: &str, schema_name: Option<&str>, args: &Value, tool: Option<&ToolSpec>) -> Option<ToolError> {
        let schema = schema_name.unwrap_or(name);
        if self.bridge && name == BRIDGE_CALL_TOOL {
            return Some(refused(
                "bridge-recursion",
                "Error: BRIDGE_RECURSION: call_tool runs one tool named in its arguments and cannot be dispatched itself.".into(),
            ));
        }
        if let Some((_, reason)) = self.route_excluded.iter().find(|(tool, _)| tool == schema) {
            return Some(refused("route-excluded", format!("Error: {reason}")));
        }
        let bridge_discovery = self.bridge && BRIDGE_DISCOVERY_TOOLS.contains(&schema);
        if !bridge_discovery && self.schema_allowed.as_ref().is_some_and(|allowed| !listed(allowed, schema)) {
            return Some(refused("schema-allowlist", format!("Error: tool \"{name}\" is not available on this session's schema allowlist.")));
        }
        if listed(&self.workflow_denied, schema) {
            return Some(refused(
                "workflow-denied",
                format!(
                    "Error: tool \"{schema}\" is not available in workflow {}: this conversation switched to it. Do the work without it.",
                    self.workflow_name
                ),
            ));
        }
        if let Some(denied) = std::iter::once(schema).chain(tool.map(|spec| spec.name.as_str())).find(|candidate| listed(&self.disallowed, candidate)) {
            let harness_off = tool_disabled_in(denied, self.active_harness_disabled()).is_some() || tool_disabled_in(denied, &self.harness_disabled).is_some();
            // A file-writing tool denied outside `harness.json` is an agent whose definition allows no file edits.
            let writes_files = tool.is_some_and(|spec| spec.name == denied && SessionClass::ReadOnlyAgent.denies_tool_group(spec));
            return Some(if writes_files && !harness_off {
                refused(
                    "agent-no-file-edits",
                    format!(
                        "Error: tool \"{denied}\" is not available to this agent: its definition allows no file edits. Do not write the files another way; report what should change."
                    ),
                )
            } else if listed(&self.feature_denied, denied) || harness_off {
                refused(
                    "disabled-in-settings",
                    format!("Error: tool \"{denied}\" is disabled in settings by the user. Do not retry unless the user turns it back on."),
                )
            } else {
                refused("not-in-session", format!("Error: tool \"{name}\" is not available in this session."))
            });
        }
        if self.connector_disabled {
            return Some(refused("connector-disabled", format!("Error: tool \"{name}\" is not available to this agent.")));
        }
        if self.project_disabled {
            return Some(refused("project-disabled", format!("Error: tool \"{name}\" is switched off in this project.")));
        }
        if self.off_readonly_surface(schema) {
            return Some(refused("readonly-session", format!("Error: tool \"{name}\" is not available in this read-only session.")));
        }
        if has_compacted_patch_placeholder(name, args) {
            return Some(refused("compacted-patch", COMPACTED_PATCH_REFUSAL.into()));
        }
        let class = self.session_class();
        if let Some(denied) =
            std::iter::once(name).chain(std::iter::once(schema)).chain(tool.map(|spec| spec.name.as_str())).find(|candidate| class.denies_tool_name(candidate))
        {
            return Some(refused("lead-only", format!("Error: control-plane tool \"{denied}\" is Lead-only and not available to agent workers.")));
        }
        // Node's dispatch check (`tool-exec/dispatch.mjs:125`) runs after `preDispatchDenyForSession` has passed the call: a tool
        // the session does not hold at all is refused above as "not available in this session", never as a user's setting.
        self.live_refusal(name, schema, tool)
    }

    fn active_harness_disabled(&self) -> &[String] {
        self.live_harness_disabled.as_deref().unwrap_or(&self.harness_disabled)
    }

    /// `settingDisabledTool`: the refusal for a tool the live gate list or `harness.json` `disabledTools` switches off.
    fn live_refusal(&self, name: &str, schema: &str, tool: Option<&ToolSpec>) -> Option<ToolError> {
        let off =
            self.live_feature_denied.as_ref().and_then(|denied| setting_disabled_in(name, denied).or_else(|| setting_disabled_in(schema, denied))).or_else(
                || {
                    let disabled = self.active_harness_disabled();
                    std::iter::once(name)
                        .chain(std::iter::once(schema))
                        .chain(tool.map(|spec| spec.name.as_str()))
                        .find_map(|candidate| tool_disabled_in(candidate, disabled))
                },
            )?;
        Some(refused(
            "disabled-in-settings",
            format!("Error: tool \"{off}\" is disabled in settings by the user; do not retry unless the user turns it back on"),
        ))
    }

    /// The session's surface from its persisted header (`schemaAllowedTools`,
    /// `disallowedTools`, `featureDeniedTools`, `toolSpec`, `scope`, `owner`,
    /// `tools`, the deferred catalogs, `toolExposureMode`, `workflowOverlay`),
    /// with the run's route exclusions. `connector_disabled` and
    /// `project_disabled` depend on the called tool and are set per call.
    pub fn from_header(header: &Map<String, Value>, route_excluded: Vec<(String, String)>) -> Self {
        let names = |key: &str| -> Option<Vec<String>> {
            header.get(key).and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
        };
        let tool_names = |key: &str| -> Vec<String> {
            header
                .get(key)
                .and_then(Value::as_array)
                .map(|tools| tools.iter().filter_map(|tool| tool.get("name").and_then(Value::as_str)).map(|name| mixdog_js::js_trim(name).to_owned()).collect())
                .unwrap_or_default()
        };
        let disallowed = names("disallowedTools").unwrap_or_default();
        // `deferredCatalogUnion`: the boot and late catalogs, minus denied tools.
        let catalog_tools =
            ["deferredToolCatalog", "deferredLateToolCatalog"].into_iter().flat_map(tool_names).filter(|name| !listed(&disallowed, name)).collect();
        let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or("");
        let overlay = header.get("workflowOverlay");
        Self {
            mode_resolved: tool_mode_resolved(header.get("toolSpec")),
            mcp_names: names("deferredMcpToolNames"),
            schema_allowed: names("schemaAllowedTools"),
            disallowed,
            feature_denied: names("featureDeniedTools").unwrap_or_default(),
            harness_disabled: names("harnessDisabledTools").unwrap_or_default(),
            readonly: readonly_tool_spec(header.get("toolSpec")),
            mode_readonly: mixdog_js::js_trim(text("toolMode")).to_lowercase() == "readonly",
            deferred_readonly: text("deferredSurfaceMode") == "readonly",
            active_tools: tool_names("tools"),
            catalog_tools,
            bridge: text("toolExposureMode") == BRIDGE_EXPOSURE,
            class: SessionClass::from_harness_key(text(SESSION_CLASS_HEADER_KEY)).unwrap_or_default(),
            agent_owned: header_agent_owned(header),
            workflow_name: overlay.and_then(|o| o.pointer("/workflow/name")).and_then(Value::as_str).unwrap_or_default().to_owned(),
            workflow_denied: overlay
                .and_then(|o| o.get("deniedTools"))
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
            route_excluded,
            connector_disabled: false,
            project_disabled: false,
            live_feature_denied: None,
            live_harness_disabled: None,
            mcp_scope: Some(mixdog_js::js_trim(text("mcpScopeId")).to_owned()).filter(|scope| !scope.is_empty()),
            outdated_tools: header
                .get("toolListOwed")
                .and_then(|owed| owed.get("changed"))
                .and_then(Value::as_object)
                .map(|changed| changed.keys().cloned().collect())
                .unwrap_or_default(),
        }
    }

    /// `prepareDeferredToolCallThrough`, which runs after the hooks and the approval and before the
    /// tool: a connector tool outside the last MCP snapshot (taken for the session's cwd as it is now) is
    /// unavailable, and a deferred catalog tool that is not read-only selectable never runs without a tool
    /// mode or in a read-only one (on a bridge session, a read-only deferred surface counts). The remedy a
    /// native session is told is `load_tool`; a bridge session is told no call was sent. `annotations` are
    /// the called tool's own.
    pub fn deferred_call_refusal(&self, name: &str, annotations: &ToolAnnotations) -> Option<String> {
        if name.starts_with("mcp__") && self.mcp_names.as_ref().is_some_and(|names| !names.iter().any(|known| known == name)) {
            return Some(format!("Error: MCP tool \"{name}\" is unavailable in the current session catalog; no call was sent."));
        }
        // Not Node's: there a conversation switched to `readonly` keeps its tools and runs them (`setToolMode` only rebuilds an
        // empty session, `tool-policy-refresh.mjs:226`). Here the kept surface stays in the request prefix, and a tool a
        // read-only surface would not hold (`isReadonlySelectable`) is refused when called, with `isOffReadonlySurface`'s text.
        if self.mode_readonly
            && !self.readonly
            && !INACTIVE_INFRA.contains(&name)
            && !BRIDGE_DISCOVERY_TOOLS.contains(&name)
            && !readonly_selectable(name, annotations)
        {
            return Some(format!("Error: tool \"{name}\" is not available in this read-only session."));
        }
        if !listed(&self.catalog_tools, name) || listed(&self.active_tools, name) || INACTIVE_INFRA.contains(&name) {
            return None;
        }
        if readonly_selectable(name, annotations) {
            return None;
        }
        if !self.mode_resolved {
            let remedy = if self.bridge { "no call was sent.".to_owned() } else { format!("load it with load_tool names:[\"{name}\"].") };
            return Some(format!("Error: tool \"{name}\" is deferred and cannot be auto-loaded without a resolved tool mode; {remedy}"));
        }
        (self.readonly || (self.bridge && self.deferred_readonly)).then(|| format!("Error: tool \"{name}\" is not available in readonly mode"))
    }

    /// A read-only session runs only what its surfaces offer: active tools,
    /// catalog tools (whose read-only gate is [`readonly_selectable`]) and
    /// skill-list plumbing.
    fn off_readonly_surface(&self, name: &str) -> bool {
        self.readonly && !name.is_empty() && !INACTIVE_INFRA.contains(&name) && !listed(&self.active_tools, name) && !listed(&self.catalog_tools, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_conversation_switched_to_readonly_refuses_what_a_read_only_surface_would_not_hold() {
        let header = serde_json::json!({"toolMode": "readonly", "toolSpec": "full", "tools": [{"name": "edit"}, {"name": "read"}]});
        let surface = SessionSurface::from_header(header.as_object().expect("object"), Vec::new());
        assert!(surface.mode_readonly && !surface.readonly);
        let read_only = ToolAnnotations { read_only_hint: Some(true), ..ToolAnnotations::default() };
        assert_eq!(
            surface.deferred_call_refusal("edit", &ToolAnnotations::default()).as_deref(),
            Some("Error: tool \"edit\" is not available in this read-only session.")
        );
        assert_eq!(surface.deferred_call_refusal("read", &ToolAnnotations::default()), None);
        assert_eq!(surface.deferred_call_refusal("load_tool", &ToolAnnotations::default()), None);
        assert_eq!(surface.deferred_call_refusal("todo", &read_only), None);
        let full = SessionSurface { mode_readonly: false, ..surface };
        assert_eq!(full.deferred_call_refusal("edit", &ToolAnnotations::default()), None);
    }

    /// An `op` is a call of `edit`: a session or a workflow denying `edit` and a read-only session refuse every op.
    #[test]
    fn every_edit_op_is_refused_where_edit_is() {
        let spec = crate::fs::EditTool::new().spec().clone();
        let header = |value: Value| SessionSurface::from_header(value.as_object().expect("object"), Vec::new());
        let sessions = [
            header(serde_json::json!({ "disallowedTools": ["edit"] })),
            header(serde_json::json!({ "workflowOverlay": { "deniedTools": ["edit"], "workflow": { "name": "plan" } } })),
            SessionSurface { readonly: true, active_tools: names(&["read"]), ..SessionSurface::default() },
        ];
        for args in [
            serde_json::json!({ "file_path": "a.txt", "op": "delete" }),
            serde_json::json!({ "file_path": "a.txt", "op": "move", "to": "b.txt" }),
            serde_json::json!({ "file_path": "a.txt", "op": "overwrite", "new_string": "x" }),
        ] {
            for session in &sessions {
                assert!(session.refusal_for_tool("edit", None, &args, Some(&spec)).is_some(), "{args}");
            }
        }
    }

    fn names(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn text(error: Option<ToolError>) -> String {
        error.expect("refused").message_for_model
    }

    #[test]
    fn an_open_session_refuses_nothing() {
        assert!(SessionSurface::default().refusal("shell", None).is_none());
    }

    #[test]
    fn the_allowlist_is_case_blind_and_never_strands_the_bridge_discovery_tool() {
        let surface = SessionSurface { schema_allowed: Some(names(&["Read"])), ..SessionSurface::default() };
        assert!(surface.refusal("read", None).is_none());
        assert_eq!(text(surface.refusal("shell", None)), "Error: tool \"shell\" is not available on this session's schema allowlist.");
        assert!(surface.refusal("load_tool", None).is_some());
        let bridged = SessionSurface { bridge: true, ..surface };
        assert!(bridged.refusal("load_tool", None).is_none());
    }

    #[test]
    fn a_renamed_call_is_judged_by_its_schema_name() {
        let surface = SessionSurface { schema_allowed: Some(names(&["web_fetch"])), ..SessionSurface::default() };
        assert!(surface.refusal("local_fetch", Some("web_fetch")).is_none());
    }

    #[test]
    fn a_denied_tool_says_whether_settings_switched_it_off() {
        let surface = SessionSurface { disallowed: names(&["goal", "react"]), feature_denied: names(&["goal"]), ..SessionSurface::default() };
        assert_eq!(
            text(surface.refusal("goal", None)),
            "Error: tool \"goal\" is disabled in settings by the user. Do not retry unless the user turns it back on."
        );
        assert_eq!(text(surface.refusal("react", None)), "Error: tool \"react\" is not available in this session.");
    }

    #[test]
    fn a_live_gate_list_refuses_a_setting_gated_tool_with_nodes_dispatch_text() {
        let live = |list: &[&str]| SessionSurface { live_feature_denied: Some(names(list)), ..SessionSurface::default() };
        for gated in SETTING_GATED_TOOL_NAMES {
            assert_eq!(
                text(live(&[gated]).refusal(gated, None)),
                format!("Error: tool \"{gated}\" is disabled in settings by the user; do not retry unless the user turns it back on")
            );
            assert!(live(&[]).refusal(gated, None).is_none(), "{gated}: back on");
        }
        // The transports of web_fetch answer to its gate and are named by it.
        assert!(text(live(&["web_fetch"]).refusal("local_fetch", Some("web_fetch"))).contains("tool \"web_fetch\" is disabled"));
        assert!(live(&["web_fetch"]).refusal("image_fetch", None).is_some());
        // Bridge-presence tools and everything else are not a setting's to refuse.
        for other in ["browser", "computer", "terminal", "read", "react"] {
            assert!(live(&[other]).refusal(other, None).is_none(), "{other}");
        }
    }

    #[test]
    fn connectors_the_agent_or_project_turned_off_are_refused() {
        let agent = SessionSurface { connector_disabled: true, ..SessionSurface::default() };
        assert_eq!(text(agent.refusal("mcp__a__b", None)), "Error: tool \"mcp__a__b\" is not available to this agent.");
        let project = SessionSurface { project_disabled: true, ..SessionSurface::default() };
        assert_eq!(text(project.refusal("mcp__a__b", None)), "Error: tool \"mcp__a__b\" is switched off in this project.");
    }

    #[test]
    fn a_readonly_session_runs_active_and_catalog_tools_and_skill_plumbing_only() {
        let surface = SessionSurface { readonly: true, active_tools: names(&["read"]), catalog_tools: names(&["Web_Search"]), ..SessionSurface::default() };
        for ok in ["read", "READ", "web_search", "skills_list", "skill_view"] {
            assert!(surface.refusal(ok, None).is_none(), "{ok}");
        }
        assert_eq!(text(surface.refusal("apply_patch", None)), "Error: tool \"apply_patch\" is not available in this read-only session.");
    }

    #[test]
    fn agent_workers_lose_declared_agent_denied_tools() {
        let surface = SessionSurface { agent_owned: true, ..SessionSurface::default() };
        for name in ["agent", "ask_user", "handoff_user", "session", "setup", "memory", "goal"] {
            let err = surface.refusal(name, None).expect(name);
            assert!(matches!(err.code, ToolErrorCode::DeniedByPolicy { ref rule } if rule == "lead-only"), "{name}: {err:?}");
            assert_eq!(err.message_for_model, format!("Error: control-plane tool \"{name}\" is Lead-only and not available to agent workers."));
        }
        assert!(surface.refusal("Memory", None).is_some(), "class denial is case-insensitive");
        assert!(surface.refusal("alias", Some("setup")).is_some(), "schema name is checked");
        // Kept for writable sub-agents: recall, shell, and annotation-hidden tools outside AGENT_DENIED_TOOLS.
        for name in ["recall", "shell", "edit", "load_tool", "react", "call_tool", "todo"] {
            assert!(surface.refusal(name, None).is_none(), "{name}");
        }
        // Lead and Bot headers keep all agent-denied tools.
        let lead = SessionSurface::from_header(&header(serde_json::json!({ "sessionMode": "coding" })), Vec::new());
        let bot = SessionSurface::from_header(&header(serde_json::json!({ "id": "sess_home_mixy", "sessionMode": "agent" })), Vec::new());
        for open in [&SessionSurface::default(), &lead, &bot] {
            for name in ["agent", "ask_user", "handoff_user", "session", "setup", "memory", "goal", "recall", "shell"] {
                assert!(open.refusal(name, None).is_none(), "{name}");
            }
        }
        // Read-only agent header refuses both file-writing tools and agent-denied tools, while keeping recall and shell.
        let edit_spec = crate::fs::EditTool::new().spec().clone();
        let ro = SessionSurface::from_header(&header(serde_json::json!({ "owner": "agent", "disallowedTools": ["edit", "apply_patch", "write"] })), Vec::new());
        let edit_err = ro.refusal_for_tool("edit", None, &Value::Null, Some(&edit_spec)).expect("edit refused");
        assert!(matches!(edit_err.code, ToolErrorCode::DeniedByPolicy { ref rule } if rule == "agent-no-file-edits"));
        for name in ["setup", "memory", "goal"] {
            let err = ro.refusal(name, None).expect(name);
            assert!(matches!(err.code, ToolErrorCode::DeniedByPolicy { ref rule } if rule == "lead-only"), "{name}");
        }
        assert!(ro.refusal("recall", None).is_none());
        assert!(ro.refusal("shell", None).is_none());
    }

    /// Harness keys round-trip through the table; the header stamp names the class, kept consistent with ownership.
    #[test]
    fn the_session_class_comes_from_the_header_stamp_and_ownership() {
        for class in SessionClass::ALL {
            assert_eq!(SessionClass::from_harness_key(class.harness_key()), Some(class));
        }
        assert_eq!(SessionClass::from_harness_key("worker"), None);
        let class_of = |value: Value| SessionSurface::from_header(&header(value), Vec::new()).session_class();
        assert_eq!(class_of(serde_json::json!({})), SessionClass::Lead);
        assert_eq!(class_of(serde_json::json!({ "toolClass": "bot" })), SessionClass::Bot);
        assert_eq!(class_of(serde_json::json!({ "owner": "agent" })), SessionClass::Agent);
        assert_eq!(class_of(serde_json::json!({ "owner": "agent", "toolClass": "readonlyAgent" })), SessionClass::ReadOnlyAgent);
        assert_eq!(class_of(serde_json::json!({ "owner": "agent", "toolClass": "bot" })), SessionClass::Agent, "an agent owner is a sub-agent");
        assert_eq!(class_of(serde_json::json!({ "toolClass": "agent" })), SessionClass::Lead, "a stamp cannot make a Lead a sub-agent");
    }

    #[test]
    fn session_class_policies_match_all_four_classes() {
        let all = [SessionClass::Lead, SessionClass::Bot, SessionClass::Agent, SessionClass::ReadOnlyAgent];
        assert_eq!(SESSION_CLASS_POLICIES.len(), all.len());
        let edit_spec = crate::fs::EditTool::new().spec().clone();
        for class in all {
            assert_eq!(SESSION_CLASS_POLICIES.iter().filter(|entry| entry.class == class).count(), 1, "{class:?}");
            assert_eq!(class.policy().class, class);
            assert!(!class.denies_tool_name("recall"), "{class:?}");
            assert!(!class.denies_tool_name("shell"), "{class:?}");
        }
        assert_eq!(SessionClass::Lead.policy().denied_tools, &[] as &[&str]);
        assert_eq!(SessionClass::Bot.policy().denied_tools, &[] as &[&str]);
        assert!(SessionClass::Lead.policy().standalone_internal && SessionClass::Bot.policy().standalone_internal);
        assert!(!SessionClass::Agent.policy().standalone_internal && !SessionClass::ReadOnlyAgent.policy().standalone_internal);
        assert_eq!(SessionClass::Agent.policy().denied_tools, &AGENT_DENIED_TOOLS);
        assert_eq!(SessionClass::Agent.policy().denied_groups, &[] as &[&str]);
        assert!(!SessionClass::Agent.denies_tool(&edit_spec));
        assert_eq!(SessionClass::ReadOnlyAgent.policy().denied_tools, &AGENT_DENIED_TOOLS);
        assert_eq!(SessionClass::ReadOnlyAgent.policy().denied_groups, &[FILE_WRITE_GROUP]);
        assert!(SessionClass::ReadOnlyAgent.denies_tool(&edit_spec));
    }

    fn header(value: Value) -> Map<String, Value> {
        value.as_object().expect("object").clone()
    }

    #[test]
    fn the_surface_is_built_from_the_persisted_header() {
        let surface = SessionSurface::from_header(
            &header(serde_json::json!({
                "schemaAllowedTools": ["read", "grep"],
                "disallowedTools": ["goal"],
                "featureDeniedTools": ["goal"],
                "toolSpec": ["tools:readonly"],
                "scope": "agent:worker",
                "tools": [{"name": "read"}, {"name": " grep "}],
                "deferredToolCatalog": [{"name": "web_search"}, {"name": "goal"}],
                "deferredLateToolCatalog": [{"name": "recall"}],
                "toolExposureMode": "bridge-v1",
                "workflowOverlay": {"deniedTools": ["shell"], "workflow": {"name": "plan"}},
            })),
            vec![("grep".into(), "tool \"grep\" is unavailable with the current model".into())],
        );
        assert_eq!(surface.schema_allowed, Some(names(&["read", "grep"])));
        assert!(surface.readonly && surface.bridge && surface.agent_owned);
        assert_eq!(surface.active_tools, names(&["read", "grep"]));
        assert_eq!(surface.catalog_tools, names(&["web_search", "recall"]));
        assert_eq!(surface.workflow_name, "plan");
        // Node's order: the route exclusion answers before the allowlist and the rest.
        assert_eq!(text(surface.refusal("grep", None)), "Error: tool \"grep\" is unavailable with the current model");
        assert_eq!(
            text(SessionSurface { schema_allowed: None, route_excluded: vec![], ..surface.clone() }.refusal("shell", None)),
            "Error: tool \"shell\" is not available in workflow plan: this conversation switched to it. Do the work without it."
        );
        assert!(SessionSurface::from_header(&header(serde_json::json!({"toolSpec": ["full", "tools:readonly"]})), vec![]).readonly == false);
        // deferredSurfaceMode: readonly under a full tool mode: the deferred-call guard refuses what is not read-only selectable.
        let persisted = SessionSurface::from_header(
            &header(
                serde_json::json!({"toolSpec": "full", "deferredSurfaceMode": "readonly", "toolExposureMode": "bridge-v1", "deferredToolCatalog": [{"name": "odd"}]}),
            ),
            vec![],
        );
        assert!(!persisted.readonly && persisted.deferred_readonly);
        assert_eq!(
            persisted.deferred_call_refusal("odd", &ToolAnnotations::default()).as_deref(),
            Some("Error: tool \"odd\" is not available in readonly mode")
        );
        // call_tool is never dispatched itself on a bridge session.
        assert_eq!(
            text(surface.refusal("call_tool", None)),
            "Error: BRIDGE_RECURSION: call_tool runs one tool named in its arguments and cannot be dispatched itself."
        );
    }

    #[test]
    fn a_compacted_history_placeholder_is_not_an_executable_patch() {
        let surface = SessionSurface::default();
        let marker = "*** Begin Patch\n[mixdog compacted 12 lines]\n*** End Patch";
        let refused = surface.refusal_for_call("apply_patch", None, &serde_json::json!({ "patch": marker }));
        assert!(text(refused).starts_with("Error: [tool-input-validation] apply_patch received a compacted-history placeholder"));
        // A marker inside a `+` line is patch content, and other tools are not checked.
        let content = "*** Begin Patch\n+[mixdog compacted 12 lines]\n*** End Patch";
        assert!(surface.refusal_for_call("apply_patch", None, &serde_json::json!({ "patch": content })).is_none());
        assert!(surface.refusal_for_call("edit", None, &serde_json::json!({ "patch": marker })).is_none());
        // Windows line endings and a string argument are read the same way.
        assert!(surface.refusal_for_call("apply_patch", None, &Value::String("x\r\n[mixdog compacted]\r\n".into())).is_some());
    }

    #[test]
    fn readonly_selection_follows_the_name_list_then_the_annotations() {
        let read_only = ToolAnnotations { read_only_hint: Some(true), ..ToolAnnotations::default() };
        let destructive = ToolAnnotations { read_only_hint: Some(true), destructive_hint: Some(true), ..ToolAnnotations::default() };
        assert!(readonly_selectable("ask_user", &read_only));
        assert!(!readonly_selectable("odd", &destructive));
        assert!(!readonly_selectable("shell", &ToolAnnotations::default()));
        assert!(readonly_selectable("recall", &ToolAnnotations::default()));
        assert!(readonly_selectable("Skill", &destructive));
    }

    #[test]
    fn harness_disabled_tools_refuse_dispatch_and_exempt_bridge_tools() {
        let surface = SessionSurface { live_harness_disabled: Some(names(&["grep", "web_fetch", "load_tool", "call_tool"])), ..SessionSurface::default() };
        let grep_err = text(surface.refusal("grep", None));
        assert!(grep_err.contains("\"grep\" is disabled in settings"), "{grep_err}");
        // Routed fetch transports follow `web_fetch`.
        let local_err = text(surface.refusal("local_fetch", None));
        assert!(local_err.contains("\"web_fetch\" is disabled in settings"), "{local_err}");
        let image_err = text(surface.refusal("image_fetch", None));
        assert!(image_err.contains("\"web_fetch\" is disabled in settings"), "{image_err}");
        // Automatic bridge tools stay callable even if listed.
        assert!(surface.refusal("load_tool", None).is_none());
        assert!(surface.refusal("call_tool", None).is_none());
        // Unrelated tools stay permitted.
        assert!(surface.refusal("read", None).is_none());
        // Persisted `harnessDisabledTools` applies when `live_harness_disabled` is `None`.
        let staged = SessionSurface::from_header(&header(serde_json::json!({ "disallowedTools": ["shell"], "harnessDisabledTools": ["shell"] })), vec![]);
        assert!(text(staged.refusal("shell", None)).contains("disabled in settings"));
        // File-writing tool denied via `harnessDisabledTools` is reported as disabled-in-settings, not `agent-no-file-edits`.
        let edit_spec = ToolSpec {
            name: "edit".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: String::new(),
            input_schema: serde_json::json!({ "type": "object" }),
            annotations: ToolAnnotations { read_only_hint: Some(false), ..ToolAnnotations::default() },
            parallel_safe: false,
            exclusive_with: vec![mixdog_core_api::domain::tool::ToolGroup(FILE_WRITE_GROUP.into())],
        };
        let staged_edit = SessionSurface { disallowed: names(&["edit"]), harness_disabled: names(&["edit"]), ..SessionSurface::default() };
        assert!(text(staged_edit.refusal_for_tool("edit", None, &Value::Null, Some(&edit_spec))).contains("disabled in settings"));
    }

    /// The approved defaults: Lead and Bot hold the coding core with `web_fetch` eager and `react` deferred; a sub-agent adds
    /// `shell`, `task`, `explore` and `web_fetch` to its earlier core; everything else, connectors included, is deferred.
    #[test]
    fn the_default_loading_table_yields_the_approved_sets_per_class() {
        let lead = "read edit apply_patch shell task grep glob find list code_graph agent todo Skill ask_user web_search web_fetch explore load_tool call_tool";
        let agent = "read edit apply_patch shell task grep glob find list code_graph todo Skill web_search web_fetch explore load_tool call_tool";
        let deferred = "session goal memory recall media office visualize setup terminal handoff_user worktree tidy browser computer browser_devtools react mcp__srv__tool";
        for (class, expected) in [(SessionClass::Lead, lead), (SessionClass::Bot, lead), (SessionClass::Agent, agent), (SessionClass::ReadOnlyAgent, agent)] {
            let mut got = class.policy().eager_tools.to_vec();
            let mut want: Vec<&str> = expected.split_whitespace().collect();
            got.sort_unstable();
            want.sort_unstable();
            assert_eq!(got, want, "{class:?}");
            for name in expected.split_whitespace() {
                assert_eq!(class.default_loading(name), ToolLoading::Eager, "{class:?} {name}");
            }
            for name in deferred.split_whitespace() {
                assert_eq!(class.default_loading(name), ToolLoading::Deferred, "{class:?} {name}");
            }
        }
    }

    /// An override wins over the default either way, matched on the exact tool id; the bridge tools stay eager whatever an
    /// override says.
    #[test]
    fn an_override_replaces_the_default_and_never_defers_the_bridge() {
        let overrides: BTreeMap<String, ToolLoading> = [
            ("memory".to_owned(), ToolLoading::Eager),
            ("read".to_owned(), ToolLoading::Deferred),
            ("Grep".to_owned(), ToolLoading::Deferred),
            ("mcp__srv__tool".to_owned(), ToolLoading::Eager),
            ("load_tool".to_owned(), ToolLoading::Deferred),
        ]
        .into();
        let lead = SessionClass::Lead;
        assert_eq!(lead.loading("memory", &overrides), ToolLoading::Eager);
        assert_eq!(lead.loading("read", &overrides), ToolLoading::Deferred);
        assert_eq!(lead.loading("grep", &overrides), ToolLoading::Eager, "a key in another case is no override of grep");
        assert_eq!(lead.loading("mcp__srv__tool", &overrides), ToolLoading::Eager);
        assert_eq!(lead.loading("load_tool", &overrides), ToolLoading::Eager);
        assert_eq!(lead.loading("office", &overrides), ToolLoading::Deferred);
        let stamped = header(serde_json::json!({ "toolLoadingOverrides": { "memory": "eager", "read": "lazy" }, "owner": "agent" }));
        assert_eq!(header_tool_loading(&stamped), Some([("memory".to_owned(), ToolLoading::Eager)].into()), "an invalid entry alone is dropped");
        assert_eq!(header_session_class(&stamped), SessionClass::Agent);
        assert_eq!(header_tool_loading(&header(serde_json::json!({ "toolLoadingOverrides": {} }))), Some(BTreeMap::new()));
        assert_eq!(header_tool_loading(&header(serde_json::json!({}))), None, "a session seeded before the stamp has none");
    }
}
