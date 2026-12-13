//! The tools of a surface: lookup by canonical name or alias, the registry a surface falls back on, the definitions
//! sent to the model, and what the set knows of a call before it runs (read-only, projection, validation).

use std::collections::HashMap;
use std::sync::Arc;

use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;

use super::is_invalid_args_marker;

/// The tools of a surface, looked up by canonical name or declared alias. An
/// unknown name is unknown: nothing is fuzzy-matched.
#[derive(Clone)]
pub struct ToolSet {
    tools: Arc<Vec<Arc<dyn Tool>>>,
    index: Arc<HashMap<String, usize>>,
    /// The declared aliases by their lower-case spelling: the names of other agent CLIs are answered in any case
    /// (`isExternalAdapterTool` lower-cases the name it is given).
    folded: Arc<HashMap<String, usize>>,
    /// Names typo aliases, case variants and did-you-mean suggestions are
    /// drawn from (the builtin tools; other tools match exactly only).
    builtin: Arc<Vec<String>>,
    /// The set is a delegated agent's: a tool with an agent text (`Tool::agent_spec`) shows that.
    agent: bool,
    /// Where a call to a tool the surface does not offer is looked up (see [`ToolSet::with_registry`]).
    registry: Option<Registry>,
    /// Catalog tools nothing registered runs, with why: a call to one is answered with the reason, not as unknown.
    unavailable: Arc<HashMap<String, String>>,
}

#[derive(Clone)]
struct Registry {
    resolver: Arc<dyn mixdog_tools::policy::ToolResolver>,
    scope: Option<String>,
}

impl ToolSet {
    pub fn new(tools: Vec<Arc<dyn Tool>>) -> Self {
        let builtin = tools.iter().map(|t| t.spec().name.clone()).collect();
        Self::with_builtins(tools, builtin)
    }

    pub fn with_builtins(tools: Vec<Arc<dyn Tool>>, builtin: Vec<String>) -> Self {
        let mut index = HashMap::new();
        let mut folded = HashMap::new();
        for (i, tool) in tools.iter().enumerate() {
            let spec = tool.spec();
            index.insert(spec.name.clone(), i);
            for alias in &spec.aliases {
                index.entry(alias.clone()).or_insert(i);
                folded.entry(alias.to_lowercase()).or_insert(i);
            }
        }
        Self {
            tools: Arc::new(tools),
            index: Arc::new(index),
            folded: Arc::new(folded),
            builtin: Arc::new(builtin),
            agent: false,
            registry: None,
            unavailable: Arc::default(),
        }
    }

    /// The catalog tools this session cannot run (`name` to reason), so a call to one says so.
    #[must_use]
    pub fn with_unavailable(mut self, unavailable: HashMap<String, String>) -> Self {
        self.unavailable = Arc::new(unavailable);
        self
    }

    /// The text a call to `name` is answered with when [`Self::resolve`] finds no tool.
    pub fn unknown_message(&self, name: &str) -> String {
        match self.unavailable.get(name) {
            Some(reason) => crate::text::unavailable_tool_message(name, reason),
            None => crate::text::unknown_tool_message(name, &self.builtin_names()),
        }
    }

    /// A call to a tool the surface does not offer (a deferred tool of a bridge session, reached by
    /// `call_tool` or called by its name) runs the tool the registry knows under that name. The surface's own
    /// refusals (allowlist, denied tools, read-only) are the gate's and come before this.
    #[must_use]
    pub fn with_registry(mut self, resolver: Arc<dyn mixdog_tools::policy::ToolResolver>, scope: Option<String>) -> Self {
        self.registry = Some(Registry { resolver, scope });
        self
    }

    /// The set a delegated agent's session is sent (`bindAgentOwner`).
    #[must_use]
    pub fn for_agent(mut self, agent: bool) -> Self {
        self.agent = agent;
        self
    }

    pub fn is_agent(&self) -> bool {
        self.agent
    }

    /// A tool of the surface.
    pub fn get(&self, name: &str) -> Option<&Arc<dyn Tool>> {
        self.index.get(name).or_else(|| self.folded.get(&name.to_lowercase())).map(|i| &self.tools[*i])
    }

    /// The tool a call runs: one of the surface, else the registry's.
    pub fn resolve(&self, name: &str) -> Option<Arc<dyn Tool>> {
        let hit = self.get(name);
        // A name the surface reaches only through another tool's alias (`terminal` is an alias of the foreign `run` adapter)
        // yields to a registered tool of exactly that name: a deferred tool called by its name runs, it is not refused as foreign.
        if let Some(tool) = hit
            && tool.spec().name == name
        {
            return Some(tool.clone());
        }
        let registered = self.registry.as_ref().and_then(|r| r.resolver.resolve(r.scope.as_deref(), name));
        match (hit, registered) {
            (_, Some(tool)) if tool.spec().name == name => Some(tool),
            (Some(tool), _) => Some(tool.clone()),
            (None, registered) => registered,
        }
    }

    /// What a call to `call_tool` stands for, when the surface carries a projecting tool under that
    /// name (a bridge session): the call of its target, or the text the call is answered with.
    pub(crate) fn project(&self, thread: &mixdog_protocol::ThreadId, call: &ToolCall) -> Projection {
        // A call the provider could not parse is never projected: it is answered with the retry notice as it stands.
        if call.name != "call_tool" || is_invalid_args_marker(&call.arguments) {
            return Projection::Plain;
        }
        let Some(projection) = self.get("call_tool").and_then(|tool| tool.projection()) else {
            return Projection::Plain;
        };
        match projection.project(thread, &call.arguments) {
            Ok((name, arguments)) => Projection::Target(ToolCall { id: call.id.clone(), name, arguments, native_type: None }),
            Err(text) => Projection::Refused(text),
        }
    }

    pub fn builtin_names(&self) -> Vec<&str> {
        self.builtin.iter().map(String::as_str).collect()
    }

    pub(crate) fn reuse_invocation(&self, call: &ToolCall) -> Option<ToolCall> {
        let tool = self.resolve(&call.name)?;
        let mut call = call.clone();
        crate::coerce::coerce_args_to_schema(&mut call.arguments, &self.spec_of(&tool).input_schema);
        Some(call)
    }

    /// A typo alias or case variant of a surface tool name, as the canonical
    /// name; the name itself otherwise.
    pub fn canonical(&self, name: &str) -> String {
        crate::text::canonical_name(name, self.builtin.iter().map(String::as_str)).unwrap_or(name).to_owned()
    }

    /// Whether the tool declares every call of it read-only (`readOnlyHint`).
    pub(crate) fn declares_read_only(&self, name: &str) -> bool {
        self.resolve(name).is_some_and(|t| t.spec().annotations.read_only_hint == Some(true))
    }

    /// Whether the call changes nothing: its tool declares every call read-only, or its arguments name one of the reading
    /// operations of a tool that has writing ones too ([`operation_reads`]).
    pub(crate) fn call_read_only(&self, name: &str, args: &JsonValue) -> bool {
        self.resolve(name).is_some_and(|tool| tool.spec().annotations.read_only_hint == Some(true) || operation_reads(&tool.spec().name, args))
    }

    /// Whether the call can record an argument-validation failure ([`RepeatGuards::record`](super::RepeatGuards::record)): its arguments, coerced as it
    /// runs with them, break its tool's declared input schema. Known from the call alone before its tool runs; a call whose
    /// tool or schema validator cannot be had can, and one whose arguments did not parse never reaches a tool.
    pub(crate) fn may_fail_validation(&self, call: &ToolCall) -> bool {
        if is_invalid_args_marker(&call.arguments) {
            return false;
        }
        let Some(tool) = self.resolve(&call.name) else {
            return true;
        };
        let schema = &self.spec_of(&tool).input_schema;
        let mut args = call.arguments.clone();
        crate::coerce::coerce_args_to_schema(&mut args, schema);
        !jsonschema::validator_for(schema).is_ok_and(|validator| validator.is_valid(&args))
    }

    /// The definition of `tool` on this set's surface: a delegated agent's own text and schema where
    /// the tool has them (`bindAgentOwner`), the Lead's otherwise. The model is sent it, and a call's
    /// arguments are coerced to it.
    pub(crate) fn spec_of<'a>(&self, tool: &'a Arc<dyn Tool>) -> &'a ToolSpec {
        if self.agent { tool.agent_spec().unwrap_or_else(|| tool.spec()) } else { tool.spec() }
    }

    /// What the model is sent. A `public: false` tool stays in the set (a rewritten call reaches it by
    /// name) but is never listed.
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.tools
            .iter()
            .filter(|tool| tool.spec().public)
            .map(|tool| {
                let spec = self.spec_of(tool);
                ToolDefinition {
                    name: spec.name.clone(),
                    description: spec.description.clone(),
                    input_schema: spec.input_schema.clone(),
                    defer_loading: false,
                    freeform: tool.freeform().cloned(),
                }
            })
            .collect()
    }

    /// A read-only result may stand in for an identical call in the same turn
    /// (`isToolCallDedupEligible`): the call is read-only ([`Self::call_read_only`]), and the
    /// loaders (`load_tool`, `tool_search`) are read-only but must run to report state.
    pub(crate) fn dedup_eligible(&self, name: &str, args: &JsonValue) -> bool {
        !matches!(name, "load_tool" | "tool_search") && self.call_read_only(name, args)
    }
}

/// Whether a call of the tool `name`, whose other calls write, names one of its reading operations, as the tool classifies
/// its own operations.
fn operation_reads(name: &str, args: &JsonValue) -> bool {
    match name {
        "worktree" => !mixdog_tools::git::worktree_call_mutates(args),
        "agent" => !mixdog_tools::orch::agent::agent_call_mutates(args),
        "todo" => !mixdog_tools::state::todo::todo_call_mutates(args),
        "task" => !mixdog_tools::exec::task_call_mutates(args),
        "browser" => !mixdog_tools::desktop::browser::browser_call_mutates(args),
        "memory" => !mixdog_tools::orch::service::memory_call_mutates(args),
        "tidy" => !mixdog_tools::orch::service::tidy_call_mutates(args),
        "media" => !mixdog_tools::orch::service::media_call_mutates(args),
        _ => false,
    }
}

/// What a call is, once a projecting tool has had its say ([`ToolSet::project`]).
pub(crate) enum Projection {
    /// The call is its own: nothing projects it.
    Plain,
    /// The call of the tool a wire `call_tool` names, under the wire call's id.
    Target(ToolCall),
    /// The wire call names no tool: it is answered with this text and nothing runs.
    Refused(String),
}
