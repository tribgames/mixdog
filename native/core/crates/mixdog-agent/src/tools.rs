//! The tool half of a round: guards that answer a call without running it,
//! the policy and approval wait, concurrent execution, and the ordered commit
//! of results.
//!
//! Calls start together unless one of the ordering barriers holds a call back
//! ([`crate::barriers`]); results are committed in the assistant's call order, so the
//! transcript never depends on which call finished first.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use base64::Engine;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::ScopedCacheSource;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::tool::CallOptions;
use mixdog_core_api::domain::tool::EditOccurrence;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolNotify;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_rt::Scope;
use mixdog_rt::Scoped;
use mixdog_rt::TaskClass;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::env::Clock;
use crate::env::GateAsk;
use crate::env::GateCall;
use crate::env::GateDecision;
use crate::env::RunEvent;
use crate::env::Stage;
use crate::env::ToolBatch;
use crate::env::ToolBatchCall;
use crate::env::ToolGate;
use crate::env::TurnGuards;
use crate::env::or_cancelled;
use crate::limits;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::message::ToolTiming;
use crate::response::ModelResponse;
use crate::response::tool_call_message;
use crate::run::AgentError;
use crate::run::Run;

/// Consecutive identical-and-failing calls tolerated before the loop refuses
/// to re-execute and steers the model to change approach.
pub const REPEAT_FAIL_LIMIT: u32 = 3;

// ---------------------------------------------------------------------------
// Tool set and environment
// ---------------------------------------------------------------------------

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

    /// Whether the call can record an argument-validation failure ([`RepeatGuards::record`]): its arguments, coerced as it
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
        "git" => !mixdog_tools::git::git_call_mutates(args),
        "github" => !mixdog_tools::github::github_call_mutates(args),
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

/// How long a tool call may run, from its spec.
pub type DeadlineFn = Arc<dyn Fn(&ToolSpec) -> Option<Duration> + Send + Sync>;

/// The session's folder as it stands now (`resolveLiveToolCwd`: the session's own `cwd`, which a Project switch inside the
/// turn updates in place); none when the session holds none, and a call then starts in the folder its turn began in.
pub type LiveCwd = Arc<dyn Fn() -> Option<AbsPath> + Send + Sync>;

/// What every tool call of a run shares.
#[derive(Clone)]
pub struct ToolEnv {
    pub thread_id: ThreadId,
    pub turn_id: TurnId,
    pub cwd: AbsPath,
    pub surface: SurfaceKind,
    pub io: ToolIo,
    pub approvals: Arc<dyn ApprovalGate>,
    pub files: Arc<dyn FileService>,
    pub processes: Arc<dyn ProcessManager>,
    pub progress: Arc<dyn ProgressSink>,
    /// The per-call deadline of a tool (read-only I/O), if any.
    pub deadline_of: Option<DeadlineFn>,
    /// A worker turn's own completion hook (`AgentTurn.hooks.notify`, Node `notifyFn`): every
    /// call carries it in its options, and background work the call leaves running reports its
    /// completion through it before falling back to the owner's default delivery.
    pub notify: Option<ToolNotify>,
    /// The turn review the edit tools publish their per-call card diff to (`registerEditToolUiDiff`).
    pub review: Option<Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>>,
}

// ---------------------------------------------------------------------------
// Signatures and the repeat-failure guards
// ---------------------------------------------------------------------------

/// `_intraTurnSig`: the arguments as JSON with their top-level keys sorted; nested objects keep the order they came in.
pub(crate) fn call_signature(name: &str, args: &JsonValue) -> String {
    let body = match args {
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            let members: Vec<String> = keys
                .into_iter()
                .map(|key| format!("{}:{}", mixdog_js::json_stringify(&JsonValue::String(key.clone())), mixdog_js::json_stringify(&map[key])))
                .collect();
            format!("{{{}}}", members.join(","))
        }
        other => mixdog_js::json_stringify(other),
    };
    format!("{name}:{body}")
}

const FAILURE_PATH_KEYS: [&str; 9] = ["base_path", "cwd", "dir", "dir_path", "directory", "file_path", "files", "path", "paths"];

/// Node `path.resolve(cwd, value)`: the path against `cwd`, with `.` and `..` removed and no file system consulted.
pub(crate) fn resolve_lexically(value: &str, cwd: &std::path::Path) -> String {
    let path = std::path::Path::new(value);
    let joined = if path.is_absolute() { path.to_path_buf() } else { cwd.join(path) };
    let mut clean = std::path::PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::ParentDir => {
                clean.pop();
            }
            std::path::Component::CurDir => {}
            other => clean.push(other.as_os_str()),
        }
    }
    clean.to_string_lossy().into_owned()
}

const MCP_TOOL_PREFIX: &str = "mcp__plugin_mixdog_mixdog__";

pub(crate) fn arg_shape(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "null".into(),
        JsonValue::Array(items) => format!("array[{}]", items.iter().map(arg_shape).collect::<Vec<_>>().join(",")),
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            format!("{{{}}}", keys.into_iter().map(|k| format!("{k}:{}", arg_shape(&map[k]))).collect::<Vec<_>>().join(","))
        }
        JsonValue::Bool(_) => "boolean".into(),
        JsonValue::Number(_) => "number".into(),
        JsonValue::String(_) => "string".into(),
    }
}

/// The cycle length when `signature` would continue a 1..5-call pattern that
/// already repeated `limit` times in `history` (executed failures only);
/// otherwise 0.
fn pattern_would_continue(history: &[String], signature: &str, limit: u32) -> usize {
    let n = history.len();
    let limit = limit as usize;
    if limit == 0 {
        return 0;
    }
    for cycle_len in 1..=5 {
        let required = cycle_len * limit;
        if n < required {
            continue;
        }
        let start = n - required;
        let cycle = &history[start..start + cycle_len];
        if (0..required).all(|i| history[start + i] == cycle[i % cycle_len]) && signature == cycle[0] {
            return cycle_len;
        }
    }
    0
}

/// Cross-iteration repeat-failure guards. Distinct from the intra-turn dedup:
/// when the model re-issues an identical normalized call that already failed
/// [`REPEAT_FAIL_LIMIT`] times in a row, stop re-executing — the result will
/// not change and each retry burns a full model round trip. Any success clears
/// the chain.
#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
pub struct RepeatGuards {
    last: Option<(String, u32)>,
    history: Vec<String>,
    shape: Option<(String, u32)>,
    /// A tool batch has recorded an outcome (or the session record carried the keys): Node's
    /// `session._repeat*` fields exist from then on.
    kept: bool,
}

/// Which guard answers a call ([`RepeatGuards::skip`]).
enum Answer {
    /// The same normalized call failed in a row, or continues a repeated failure pattern of `cycle` calls.
    Repeat { cycle: usize },
    /// Equivalent malformed arguments failed validation `count` times in a row.
    Shape { count: u32 },
}

/// A call of a batch before the one judged, whose outcome is not recorded yet ([`RepeatGuards::could_answer`]).
pub(crate) enum Earlier {
    /// The batch answers it without running it, whatever the guards hold: it records nothing.
    Unrun,
    /// It runs and records its outcome under its guard keys; `guarded` when the repeat guards are asked first and may
    /// answer it instead, `malformed` when it can record a failed validation ([`ToolSet::may_fail_validation`]).
    Runs { sig: String, shape_sig: String, guarded: bool, malformed: bool },
}

impl RepeatGuards {
    /// The guards a session record carries (`_repeatFailGuard`, `_repeatFailHistory`, `_repeatArgShapeFailGuard`).
    pub fn from_saved(saved: &serde_json::Map<String, serde_json::Value>) -> Self {
        let guard = |key: &str| {
            let value = saved.get(key)?;
            Some((value.get("sig")?.as_str()?.to_owned(), u32::try_from(value.get("count")?.as_u64()?).ok()?))
        };
        let history = saved
            .get("_repeatFailHistory")
            .and_then(serde_json::Value::as_array)
            .map(|items| items.iter().filter_map(|item| item.as_str().map(str::to_owned)).collect())
            .unwrap_or_default();
        let kept = ["_repeatFailGuard", "_repeatFailHistory", "_repeatArgShapeFailGuard"].iter().any(|key| saved.contains_key(*key));
        Self { last: guard("_repeatFailGuard"), history, shape: guard("_repeatArgShapeFailGuard"), kept }
    }

    /// The session record's `_repeat*` fields; empty until a tool batch recorded an outcome.
    pub fn to_saved(&self) -> serde_json::Map<String, serde_json::Value> {
        let mut saved = serde_json::Map::new();
        if !self.kept {
            return saved;
        }
        let guard = |slot: &Option<(String, u32)>| match slot {
            Some((sig, count)) => serde_json::json!({ "sig": sig, "count": count }),
            None => serde_json::Value::Null,
        };
        saved.insert("_repeatFailGuard".into(), guard(&self.last));
        saved.insert("_repeatFailHistory".into(), serde_json::json!(self.history));
        saved.insert("_repeatArgShapeFailGuard".into(), guard(&self.shape));
        saved
    }

    /// Whether a guard could answer the call keyed `(sig, shape_sig)` when its batch reaches it, once `earlier` (the calls
    /// of the batch before it whose outcomes are not recorded yet) have recorded theirs. Every state the guards can then
    /// be in is judged as [`Self::skip`] judges: each earlier call that runs is recorded by [`Self::record`] as a success,
    /// a failure or, when it is malformed, a failed validation, and one the batch answers unrun, or a guard answers in that
    /// state, records nothing.
    pub(crate) fn could_answer(&self, earlier: &[Earlier], sig: &str, shape_sig: &str) -> bool {
        let mut states = std::collections::HashSet::from([self.clone()]);
        for call in earlier {
            let Earlier::Runs { sig: call_sig, shape_sig: call_shape, guarded, malformed } = call else { continue };
            let outcomes: &[(bool, bool)] = if *malformed { &[(false, false), (true, false), (true, true)] } else { &[(false, false), (true, false)] };
            states = states
                .into_iter()
                .flat_map(|state| {
                    if *guarded && state.answer(call_sig, call_shape).is_some() {
                        return vec![state];
                    }
                    outcomes
                        .iter()
                        .map(|&(failed, arg_failure)| {
                            let mut next = state.clone();
                            next.record(failed, call_sig.clone(), call_shape.clone(), arg_failure);
                            next
                        })
                        .collect()
                })
                .collect();
        }
        states.iter().any(|state| state.answer(sig, shape_sig).is_some())
    }

    /// The guard that answers the call keyed `(sig, shape_sig)` in this state, if one does.
    fn answer(&self, sig: &str, shape_sig: &str) -> Option<Answer> {
        let cycle = pattern_would_continue(&self.history, sig, REPEAT_FAIL_LIMIT);
        let same = self.last.as_ref().is_some_and(|(last, count)| last == sig && *count >= REPEAT_FAIL_LIMIT);
        if same || cycle > 0 {
            return Some(Answer::Repeat { cycle });
        }
        self.shape.as_ref().filter(|(s, count)| s == shape_sig && *count >= REPEAT_FAIL_LIMIT).map(|(_, count)| Answer::Shape { count: *count })
    }

    pub(crate) fn skip(&self, name: &str, sig: &str, shape_sig: &str) -> Option<String> {
        Some(match self.answer(sig, shape_sig)? {
            Answer::Repeat { cycle } => {
                let detail = if cycle > 1 {
                    format!("A {cycle}-call normalized failure pattern repeated {REPEAT_FAIL_LIMIT} times")
                } else {
                    format!("Identical normalized `{name}` call failed {} times", self.last.as_ref().map_or(REPEAT_FAIL_LIMIT, |(_, c)| *c))
                };
                format!("[repeat-failure-guard] {detail}; not re-executed. Retry only after its inputs or subject change; otherwise leave it unresolved.")
            }
            Answer::Shape { count } => format!(
                "[repeat-argument-shape-guard] Equivalent malformed `{name}` arguments failed validation {count} times; not re-executed. Correct required fields or types before retrying."
            ),
        })
    }

    pub(crate) fn record(&mut self, failed: bool, sig: String, shape_sig: String, arg_failure: bool) {
        fn bump(slot: &Option<(String, u32)>, sig: &str) -> (String, u32) {
            match slot {
                Some((s, c)) if s == sig => (s.clone(), c + 1),
                _ => (sig.to_owned(), 1),
            }
        }
        self.kept = true;
        if failed {
            self.last = Some(bump(&self.last, &sig));
            self.history.push(sig);
            if self.history.len() > 25 {
                let excess = self.history.len() - 25;
                self.history.drain(..excess);
            }
        } else {
            self.last = None;
            self.history.clear();
        }
        self.shape = (failed && arg_failure).then(|| bump(&self.shape, &shape_sig));
    }
}

// ---------------------------------------------------------------------------
// One call
// ---------------------------------------------------------------------------

pub(crate) struct Executed {
    pub(crate) message: AgentMessage,
    pub(crate) failed: bool,
    pub(crate) arg_failure: bool,
    /// The tool reported an ambiguous edit (`Conflict` with two matches or more: `isAmbiguousEditFailure`'s
    /// `old_string found N times`, never the `Conflict` of an anchor not found).
    pub(crate) conflict: bool,
    pub(crate) follow_ups: Vec<AgentMessage>,
    /// Served from the result cache: the id of the call that first delivered
    /// the body.
    pub(crate) cache_hit: Option<(String, crate::env::ReuseKind)>,
    pub(crate) reuse_write: Option<Box<dyn crate::env::ReuseWrite>>,
    /// The tool's result minus its `parts` and follow-ups (already in
    /// `message` / `follow_ups`); `None` for a call that did not run a tool.
    pub(crate) output: Option<ToolOutput>,
    /// The executor returned this text rather than throwing (a gate or hook denial): Node's early notice calls such
    /// a settled call a normal result, not an error.
    pub(crate) returned: bool,
    /// Dispatch to settle in ms (Node's `toolEndedAt - toolStartedAt`, the failure log's `tool_ms`); 0 for a
    /// call that did not run.
    pub(crate) tool_ms: i64,
    /// Every run of the call as (started, completed) ms when it ran more than once (Node's `executionIntervals`: an
    /// ambiguous edit's batch-group retry adds its run, failed or not); empty for one run, whose interval is its timing's.
    pub(crate) execution_intervals: Vec<(i64, i64)>,
}

impl Executed {
    pub(crate) fn error(call_id: &str, text: String) -> Self {
        Self {
            message: AgentMessage::tool_text(call_id, text, ToolKind::Error),
            failed: true,
            arg_failure: false,
            conflict: false,
            follow_ups: Vec::new(),
            cache_hit: None,
            reuse_write: None,
            output: None,
            returned: false,
            tool_ms: 0,
            execution_intervals: Vec::new(),
        }
    }

    /// The (started, completed) ms of each run of the call.
    pub(crate) fn intervals(&self) -> Vec<(i64, i64)> {
        if !self.execution_intervals.is_empty() {
            return self.execution_intervals.clone();
        }
        self.message.tool_timing.map(|t| vec![(t.execution_started_at, t.execution_completed_at)]).unwrap_or_default()
    }

    /// A call skipped, not run, because the earlier mutation it depends on failed (`waitForPreceding`).
    pub(crate) fn skipped(call_id: &str, text: String) -> Self {
        Self { message: AgentMessage::tool_text(call_id, text, ToolKind::Skipped), failed: false, ..Self::error(call_id, String::new()) }
    }

    /// A failure Node's executor returns as text (`return denial`): the call failed for the transcript, but it did
    /// not throw.
    pub(crate) fn returned(call_id: &str, text: String) -> Self {
        Self { returned: true, ..Self::error(call_id, text) }
    }
}

fn render_output(parts: Vec<ToolPart>) -> Content {
    let mut text_only = true;
    let mut rendered: Vec<ContentPart> = Vec::new();
    for part in parts {
        match part {
            ToolPart::Text(text) => rendered.push(ContentPart::Text(text, None)),
            ToolPart::Json(value) => rendered.push(ContentPart::Text(value.to_string(), None)),
            ToolPart::Image { mime, data, width, height } => {
                text_only = false;
                let source = match data {
                    ImageData::Bytes(bytes) => {
                        ImageSource::Base64 { data: base64::engine::general_purpose::STANDARD.encode(bytes), mime_type: mime, width, height }
                    }
                    ImageData::Blob(digest) => ImageSource::FileId(digest.as_str().to_owned()),
                };
                rendered.push(ContentPart::Image(source));
            }
            ToolPart::Document { mime, data } => {
                text_only = false;
                rendered.push(ContentPart::File {
                    source: BinarySource::Base64(base64::engine::general_purpose::STANDARD.encode(data)),
                    mime_type: mime,
                    filename: None,
                    text: None,
                });
            }
            ToolPart::File { mime, data, filename } => {
                text_only = false;
                rendered.push(ContentPart::File {
                    source: BinarySource::Base64(base64::engine::general_purpose::STANDARD.encode(data)),
                    mime_type: mime,
                    filename,
                    text: None,
                });
            }
        }
    }
    if text_only {
        let joined = rendered
            .into_iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) => Some(text),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        Content::Text(joined.into())
    } else {
        Content::Parts(rendered)
    }
}

fn result_text_failed(content: &Content, name: &str, explicit_success: bool) -> bool {
    !explicit_success
        && matches!(content, Content::Text(body)
        if crate::result_kind::classify_result_kind(body, name) == crate::result_kind::ResultKind::Error)
}

fn denial_for_unapproved(name: &str, detail: &str) -> String {
    let detail = detail.trim_end_matches(|c: char| c == '.' || mixdog_js::is_js_space(c));
    format!(
        "Error: tool \"{name}\" was not approved: {detail}. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it."
    )
}

/// `isInvalidToolArgsMarker` (`providers/lib/openai-tool-args.mjs`).
pub(crate) fn is_invalid_args_marker(arguments: &JsonValue) -> bool {
    arguments.get("__invalidToolArgs").and_then(JsonValue::as_bool) == Some(true)
}

/// Every call that went through `executeBatchCall` is a completed call and its result carries a `toolTiming`\n/// (`completedToolResult`, `tool-batch/finalize.mjs:295`), a refusal, an invalid-argument notice or a skip included; only a call the\n/// batch answers beforehand (a duplicate, a guard, a limit) has none. A call that ran has its own marks already.
pub(crate) fn stamp_timing(mut executed: Executed, dispatch_started_at: i64, clock: &dyn Clock) -> Executed {
    if executed.message.tool_timing.is_none() {
        let now = clock.now_ms();
        executed.message.tool_timing = Some(ToolTiming {
            dispatch_started_at,
            execution_started_at: now,
            execution_completed_at: now,
            postprocess_started_at: now,
            result_completed_at: now,
        });
    }
    executed
}

/// How long an ended call keeps to hand back its partial output after its own signal fired
/// (Node `READ_ONLY_IO_PARTIAL_GRACE_MS`, `tool-exec/read-only-deadline.mjs`).
const TOOL_GRACE: Duration = Duration::from_millis(1_500);

/// The tools Node runs inside `runReadOnlyIoWithDeadline` (`READ_ONLY_IO_TOOL_NAMES`, `tool-exec/read-only-deadline.mjs:6`).
const READ_ONLY_IO_TOOL_NAMES: [&str; 12] = ["read", "head", "tail", "wc", "summary", "hex", "grep", "glob", "find", "find_files", "list", "tree"];

/// `READ_ONLY_IO_TIMEOUT_MS` (`read-only-deadline.mjs:20`).
const READ_ONLY_IO_TIMEOUT: Duration = Duration::from_millis(20_000);

/// The largest delay a JavaScript timer keeps (`setTimeout` fires a longer one after 1 ms).
const TIMER_MAX_MS: f64 = 2_147_483_647.0;

/// `readOnlyIoTimeoutMs` on the variable's text. A value past the timer's range departs from Node: Node's `setTimeout` fires
/// such a timer after 1 ms (a `TimeoutOverflowWarning`), so every read-only call times out; here it is no deadline, as the
/// deadline instant would overflow.
fn io_timeout_from(raw: &str) -> Option<Duration> {
    let raw = mixdog_js::js_trim(raw);
    if raw == "0" {
        return None;
    }
    let configured = mixdog_js::string_to_number(raw);
    if !(configured.is_finite() && configured > 0.0) {
        return Some(READ_ONLY_IO_TIMEOUT);
    }
    let ms = configured.floor().max(1.0);
    (ms <= TIMER_MAX_MS).then(|| Duration::from_millis(ms as u64))
}

/// The outer deadline establishes that no result was returned, not which phase consumed the budget.
fn read_only_io_timeout(name: &str, timeout: Option<Duration>) -> ToolError {
    ToolError::new(
        ToolErrorCode::DeadlineExceeded { partial: false },
        format!("Error: read-only I/O tool \"{name}\" exceeded its {}ms deadline with no result returned.", timeout.map_or(0, |t| t.as_millis())),
    )
}

/// What a read-only I/O call that settled inside the grace after its deadline gives back (`read-only-deadline.mjs:99-107`): a result
/// with text, that text and the deadline notice (`withReadOnlyIoDeadlineNotice`); a structured result (one with an image or a
/// document) as it is; an empty result or a failure, the timeout.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured provider/tool/run failure by value without boxing or changing this API")]
fn graced(outcome: ToolOutcome, name: &str, timeout: Option<Duration>) -> ToolOutcome {
    let mut output = outcome.map_err(|_| read_only_io_timeout(name, timeout))?;
    output.meta.get_or_insert_with(|| serde_json::json!({}))["complete"] = JsonValue::Bool(false);
    if output.parts.iter().any(|part| matches!(part, ToolPart::Image { .. } | ToolPart::Document { .. } | ToolPart::File { .. })) {
        return Ok(output);
    }
    let Content::Text(text) = render_output(std::mem::take(&mut output.parts)) else {
        unreachable!("a result without images or documents renders as text");
    };
    if text.is_empty() {
        return Err(read_only_io_timeout(name, timeout));
    }
    let ms = timeout.map_or(0, |t| t.as_millis());
    output.parts = vec![ToolPart::Text(format!(
        "{text}\n[warning] read-only I/O tool \"{name}\" exceeded its {ms}ms deadline; output was returned, but completeness is unknown."
    ))];
    Ok(output)
}

/// A hook runs even once the run is cancelled, as in Node (best effort): a PostToolUseFailure
/// hook is how an aborted call is reported. A hook still running `TOOL_GRACE` after the cancel is dropped.
async fn hooked<T>(cancel: &CancellationToken, hook: impl Future<Output = T>) -> Option<T> {
    let mut hook = Box::pin(hook);
    Scope::new().cancel(cancel).run_with_grace(&mut hook, TOOL_GRACE, || {}).await.done()
}

/// The failure of a call that gave nothing back after the dispatcher ended the wait: its run was
/// cancelled (`cancelled` is that text), or the tool's deadline passed (Node `runReadOnlyIoWithDeadline`'s timeout text).
fn ended_error<T>(name: &str, ended: &Scoped<T>, timeout: Option<Duration>, cancelled: String) -> ToolError {
    match ended {
        Scoped::DeadlineExceeded => read_only_io_timeout(name, timeout),
        _ => ToolError::new(ToolErrorCode::Cancelled, cancelled),
    }
}

/// What a call the turn's abort ended reads: the eager entry's `Error: <message>` of the abort (`eager-dispatch/entry.mjs:44`), whose
/// message is the signal's reason (`SessionClosedError`'s text for a session's turn).
fn cancelled_text(signal: &crate::cancel::Cancel) -> String {
    format!("Error: {}", signal.reason())
}

/// Aborts a spawned task when its waiter stops waiting for it: a tool task's dispatcher, whether it
/// ended the wait (cancel, deadline) or was itself dropped by the batch, or an [`on_own_task`](crate::one_shot::on_own_task) caller.
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::AbortHandle);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

// ---------------------------------------------------------------------------
// The batch
// ---------------------------------------------------------------------------

/// Records one call into the incremental intra-turn duplicate tracker (`first_by_sig`).
/// Returns the first call's id when `call` is an identical read-only twin; a non-eligible call
/// between them clears `first_by_sig` and breaks the run.
pub(crate) fn record_intra_turn_duplicate(first_by_sig: &mut HashMap<String, String>, call: &ToolCall, tools: &ToolSet) -> Option<String> {
    if call.id.is_empty() {
        return None;
    }
    if !tools.dedup_eligible(&call.name, &call.arguments) {
        first_by_sig.clear();
        return None;
    }
    let sig = call_signature(&call.name, &call.arguments);
    match first_by_sig.get(&sig) {
        None => {
            first_by_sig.insert(sig, call.id.clone());
            None
        }
        Some(first) => Some(first.clone()),
    }
}

/// The array inputs of the tools that take several targets in one call (`ARRAY_INPUTS`, `tool-batch-trace.mjs:6`), each dimension
/// counted on its own.
fn array_inputs(tool: &str) -> Option<&'static [&'static str]> {
    match tool {
        "read" => Some(&["file_path", "path"]),
        "grep" => Some(&["pattern", "path"]),
        "glob" => Some(&["pattern"]),
        "git" => Some(&["command"]),
        "code_graph" => Some(&["files", "symbols"]),
        _ => None,
    }
}

/// `recordToolBatch`'s record of a batch of execution calls.
fn tool_batch(iteration: u32, calls: &[ToolCall]) -> ToolBatch {
    ToolBatch {
        iteration,
        calls: calls
            .iter()
            .map(|call| ToolBatchCall {
                tool_call_id: call.id.clone(),
                tool_name: call.name.clone(),
                array_lengths: array_inputs(&call.name).map(|fields| {
                    fields
                        .iter()
                        .filter_map(|field| call.arguments.get(*field).and_then(|value| value.as_array()).map(|items| ((*field).to_owned(), items.len())))
                        .collect()
                }),
            })
            .collect(),
    }
}
pub(crate) type CallFuture = Pin<Box<dyn Future<Output = (usize, Executed)> + Send>>;

#[cfg(test)]
#[path = "tools_browser_media_tests.rs"]
mod browser_media_tests;

#[cfg(test)]
mod tests {
    /// An image the tool reported the size of reaches the model-bound block with it (Node's `{ type: 'image', width, height, source }`); one
    /// with no known size has none.
    #[test]
    fn an_image_keeps_the_size_its_tool_reported() {
        let image = |width, height| ToolPart::Image { mime: "image/jpeg".into(), data: ImageData::Bytes(vec![1, 2, 3]), width, height };
        let Content::Parts(parts) = super::render_output(vec![ToolPart::Text("t".into()), image(Some(1280), Some(720)), image(None, None)]) else {
            panic!("parts")
        };
        let sizes: Vec<_> = parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Image(ImageSource::Base64 { width, height, .. }) => Some((*width, *height)),
                _ => None,
            })
            .collect();
        assert_eq!(sizes, [(Some(1280), Some(720)), (None, None)]);
    }

    use super::*;

    /// Answers only when released; signals when it starts and when it is dropped. With `honours`
    /// it returns partial output once its token fires, otherwise it ignores the token.
    struct Stuck {
        honours: bool,
        spec: ToolSpec,
        started: Arc<tokio::sync::Notify>,
        signalled: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        dropped: std::sync::Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    }

    struct Plain {
        spec: ToolSpec,
        agent: Option<ToolSpec>,
    }

    #[async_trait::async_trait]
    impl Tool for Plain {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        fn agent_spec(&self) -> Option<&ToolSpec> {
            self.agent.as_ref()
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            Ok(ToolOutput::default())
        }
    }

    fn plain(name: &str, description: &str, public: bool, agent: Option<&str>) -> Arc<dyn Tool> {
        let spec = ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public,
            aliases: Vec::new(),
            description: description.into(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: Default::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        };
        let agent = agent.map(|text| ToolSpec { description: text.into(), ..spec.clone() });
        Arc::new(Plain { spec, agent })
    }

    /// A deferred tool called by its name beats an alias of another tool that spells the same: `terminal` is an alias of
    /// the foreign `run` adapter, and the registry's `terminal` tool is what a call of that name runs.
    #[test]
    fn a_registered_tool_of_the_called_name_outranks_an_alias_of_another_tool() {
        struct Registry(Vec<Arc<dyn Tool>>);
        impl mixdog_tools::policy::ToolResolver for Registry {
            fn resolve(&self, _: Option<&str>, name: &str) -> Option<Arc<dyn Tool>> {
                self.0.iter().find(|tool| tool.spec().name == name).cloned()
            }
        }
        let run: Arc<dyn Tool> =
            Arc::new(Plain { spec: ToolSpec { aliases: vec!["terminal".into()], ..plain("run", "", false, None).spec().clone() }, agent: None });
        let terminal = plain("terminal", "side terminal", true, None);
        let surface = ToolSet::new(vec![run.clone()]).with_registry(Arc::new(Registry(vec![run.clone(), terminal])), None);
        assert_eq!(surface.resolve("terminal").unwrap().spec().name, "terminal");
        assert_eq!(surface.resolve("run").unwrap().spec().name, "run");
        let alone = ToolSet::new(vec![run.clone()]);
        assert_eq!(alone.resolve("terminal").unwrap().spec().name, "run", "with no registered terminal the foreign name stays refused by the adapter");
    }

    /// A `public: false` tool is in the set (a rewritten call finds it by name) but never in what the
    /// model is sent; a delegated agent is sent a tool's agent text.
    #[test]
    fn definitions_leave_out_unlisted_tools_and_follow_the_agent_text() {
        let set = ToolSet::new(vec![
            plain("web_fetch", "fetch", true, None),
            plain("local_fetch", "loopback", false, None),
            plain("task", "lead text", true, Some("agent text")),
        ]);
        let sent = |set: &ToolSet| set.definitions().into_iter().map(|d| (d.name, d.description)).collect::<Vec<_>>();
        assert!(set.get("local_fetch").is_some());
        assert_eq!(sent(&set), [("web_fetch".to_owned(), "fetch".to_owned()), ("task".to_owned(), "lead text".to_owned())]);
        assert_eq!(sent(&set.clone().for_agent(true)), [("web_fetch".to_owned(), "fetch".to_owned()), ("task".to_owned(), "agent text".to_owned())]);
    }

    /// A delegated agent's call is coerced to and timed by the agent's definition (Node's `git` and
    /// `task` differ for it in schema and text), the Lead's by the Lead's.
    #[test]
    fn a_call_is_judged_by_the_definition_of_its_surface() {
        let task = plain("task", "lead text", true, Some("agent text"));
        let set = ToolSet::new(vec![task.clone()]);
        assert_eq!(set.spec_of(&task).description, "lead text");
        assert_eq!(set.clone().for_agent(true).spec_of(&task).description, "agent text");
        let git = plain("git", "same", true, None);
        assert_eq!(set.for_agent(true).spec_of(&git).description, "same");
    }

    struct NoClock;

    struct OnDrop(Option<tokio::sync::oneshot::Sender<()>>);
    impl Drop for OnDrop {
        fn drop(&mut self) {
            if let Some(tx) = self.0.take() {
                let _ = tx.send(());
            }
        }
    }

    #[async_trait::async_trait]
    impl Tool for Stuck {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            let _guard = OnDrop(self.dropped.lock().unwrap().take());
            self.started.notify_one();
            if self.honours {
                ctx.cancel.cancelled().await;
                return Ok(ToolOutput { parts: vec![ToolPart::Text("partial".into())], ..ToolOutput::default() });
            }
            // It sees its signal and goes on regardless, until it is released.
            ctx.cancel.cancelled().await;
            self.signalled.notify_one();
            self.release.notified().await;
            Ok(ToolOutput { parts: vec![ToolPart::Text("ran".into())], ..ToolOutput::default() })
        }
    }

    fn stuck_call(name: &str) -> ToolCall {
        ToolCall { id: "c1".into(), name: name.into(), arguments: serde_json::json!({}), native_type: None }
    }

    type Seen = Arc<std::sync::Mutex<Vec<(&'static str, Option<std::path::PathBuf>)>>>;

    /// Says which folder each stage of one call used.
    struct Witness {
        seen: Seen,
        live: Arc<std::sync::Mutex<AbsPath>>,
        spec: ToolSpec,
    }

    #[async_trait::async_trait]
    impl Tool for Witness {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, ctx: &ToolContext, _: JsonValue) -> ToolOutcome {
            self.seen.lock().unwrap().push(("run", Some(ctx.cwd.as_path().to_path_buf())));
            Ok(ToolOutput { parts: vec![ToolPart::Text("ok".into())], ..ToolOutput::default() })
        }
    }

    #[async_trait::async_trait]
    impl ToolGate for Witness {
        async fn check_call(&self, _: &str, call: &GateCall) -> GateDecision {
            self.seen.lock().unwrap().push(("approve", call.cwd.clone()));
            GateDecision::Allow
        }
    }

    struct Starts;
    impl crate::agent_tool::flow::seams::TaskStarts for Starts {
        fn record(&self, _: &str, _: &str) {}
        fn take(&self, call: &str) -> Vec<String> {
            if call == "c_agent" { vec!["task_1".into()] } else { Vec::new() }
        }
    }

    use mixdog_core_api::domain::approval::ApprovalAsk;

    struct AskEveryCall;
    #[async_trait::async_trait]
    impl ToolGate for AskEveryCall {
        async fn check_call(&self, _call_id: &str, call: &GateCall) -> GateDecision {
            use mixdog_core_api::domain::approval::ApprovalKind;
            GateDecision::Ask(Box::new(GateAsk {
                reason: "needs a person".into(),
                ask: ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some(call.name.clone()),
                    action_kind: None,
                    reason: Some("needs a person".into()),
                    payload: call.args.clone(),
                    remember: Vec::new(),
                    expires_after: None,
                },
                call: None,
            }))
        }
    }

    /// The person approves in the same step as the turn is cancelled: the answer and the cancel are both there before the call goes on.
    struct ApprovesAsTheTurnIsCancelled(CancellationToken);
    #[async_trait::async_trait]
    impl ApprovalGate for ApprovesAsTheTurnIsCancelled {
        async fn request(&self, _ask: ApprovalAsk) -> ApprovalResolution {
            self.0.cancel();
            ApprovalResolution::Decided {
                decision: mixdog_protocol::ToolApprovalDecision {
                    approved: true,
                    reason: None,
                    answers: None,
                    reply: None,
                    response: None,
                    edited_args: None,
                    remember: None,
                    scope: None,
                },
                device: "desk".into(),
                connection_kind: mixdog_protocol::ConnectionKind::Desktop,
                at: 0,
            }
        }
    }

    /// Fails as ambiguous until it is called as a same-anchor batch member, then edits.
    struct AmbiguousUntilOccupied {
        spec: ToolSpec,
        seen: std::sync::Mutex<Vec<Option<EditOccurrence>>>,
    }

    #[async_trait::async_trait]
    impl Tool for AmbiguousUntilOccupied {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, ctx: &ToolContext, _: JsonValue) -> ToolOutcome {
            self.seen.lock().unwrap().push(ctx.options.edit_occurrence);
            match ctx.options.edit_occurrence {
                Some(_) => Ok(ToolOutput { parts: vec![ToolPart::Text("Updated a.txt (1 replacement)".into())], ..ToolOutput::default() }),
                None => Err(ToolError::new(ToolErrorCode::Conflict { matches: 2 }, "Error: edit failed (old_string found 2 times)")),
            }
        }
    }

    struct Ticking(std::sync::atomic::AtomicI64);

    /// `readOnlyIoTimeoutMs` on the variable's text: `0` none, a negative or non-numeric value the default, a positive one its whole
    /// ms; a value past a JavaScript timer's range is none, not a deadline whose instant overflows.
    #[test]
    fn the_io_timeout_variable_is_read_as_node_reads_it() {
        assert_eq!(io_timeout_from(""), Some(READ_ONLY_IO_TIMEOUT));
        assert_eq!(io_timeout_from(" 0 "), None);
        assert_eq!(io_timeout_from("-5"), Some(READ_ONLY_IO_TIMEOUT));
        assert_eq!(io_timeout_from("abc"), Some(READ_ONLY_IO_TIMEOUT));
        assert_eq!(io_timeout_from("Infinity"), Some(READ_ONLY_IO_TIMEOUT));
        assert_eq!(io_timeout_from("0.4"), Some(Duration::from_millis(1)));
        assert_eq!(io_timeout_from("1500.9"), Some(Duration::from_millis(1500)));
        assert_eq!(io_timeout_from("2147483647"), Some(Duration::from_millis(2_147_483_647)));
        assert_eq!(io_timeout_from("2147483648"), None);
        assert_eq!(io_timeout_from("1e30"), None);
    }

    #[test]
    fn repeat_failure_cycles_are_detected() {
        let h = |items: &[&str]| items.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(pattern_would_continue(&h(&["a", "a", "a"]), "a", 3), 1);
        assert_eq!(pattern_would_continue(&h(&["a", "a"]), "a", 3), 0);
        let cycle = h(&["a", "b", "a", "b", "a", "b"]);
        assert_eq!(pattern_would_continue(&cycle, "a", 3), 2);
        assert_eq!(pattern_would_continue(&cycle, "b", 3), 0);
    }

    #[test]
    fn a_success_clears_the_failure_chain() {
        let mut guards = RepeatGuards::default();
        for _ in 0..3 {
            guards.record(true, "read:{}".into(), "read:{}".into(), false);
        }
        assert!(guards.skip("read", "read:{}", "read:{}").is_some());
        guards.record(false, "grep:{}".into(), "grep:{}".into(), false);
        assert!(guards.skip("read", "read:{}", "read:{}").is_none());
    }

    #[test]
    fn signatures_ignore_top_level_key_order() {
        let a = serde_json::json!({"b": 1, "a": [1, {"y": 2, "x": 3}]});
        let b = serde_json::json!({"a": [1, {"y": 2, "x": 3}], "b": 1});
        assert_eq!(call_signature("t", &a), call_signature("t", &b));
        assert_eq!(arg_shape(&a), "{a:array[number,{x:number,y:number}],b:number}");
    }

    impl crate::env::Clock for NoClock {
        fn now_ms(&self) -> i64 {
            0
        }
    }
    struct Held {
        env: CallEnv,
        started: Arc<tokio::sync::Notify>,
        signalled: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        dropped: tokio::sync::oneshot::Receiver<()>,
    }
    fn stuck_env(deadline: Option<Duration>, honours: bool, name: &str) -> Held {
        use mixdog_core_api::domain::mock::{MockApprovalGate, MockFileService, MockProcessManager, MockProgress};
        let started = Arc::new(tokio::sync::Notify::new());
        let signalled = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let (tx, dropped) = tokio::sync::oneshot::channel();
        let tool = Arc::new(Stuck {
            honours,
            signalled: signalled.clone(),
            release: release.clone(),
            spec: ToolSpec {
                name: name.into(),
                title: None,
                trigger: None,
                public: true,
                aliases: Vec::new(),
                description: "stuck".into(),
                input_schema: serde_json::json!({"type": "object"}),
                annotations: Default::default(),
                parallel_safe: true,
                exclusive_with: Vec::new(),
            },
            started: started.clone(),
            dropped: std::sync::Mutex::new(Some(tx)),
        });
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let env = CallEnv {
            reuse: None,
            tools: ToolSet::new(vec![tool]),
            gate: Arc::new(crate::env::AllowAll),
            hooks: None,
            observer: Arc::new(crate::env::NullObserver),
            guards: Arc::new(crate::env::NoGuards),
            mcp: None,
            prepared: false,
            bypass_reuse: false,
            native_pdf: false,
            sees_images: false,
            outside: false,
            answer_by: Default::default(),
            response: None,
            computer_coordinate_space: Default::default(),
            live_cwd: None,
            clock: Arc::new(NoClock),
            tool_env: ToolEnv {
                thread_id: ThreadId::from("t"),
                turn_id: TurnId::from("r"),
                cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(MockApprovalGate::default()),
                files: Arc::new(MockFileService::default()),
                processes: Arc::new(MockProcessManager::default()),
                progress: Arc::new(MockProgress::default()),
                deadline_of: deadline.map(|d| Arc::new(move |_: &ToolSpec| Some(d)) as DeadlineFn),
                notify: None,
                review: None,
            },
            signal: crate::cancel::Cancel::from_token(&cancel),
            cancel,
        };
        Held { env, started, signalled, release, dropped }
    }
    #[async_trait::async_trait]
    impl crate::env::ToolHooks for Witness {
        async fn after_tool(&self, _: &str, call: &GateCall, _: &str) -> Option<String> {
            self.seen.lock().unwrap().push(("report", call.cwd.clone()));
            None
        }
    }
    /// The Project switch completes while the call awaits its catalog refresh.
    #[async_trait::async_trait]
    impl crate::env::McpCatalog for Witness {
        async fn refresh(&self) {
            *self.live.lock().unwrap() = AbsPath::new(std::env::temp_dir().join("b")).unwrap();
        }
    }
    /// `prepareToolCall` reads the session's folder once per call: a switch that lands during the call's first await moves neither
    /// its approval, its run nor its PostToolUse report, which all name the folder the call was prepared in.
    #[tokio::test]
    async fn a_switch_during_the_catalog_refresh_moves_no_stage_of_the_call() {
        let a = AbsPath::new(std::env::temp_dir().join("a")).unwrap();
        let live = Arc::new(std::sync::Mutex::new(a.clone()));
        let seen: Seen = Arc::default();
        let witness = Arc::new(Witness {
            seen: seen.clone(),
            live: live.clone(),
            spec: ToolSpec {
                name: "mcp__srv__probe".into(),
                title: None,
                trigger: None,
                public: true,
                aliases: Vec::new(),
                description: "probe".into(),
                input_schema: serde_json::json!({"type": "object"}),
                annotations: Default::default(),
                parallel_safe: true,
                exclusive_with: Vec::new(),
            },
        });
        let mut env = stuck_env(None, true, "mcp__srv__probe").env;
        env.tools = ToolSet::new(vec![witness.clone()]);
        env.gate = witness.clone();
        env.hooks = Some(witness.clone());
        env.mcp = Some(witness.clone());
        env.live_cwd = Some(Arc::new({
            let live = live.clone();
            move || Some(live.lock().unwrap().clone())
        }));
        let executed = execute_call(stuck_call("mcp__srv__probe"), Arc::new(env)).await;
        assert!(!executed.failed, "{}", executed.message.text());
        let a = Some(a.as_path().to_path_buf());
        assert_eq!(*seen.lock().unwrap(), [("approve", a.clone()), ("run", a.clone()), ("report", a)]);
    }
    /// An `agent` call's result names the jobs it started (`agentTaskIds`, `[]` for none); another tool's result carries none.
    #[tokio::test]
    async fn an_agent_calls_result_names_the_jobs_it_started() {
        crate::agent_tool::flow::seams::bind_call_starts(Arc::new(Starts));
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "probe".into(),
            input_schema: serde_json::json!({"type": "object"}),
            annotations: Default::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        };
        let witness = |name: &str| {
            Arc::new(Witness { seen: Arc::default(), live: Arc::new(std::sync::Mutex::new(AbsPath::new(std::env::temp_dir()).unwrap())), spec: spec(name) })
        };
        let mut env = stuck_env(None, true, "agent").env;
        env.tools = ToolSet::new(vec![witness("agent"), witness("probe")]);
        let env = Arc::new(env);
        let call = |id: &str, name: &str| ToolCall { id: id.into(), name: name.into(), arguments: serde_json::json!({}), native_type: None };
        let started = execute_call(call("c_agent", "agent"), env.clone()).await;
        let none = execute_call(call("c_other", "agent"), env.clone()).await;
        let other = execute_call(call("c_probe", "probe"), env).await;
        assert_eq!(started.message.agent_task_ids, Some(vec!["task_1".to_owned()]));
        assert_eq!(none.message.agent_task_ids, Some(Vec::new()));
        assert_eq!(other.message.agent_task_ids, None);
    }
    /// Node's read-only I/O wrapper rejects the moment the parent signal aborts (`read-only-deadline.mjs:65`): no grace.
    #[tokio::test(start_paused = true)]
    async fn a_read_only_io_tool_is_released_the_moment_the_run_is_cancelled() {
        let held = stuck_env(None, false, "read");
        let cancel = held.env.cancel.clone();
        let call = tokio::spawn(execute_call(stuck_call("read"), Arc::new(held.env)));
        held.started.notified().await;
        let at = tokio::time::Instant::now();
        cancel.cancel();
        let executed = call.await.unwrap();
        assert!(executed.failed);
        // A bare abort's reason (no session close named one): Node's `AbortError` message.
        assert_eq!(executed.message.text(), format!("Error: {}", crate::cancel::ABORTED));
        assert_eq!(at.elapsed(), Duration::ZERO, "no grace on a cancel");
        held.dropped.await.expect("the tool task was aborted, not left running");
    }
    /// Any other tool runs outside that wrapper (`runReadOnlyIoWithDeadline`, `:47`): the cancel reaches it through its token and the
    /// call waits for it, past the grace a read-only I/O tool gets at its deadline, and takes what it returns.
    #[tokio::test(start_paused = true)]
    async fn another_tool_is_waited_for_after_the_cancel_until_it_settles() {
        let held = stuck_env(None, false, "probe_write");
        let cancel = held.env.cancel.clone();
        let call = tokio::spawn(execute_call(stuck_call("probe_write"), Arc::new(held.env)));
        held.started.notified().await;
        cancel.cancel();
        // The tool has seen its signal: whatever the call waits on now is armed. Past a read-only I/O tool's grace, it is released.
        held.signalled.notified().await;
        tokio::time::advance(TOOL_GRACE * 2).await;
        held.release.notify_one();
        let executed = call.await.unwrap();
        assert!(!executed.failed);
        assert_eq!(executed.message.text(), "ran");
    }
    #[tokio::test(start_paused = true)]
    async fn a_tool_that_answers_its_signal_keeps_its_partial_output() {
        let held = stuck_env(None, true, "stuck");
        let cancel = held.env.cancel.clone();
        let call = tokio::spawn(execute_call(stuck_call("stuck"), Arc::new(held.env)));
        held.started.notified().await;
        cancel.cancel();
        let executed = call.await.unwrap();
        assert!(!executed.failed);
        assert_eq!(executed.message.text(), "partial");
    }
    /// Node checks the abort once the decision is in (`tool-exec.mjs:105`): an approval that settles with the cancel never runs the tool.
    #[tokio::test(start_paused = true)]
    async fn an_approval_that_settles_with_the_cancel_never_runs_the_tool() {
        let mut held = stuck_env(None, false, "probe_write");
        held.env.gate = Arc::new(AskEveryCall);
        held.env.tool_env.approvals = Arc::new(ApprovesAsTheTurnIsCancelled(held.env.cancel.clone()));
        // A dispatched tool would hold the call (it waits for a release that never comes); its start ends the test first.
        let started = held.started.clone();
        let executed = tokio::select! {
            executed = execute_call(stuck_call("probe_write"), Arc::new(held.env)) => executed,
            () = started.notified() => panic!("the tool ran after an approval that settled with the cancel"),
        };
        assert_eq!(executed.message.text(), format!("Error: {}", crate::cancel::ABORTED));
        assert_eq!(held.dropped.try_recv(), Err(tokio::sync::oneshot::error::TryRecvError::Closed), "the tool never started");
    }
    #[tokio::test(start_paused = true)]
    async fn a_tool_that_outlives_its_deadline_is_released_and_aborted() {
        let Held { env, dropped, .. } = stuck_env(Some(Duration::ZERO), false, "stuck");
        let env = Arc::new(env);
        let executed = execute_call(stuck_call("stuck"), env).await;
        assert!(executed.failed);
        assert_eq!(executed.message.text(), "Error: read-only I/O tool \"stuck\" exceeded its 0ms deadline with no result returned.");
        // The task may not have started before the deadline fired; either way it ends.
        let _ = dropped.await;
    }
    /// `runReadOnlyIoWithDeadline` (`read-only-deadline.mjs:96-104`): a tool that hands back text within the grace after its deadline
    /// keeps it, with the deadline notice after it.
    #[tokio::test(start_paused = true)]
    async fn a_read_only_io_tool_that_answers_its_deadline_keeps_its_partial_output_with_the_notice() {
        let held = stuck_env(Some(Duration::from_millis(20_000)), true, "grep");
        let call = tokio::spawn(execute_call(stuck_call("grep"), Arc::new(held.env)));
        held.started.notified().await;
        tokio::time::advance(Duration::from_millis(20_000)).await;
        let executed = call.await.unwrap();
        assert!(!executed.failed);
        assert_eq!(
            executed.message.text(),
            "partial\n[warning] read-only I/O tool \"grep\" exceeded its 20000ms deadline; output was returned, but completeness is unknown."
        );
    }
    impl crate::env::Clock for Ticking {
        fn now_ms(&self) -> i64 {
            self.0.fetch_add(10, std::sync::atomic::Ordering::Relaxed)
        }
    }
    /// `rerunAmbiguousEdit` (`tool-batch/execute-call.mjs:219,263`): the retry is told how many occurrences remain through the call's
    /// options, and the call keeps the run that failed as ambiguous beside the retry's.
    #[tokio::test]
    async fn an_ambiguous_edit_retried_in_its_group_keeps_both_runs() {
        let mut held = stuck_env(None, false, "edit");
        let tool = Arc::new(AmbiguousUntilOccupied { spec: plain("edit", "edit", true, None).spec().clone(), seen: Default::default() });
        held.env.tools = ToolSet::new(vec![tool.clone() as Arc<dyn Tool>]);
        held.env.clock = Arc::new(Ticking(std::sync::atomic::AtomicI64::new(0)));
        let env = Arc::new(held.env);
        let call = stuck_call("edit");
        let first = execute_call(call.clone(), Arc::clone(&env)).await;
        assert!(first.conflict);
        let group: crate::batch::EditGroup = Arc::new(std::sync::Mutex::new(crate::batch::EditGroupState { total: 2, done: 0, skip: 0 }));
        let executed = crate::batch::retry_in_group(call, env, Some(group), first).await;
        assert!(!executed.failed);
        assert_eq!(*tool.seen.lock().unwrap(), [None, Some(EditOccurrence { expected: 2, skip: 0 })]);
        let runs = executed.intervals();
        assert_eq!(runs.len(), 2, "{runs:?}");
        assert!(runs[0].1 <= runs[1].0, "the failed run, then the retry: {runs:?}");
    }

    struct FailingRerun {
        spec: ToolSpec,
        calls: std::sync::atomic::AtomicU32,
    }

    #[async_trait::async_trait]
    impl Tool for FailingRerun {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
            let n = self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if n == 0 {
                Err(ToolError::new(ToolErrorCode::Conflict { matches: 2 }, "Error: edit failed (stale first run)"))
            } else {
                Err(ToolError::new(ToolErrorCode::Conflict { matches: 3 }, "Error: edit failed (fresh rerun)"))
            }
        }
    }

    #[tokio::test]
    async fn failed_group_rerun_returns_fresh_error() {
        let mut held = stuck_env(None, false, "edit");
        let tool = Arc::new(FailingRerun { spec: plain("edit", "edit", true, None).spec().clone(), calls: std::sync::atomic::AtomicU32::new(0) });
        held.env.tools = ToolSet::new(vec![tool as Arc<dyn Tool>]);
        held.env.clock = Arc::new(Ticking(std::sync::atomic::AtomicI64::new(0)));
        let env = Arc::new(held.env);
        let call = stuck_call("edit");
        let first = execute_call(call.clone(), Arc::clone(&env)).await;
        assert!(first.conflict);
        let group: crate::batch::EditGroup = Arc::new(std::sync::Mutex::new(crate::batch::EditGroupState { total: 2, done: 0, skip: 0 }));
        let executed = crate::batch::retry_in_group(call, env, Some(group), first).await;
        assert!(executed.failed);
        assert_eq!(executed.message.text(), "Error: edit failed (fresh rerun)");
    }
}

/// Lexical `normalize`/`resolve` of a path value against `cwd`, lowercased on
/// Windows and with `/` separators, so two spellings of one path agree.
fn normalize_failure_path(value: &str, cwd: &std::path::Path) -> String {
    let has_scheme = value.split_once("://").is_some_and(|(scheme, _)| {
        let mut chars = scheme.chars();
        chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
    });
    if value.is_empty() || has_scheme {
        return value.to_owned();
    }
    // An absolute value (on Windows also one rooted without a drive, `/x`) is normalized where it stands, not placed under `cwd`.
    let mut out = if mixdog_js::nodepath::is_absolute_host(value) {
        mixdog_js::nodepath::normalize_host(value)
    } else {
        mixdog_js::nodepath::resolve_host(&[&cwd.to_string_lossy(), value])
    };
    if cfg!(windows) {
        out = out.to_lowercase();
    }
    out.replace('\\', "/")
}
fn canonical_failure(value: &JsonValue, key: &str, cwd: &std::path::Path, out: &mut String) {
    match value {
        JsonValue::String(s) if FAILURE_PATH_KEYS.contains(&key.to_lowercase().as_str()) => {
            out.push_str(&JsonValue::String(normalize_failure_path(s, cwd)).to_string());
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_failure(item, key, cwd, out);
            }
            out.push(']');
        }
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort_by(|a, b| a.encode_utf16().cmp(b.encode_utf16()));
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&JsonValue::String(k.clone()).to_string());
                out.push(':');
                canonical_failure(&map[k], k, cwd, out);
            }
            out.push('}');
        }
        other => out.push_str(&mixdog_js::json_stringify(other)),
    }
}
/// The repeat-failure signature: the call with path-valued arguments
/// normalized against `cwd`.
pub(crate) fn failure_signature(name: &str, args: &JsonValue, cwd: &std::path::Path) -> String {
    let bare = name.strip_prefix(MCP_TOOL_PREFIX).unwrap_or(name);
    let mut out = format!("{bare}:");
    canonical_failure(args, "", cwd, &mut out);
    out
}
pub(crate) struct CallEnv {
    pub(crate) reuse: Option<Arc<dyn crate::env::ResultReuse>>,
    pub(crate) tools: ToolSet,
    pub(crate) gate: Arc<dyn ToolGate>,
    pub(crate) hooks: Option<Arc<dyn crate::env::ToolHooks>>,
    pub(crate) observer: Arc<dyn crate::env::RunObserver>,
    pub(crate) guards: Arc<dyn TurnGuards>,
    pub(crate) tool_env: ToolEnv,
    /// Each call reads the session's folder when it starts, not the turn's (`prepareToolCall`, `call-prep.mjs:69`).
    pub(crate) live_cwd: Option<LiveCwd>,
    pub(crate) cancel: CancellationToken,
    /// The run's abort signal over `cancel`: a call its abort ends reads its reason.
    pub(crate) signal: crate::cancel::Cancel,
    /// The run's clock, for a call's `toolTiming`.
    pub(crate) clock: Arc<dyn crate::env::Clock>,
    /// The session's MCP catalog, refreshed around the call (`prepareToolCall`, `executeTool`).
    pub(crate) mcp: Option<Arc<dyn crate::env::McpCatalog>>,
    /// The call's preparation refresh already ran when the call was started (a streamed call with nothing to wait for).
    pub(crate) prepared: bool,
    /// Skip result-reuse lookup and fill because an earlier reuse-invalidating call in this batch has not finished.
    pub(crate) bypass_reuse: bool,
    /// The run's provider takes a PDF as a native document block (`providerNativePdf`), which a call carries to `read`.
    pub(crate) native_pdf: bool,
    /// The run's model sees images (`pdfReadModes`' `seesImages`), which a call carries to `read`.
    pub(crate) sees_images: bool,
    /// The calls are an outside agent's ([`crate::handed`]): its model does not read the session's rows.
    pub(crate) outside: bool,
    /// When that agent must have the calls' answers ([`CallOptions::answer_by`]), read as each call's tool starts.
    pub(crate) answer_by: AnswerBy,
    /// The model response the calls came in ([`CallOptions::response`]).
    pub(crate) response: Option<u64>,
    /// Pointer coordinate convention declared for the active model/route on `computer` calls.
    pub(crate) computer_coordinate_space: mixdog_core_api::domain::computer::CoordinateSpace,
}
/// When an agent outside the loop must have the answer to the call it waits on ([`CallOptions::answer_by`]), shared by a run
/// and its calls: cleared for a call that agent no longer waits on, which a tool that has not started yet then never sees.
pub(crate) type AnswerBy = Arc<std::sync::Mutex<Option<Instant>>>;
impl CallEnv {
    /// The folder a call starts in: the session's live one, else the turn's.
    pub(crate) fn cwd_now(&self) -> AbsPath {
        self.live_cwd.as_ref().and_then(|live| live()).unwrap_or_else(|| self.tool_env.cwd.clone())
    }
}
/// Policy, approval wait, then the tool task. Awaiting the approval is a
/// cancel-safe wait: the run's token ends it from outside.
#[cfg(test)]
async fn execute_call(call: ToolCall, env: Arc<CallEnv>) -> Executed {
    execute_call_occupying(call, env, None).await
}
/// `execute_call` with the caller's `options.editOccurrence` (a same-anchor batch retry), passed beside the model's arguments as
/// Node passes it, never through them.
pub(crate) async fn execute_call_occupying(call: ToolCall, env: Arc<CallEnv>, edit_occurrence: Option<EditOccurrence>) -> Executed {
    let cwd = env.cwd_now();
    execute_call_at(call, env, cwd, edit_occurrence, None, None).await
}
/// `prepareToolCall`'s one read of the session's folder, made by the caller and carried: the gate, the approval, the tool, the hooks
/// and the call's report all use `cwd`, and nothing after this reads the session's folder again for the call. The tool
/// reports as `execution`, begun by a caller that may end it first, or as one begun where the tool starts; either is over
/// when the tool returns or this is left.
pub(crate) async fn execute_call_at(
    call: ToolCall,
    env: Arc<CallEnv>,
    cwd: AbsPath,
    edit_occurrence: Option<EditOccurrence>,
    dispatch_started_at: Option<i64>,
    execution: Option<crate::execution::Execution>,
) -> Executed {
    let dispatch_started_at = dispatch_started_at.unwrap_or_else(|| env.clock.now_ms());
    // A `call_tool` whose arguments did not parse is a projection failure (`tool-call-resolution.mjs:43`): refused before dispatch, so
    // it is no completed call and has no timing.
    let refused_before_dispatch = call.name == "call_tool" && is_invalid_args_marker(&call.arguments);
    let (call_id, is_agent) = (call.id.clone(), env.tools.canonical(&call.name) == "agent");
    let mut executed = execute_call_inner(call, Arc::clone(&env), cwd, edit_occurrence, dispatch_started_at, execution).await;
    if refused_before_dispatch {
        return executed;
    }
    // Every agent call's result names the jobs it started (none: `[]`), so a task session's report follows exactly its own
    // agents' results (`completedToolResult`, `tool-batch/finalize.mjs`).
    if is_agent {
        executed.message.agent_task_ids = Some(crate::agent_tool::flow::seams::take_call_starts(&call_id));
    }
    stamp_timing(executed, dispatch_started_at, env.clock.as_ref())
}
async fn execute_call_inner(
    call: ToolCall,
    env: Arc<CallEnv>,
    cwd: AbsPath,
    edit_occurrence: Option<EditOccurrence>,
    dispatch_started_at: i64,
    execution: Option<crate::execution::Execution>,
) -> Executed {
    // `executeBatchCall`'s invalid-args guard (`session/tool-batch/execute-call.mjs`): a call whose arguments the provider
    // could not parse is answered with the retry notice and never dispatched, whatever its name (a `call_tool` included).
    if is_invalid_args_marker(&call.arguments) {
        let detail = call.arguments.get("__parseError").and_then(JsonValue::as_str).filter(|d| !d.is_empty()).unwrap_or("arguments were not valid JSON");
        let name = if call.name.is_empty() { "tool" } else { call.name.as_str() };
        return Executed::error(
            &call.id,
            format!(
                "The arguments provided to `{name}` are invalid JSON and could not be parsed: {detail}. Re-issue this tool call with valid JSON arguments."
            ),
        );
    }
    let started = env.clock.now_ms();
    let mut executed = execute_gated(&call, &env, &cwd, edit_occurrence, dispatch_started_at, execution).await;
    if executed.cache_hit.is_none() {
        executed.tool_ms = (env.clock.now_ms() - started).max(0);
    }
    // PostToolUseFailure: a tool that resolved to a failure fires the hook;
    // it never breaks the loop.
    if executed.failed
        && let Some(hooks) = &env.hooks
    {
        hooked(
            &env.cancel,
            hooks.after_failure(&call.id, &GateCall::new(call.name.clone(), call.arguments.clone()).at(cwd.as_path()), &executed.message.text()),
        )
        .await;
    }
    executed
}
fn unapproved_detail(resolution: &ApprovalResolution, reason: &str) -> String {
    let given = match resolution {
        ApprovalResolution::Decided { decision, .. } => decision.reason.clone(),
        ApprovalResolution::TimedOut { .. } => Some("approval timed out".to_owned()),
        _ => None,
    };
    given.map(|r| mixdog_js::js_trim(&r).to_owned()).filter(|r| !r.is_empty()).unwrap_or_else(|| {
        let reason = mixdog_js::js_trim(reason);
        if reason.is_empty() { "not approved".to_owned() } else { reason.to_owned() }
    })
}

/// The gate, the approval wait and the final surface judgement of one call: the call to
/// dispatch, or the model-visible refusal.
pub(crate) async fn authorize(
    call: (&str, &str),
    arguments: &JsonValue,
    cwd: &std::path::Path,
    gate: &dyn ToolGate,
    approvals: &dyn ApprovalGate,
    observer: &dyn crate::env::RunObserver,
    guards: &dyn TurnGuards,
) -> Result<GateCall, String> {
    let (call_id, name) = call;
    let target = GateCall::new(name, arguments.clone()).at(cwd);
    let decision = gate.check_call(call_id, &target).await;
    finish_authorize(name, (target, decision), cwd, gate, approvals, observer, guards).await
}

pub(crate) async fn authorize_outside(
    call: (&str, &str),
    arguments: &JsonValue,
    cwd: &std::path::Path,
    gate: &dyn ToolGate,
    approvals: &dyn ApprovalGate,
    observer: &dyn crate::env::RunObserver,
    guards: &dyn TurnGuards,
) -> Option<Result<GateCall, String>> {
    let (call_id, name) = call;
    let target = GateCall::new(name, arguments.clone()).at(cwd);
    let decision = gate.check_outside_call(call_id, &target).await?;
    Some(finish_authorize(name, (target, decision), cwd, gate, approvals, observer, guards).await)
}

async fn finish_authorize(
    name: &str,
    (mut target, decision): (GateCall, GateDecision),
    cwd: &std::path::Path,
    gate: &dyn ToolGate,
    approvals: &dyn ApprovalGate,
    observer: &dyn crate::env::RunObserver,
    guards: &dyn TurnGuards,
) -> Result<GateCall, String> {
    match decision {
        GateDecision::Allow => {}
        GateDecision::Rewrite(rewritten) => target = rewritten,
        GateDecision::Deny(text) => return Err(text),
        GateDecision::Ask(ask) => {
            let GateAsk { reason, ask, call: rewritten } = *ask;
            if let Some(rewritten) = rewritten {
                target = rewritten;
            }
            observer.event(RunEvent::Stage(Stage::ApprovalWait { waiting: true }));
            let resolution = approvals.request(ask).await;
            observer.event(RunEvent::Stage(Stage::ApprovalWait { waiting: false }));
            match resolution {
                ApprovalResolution::Decided { decision, .. } if decision.approved => {
                    target = gate.apply_approval(&target, &decision);
                }
                other => {
                    guards.note_user_wait();
                    return Err(denial_for_unapproved(name, &unapproved_detail(&other, &reason)));
                }
            }
        }
    }
    target.cwd = Some(cwd.to_path_buf());
    crate::web_route::route_web_fetch(&mut target);
    match gate.pre_dispatch_deny(&target) {
        Some(text) => Err(text),
        None => Ok(target),
    }
}
/// What a tool that dispatches another tool (`call_tool`) runs the target through: the same
/// gate, hooks, observer and guards a direct call of that target would meet.
pub struct Pipeline {
    pub gate: Arc<dyn ToolGate>,
    pub hooks: Option<Arc<dyn crate::env::ToolHooks>>,
    pub observer: Arc<dyn crate::env::RunObserver>,
    pub guards: Arc<dyn TurnGuards>,
    /// The calling thread's MCP catalog, refreshed once a nested MCP call has passed its gate.
    pub mcp: Option<Arc<dyn crate::env::McpCatalog>>,
}
/// One call made from inside a running tool, through the ordinary pipeline: the gate and
/// approval wait, `web_fetch` routing, the surface judgement, argument coercion, the tool itself
/// with the caller's context (its cancel, deadline, approvals and lane tokens) and PostToolUse /
/// PostToolUseFailure. A refusal is the error whose model text is the refusal.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured provider/tool/run failure by value without boxing or changing this API")]
pub async fn run_nested(
    pipeline: &Pipeline,
    tools: &dyn mixdog_tools::policy::ToolResolver,
    scope: Option<&str>,
    ctx: &ToolContext,
    name: &str,
    arguments: JsonValue,
) -> ToolOutcome {
    let refused = |text: String| ToolError::new(ToolErrorCode::DeniedByPolicy { rule: "pipeline".to_owned() }, text);
    let target = authorize(
        (ctx.call_id.as_str(), name),
        &arguments,
        ctx.cwd.as_path(),
        pipeline.gate.as_ref(),
        ctx.approvals.as_ref(),
        pipeline.observer.as_ref(),
        pipeline.guards.as_ref(),
    )
    .await
    .map_err(refused)?;
    if target.name.starts_with("mcp__")
        && let Some(mcp) = &pipeline.mcp
    {
        mcp.refresh().await;
    }
    if let Some(text) = pipeline.gate.deferred_call_denial(&target) {
        return Err(refused(text));
    }
    let Some(tool) = tools.resolve(scope, &target.name) else {
        return Err(refused(crate::text::unknown_tool_message(&target.name, &[])));
    };
    let spec = if ctx.surface == mixdog_core_api::domain::tool::SurfaceKind::Agent { tool.agent_spec().unwrap_or_else(|| tool.spec()) } else { tool.spec() };
    let nested = ToolContext {
        call_id: ctx.call_id.clone(),
        thread_id: ctx.thread_id.clone(),
        turn_id: ctx.turn_id.clone(),
        tool: spec.name.clone(),
        cwd: ctx.cwd.clone(),
        surface: ctx.surface,
        cancel: ctx.cancel.child_token(),
        deadline: ctx.deadline,
        progress: Arc::clone(&ctx.progress),
        io: ctx.io,
        approvals: Arc::clone(&ctx.approvals),
        files: Arc::clone(&ctx.files),
        processes: Arc::clone(&ctx.processes),
        options: CallOptions { connector_account: target.connector_account.clone(), ..ctx.options.clone() },
        review: ctx.review.clone(),
    };
    let mut args = target.args.clone();
    crate::coerce::coerce_args_to_schema(&mut args, &spec.input_schema);
    let hook_call = GateCall {
        name: target.name.clone(),
        args: args.clone(),
        schema_name: target.schema_name.clone(),
        cwd: target.cwd.clone(),
        connector_account: target.connector_account.clone(),
    };
    let timeout = ctx.deadline.map(|d| d.saturating_duration_since(Instant::now()));
    let mut running = Box::pin(mixdog_rt::in_tool_call(mixdog_rt::tool_label(&spec.name), tool.call(&nested, args)));
    let waited = Scope::new().cancel(&ctx.cancel).deadline(nested.deadline).run_with_grace(&mut running, TOOL_GRACE, || nested.cancel.cancel()).await;
    let outcome = match waited {
        Scoped::Done(outcome) => outcome,
        ended => Err(ended_error(&spec.name, &ended, timeout, "Error: tool call cancelled".to_owned())),
    };
    match outcome {
        Ok(mut output) => {
            if let (Some(hooks), Content::Text(visible)) = (&pipeline.hooks, render_output(output.parts.clone()))
                && let Some(Some(updated)) = hooked(&ctx.cancel, hooks.after_tool(ctx.call_id.as_str(), &hook_call, &visible)).await
            {
                output.parts = vec![ToolPart::Text(updated)];
            }
            Ok(output)
        }
        Err(error) => {
            if let Some(hooks) = &pipeline.hooks {
                hooked(&ctx.cancel, hooks.after_failure(ctx.call_id.as_str(), &hook_call, &error.message_for_model)).await;
            }
            Err(error)
        }
    }
}
/// The deadline every run's read-only I/O calls get: `READ_ONLY_IO_TIMEOUT`, or what
/// `MIXDOG_IO_TOOL_TIMEOUT_MS` sets, read at each call:
/// `0` is no deadline, a positive number its whole milliseconds (at least 1), anything else the default. Other tools have none.
pub fn read_only_io_deadline() -> DeadlineFn {
    Arc::new(|spec: &ToolSpec| {
        if !READ_ONLY_IO_TOOL_NAMES.contains(&spec.name.as_str()) {
            return None;
        }
        let raw = std::env::var_os("MIXDOG_IO_TOOL_TIMEOUT_MS").map(|raw| raw.to_string_lossy().into_owned()).unwrap_or_default();
        io_timeout_from(&raw)
    })
}
/// A reused result as the call's answer: PostToolUse may rewrite it, a failed-looking body is an error, and a scoped hit carries
/// its source for the wire owner.
async fn cache_hit_result(env: &Arc<CallEnv>, call: &ToolCall, name: &str, args: &JsonValue, cwd: &std::path::Path, hit: crate::env::Reused) -> Executed {
    let cancelled = || Executed::error(&call.id, cancelled_text(&env.signal));
    if env.cancel.is_cancelled() {
        return cancelled();
    }
    let mut message = AgentMessage::tool_text(&call.id, hit.content, ToolKind::CacheHit);
    let mut rewritten = false;
    if let (Some(hooks), Content::Text(body)) = (&env.hooks, &message.message.content) {
        let hook_call = GateCall::new(name, args.clone()).at(cwd);
        if let Some(Some(updated)) = hooked(&env.cancel, hooks.after_tool(&call.id, &hook_call, body)).await
            && *body != updated
        {
            message.message.content = Content::Text(updated.into());
            rewritten = true;
        }
    }
    if env.cancel.is_cancelled() {
        return cancelled();
    }
    let failed = result_text_failed(&message.message.content, name, hit.explicit_success);
    if failed {
        message.tool_kind = Some(ToolKind::Error);
        message.message.is_error = true;
    }
    // The wire owner decides whether this exact source is present and
    // suitable for a receipt. Always keep the recoverable full body.
    if !failed
        && !rewritten
        && matches!(hit.kind, crate::env::ReuseKind::Scoped)
        && !hit.first_tool_use_id.is_empty()
        && let Content::Text(body) = &message.message.content
    {
        message.message.scoped_cache_source =
            Some(ScopedCacheSource { call_id: hit.first_tool_use_id.clone(), body_sha256: format!("{:x}", Sha256::digest(body.as_bytes())) });
    }
    Executed { message, failed, cache_hit: Some((hit.first_tool_use_id, hit.kind)), ..Executed::error(&call.id, String::new()) }
}

/// The tool's context: the call's folder, deadline, capability handles and options.
fn tool_context(
    env: &Arc<CallEnv>,
    call_id: &str,
    spec: &ToolSpec,
    cwd: AbsPath,
    timeout: Option<Duration>,
    target: &GateCall,
    edit_occurrence: Option<EditOccurrence>,
) -> ToolContext {
    ToolContext {
        call_id: ToolCallId::from(call_id),
        thread_id: env.tool_env.thread_id.clone(),
        turn_id: env.tool_env.turn_id.clone(),
        tool: spec.name.clone(),
        cwd,
        surface: env.tool_env.surface,
        // Tool tokens are children of the run's token.
        cancel: env.cancel.child_token(),
        deadline: timeout.map(|d| Instant::now() + d),
        progress: Arc::clone(&env.tool_env.progress),
        io: env.tool_env.io,
        approvals: Arc::clone(&env.tool_env.approvals),
        files: Arc::clone(&env.tool_env.files),
        processes: Arc::clone(&env.tool_env.processes),
        options: CallOptions {
            connector_account: target.connector_account.clone(),
            notify: env.tool_env.notify.clone(),
            edit_occurrence,
            // Only `shell` asks which tools replace what it would run.
            offered_tools: (spec.name == "shell").then(|| {
                Arc::new(mixdog_tools::exec::COVERING_TOOLS.iter().filter(|name| env.tools.resolve(name).is_some()).map(|name| (*name).to_owned()).collect())
            }),
            pdf_native_document: env.native_pdf,
            pdf_page_images: env.sees_images,
            pdf_page_ocr: !env.sees_images,
            called_as: (target.name != spec.name).then(|| target.name.clone()),
            outside_context: env.outside,
            answer_by: *env.answer_by.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            computer_coordinate_space: env.computer_coordinate_space,
            parent_task_id: None,
            defer_edit_syntax_check: spec.name == "edit",
            user_invoked: false,
            response: env.response,
        },
        review: env.tool_env.review.clone(),
    }
}

/// Whether a tool call needs an MCP catalog refresh before dispatch: MCP tools (`mcp__`) and
/// deferred-tool loaders/callers (`load_tool`, `call_tool`). Plain native tools rely on the
/// request-boundary refresh instead of re-scanning the catalog on every call.
pub(crate) fn needs_mcp_refresh(name: &str) -> bool {
    name.starts_with("mcp__") || matches!(name, "load_tool" | "call_tool")
}

async fn execute_gated(
    call: &ToolCall,
    env: &Arc<CallEnv>,
    cwd: &AbsPath,
    edit_occurrence: Option<EditOccurrence>,
    dispatch_started_at: i64,
    execution: Option<crate::execution::Execution>,
) -> Executed {
    // `cwd` is the folder `prepareToolCall` read before anything of the call awaited (the catalog refresh below included): the
    // approval, the tool and the hooks all use it, whatever a Project switch does meanwhile.
    let cwd = cwd.clone();
    let call = call.clone();
    let name = call.name.clone();
    // A call the turn's abort ends settles with the abort's text.
    let cancelled = || Executed::error(&call.id, cancelled_text(&env.signal));
    let mut refreshed_mcp = env.prepared;
    if !refreshed_mcp
        && needs_mcp_refresh(&name)
        && let Some(mcp) = &env.mcp
    {
        if hooked(&env.cancel, mcp.refresh()).await.is_none() {
            return cancelled();
        }
        refreshed_mcp = true;
    }
    let authorized = or_cancelled(
        &env.cancel,
        authorize(
            (&call.id, &name),
            &call.arguments,
            cwd.as_path(),
            env.gate.as_ref(),
            env.tool_env.approvals.as_ref(),
            env.observer.as_ref(),
            env.guards.as_ref(),
        ),
    )
    .await;
    let target = match authorized {
        None => return cancelled(),
        Some(Ok(target)) => target,
        Some(Err(text)) => return Executed::returned(&call.id, text),
    };
    if env.cancel.is_cancelled() {
        return cancelled();
    }
    if !refreshed_mcp
        && needs_mcp_refresh(&target.name)
        && let Some(mcp) = &env.mcp
        && hooked(&env.cancel, mcp.refresh()).await.is_none()
    {
        return cancelled();
    }
    if let Some(text) = env.gate.deferred_call_denial(&target) {
        return Executed::returned(&call.id, text);
    }
    let Some(tool) = env.tools.resolve(&target.name) else {
        let text = env.tools.unknown_message(&target.name);
        // The executor returns this text, so PostToolUse sees it like any other result (`applyAfterToolHook`).
        let updated = match &env.hooks {
            Some(hooks) => hooked(&env.cancel, hooks.after_tool(&call.id, &target, &text)).await.flatten(),
            None => None,
        };
        return Executed::returned(&call.id, updated.unwrap_or(text));
    };
    let spec = env.tools.spec_of(&tool);
    let timeout = env.tool_env.deadline_of.as_ref().and_then(|f| f(spec));
    let execution = execution.unwrap_or_else(|| crate::execution::Execution::start(&env.tool_env.progress, &call.id));
    let mut ctx = tool_context(env, &call.id, spec, cwd, timeout, &target, edit_occurrence);
    ctx.progress = execution.reports();
    let unchanged = name == target.name && call.arguments == target.args && target.schema_name.is_none() && target.connector_account.is_none();
    let mut args = target.args;
    crate::coerce::coerce_args_to_schema(&mut args, &spec.input_schema);
    let target_args_for_hook = args.clone();
    let (tool_cancel, deadline) = (ctx.cancel.clone(), ctx.deadline);
    let read_only_io = READ_ONLY_IO_TOOL_NAMES.contains(&spec.name.as_str());
    // A rewritten invocation must not fill the original call's key, and a call running behind an unfinished
    // reuse invalidator in the same batch must not be served from (or populate) the reuse cache.
    let mut reuse_write = if !env.bypass_reuse
        && let Some(reuse) = &env.reuse
        && unchanged
    {
        let invocation = ToolCall { arguments: args.clone(), ..call.clone() };
        if let Some(Some(hit)) = or_cancelled(&env.cancel, reuse.lookup(&invocation, ctx.cwd.as_path(), true)).await
            && (env.hooks.is_none() || !crate::offload::is_offloaded(&hit.content))
        {
            return cache_hit_result(env, &call, &name, &target_args_for_hook, ctx.cwd.as_path(), hit).await;
        }
        or_cancelled(&env.cancel, reuse.prepare(&invocation, ctx.cwd.as_path())).await.flatten()
    } else {
        None
    };
    let execution_name = spec.name.clone();
    let mutation = env.reuse.as_ref().filter(|_| crate::barriers::invalidates_reuse(&execution_name, &args));
    let execution_cwd = ctx.cwd.clone();
    if env.cancel.is_cancelled() {
        return cancelled();
    }
    let mutation_guard = mutation.and_then(|reuse| reuse.mutation_guard());
    let execution_started_at = env.clock.now_ms();
    // The call's lane jobs name the tool when one waits past the lanes' slow-wait threshold.
    let label = mixdog_rt::tool_label(&execution_name);
    let turn = env.cancel.clone();
    let mut handle = mixdog_rt::spawn("agent.tool", TaskClass::Work, async move {
        // Over as the tool returns, before anything waits to learn of it, or as this task is dropped.
        let _execution = execution;
        crate::compact::blob_reads::within_turn(turn, mixdog_rt::in_tool_call(label, tool.call(&ctx, args))).await
    });
    let _abort = AbortOnDrop(handle.abort_handle());
    let (waited, past_deadline) = wait_for_tool(&mut handle, read_only_io, &env.cancel, deadline, &tool_cancel).await;
    let execution_completed_at = env.clock.now_ms();
    let timing = |postprocess_started_at: i64| ToolTiming {
        dispatch_started_at,
        execution_started_at,
        execution_completed_at,
        postprocess_started_at,
        result_completed_at: env.clock.now_ms(),
    };
    let outcome: ToolOutcome = match waited {
        Scoped::Done(Ok(outcome)) if past_deadline => graced(outcome, &name, timeout),
        Scoped::Done(Ok(outcome)) => outcome,
        Scoped::Done(Err(_)) if past_deadline => Err(read_only_io_timeout(&name, timeout)),
        Scoped::Done(Err(_)) => Err(ToolError::new(ToolErrorCode::Internal { incident_id: "tool-task".to_owned() }, "Error: tool task failed")),
        ended => Err(ended_error(&name, &ended, timeout, cancelled_text(&env.signal))),
    };
    // Invalidate where the write ran, even if the batch is no longer collecting it.
    if let Some(reuse) = mutation {
        let failed = match &outcome {
            Err(_) => true,
            Ok(out) => {
                !out.explicit_success
                    && matches!(render_output(out.parts.clone()), Content::Text(text)
                    if crate::result_kind::classify_result_kind(&text, &execution_name) == crate::result_kind::ResultKind::Error)
            }
        };
        reuse.after_call(&execution_name, &target_args_for_hook, execution_cwd.as_path(), failed).await;
    }
    drop(mutation_guard);
    match outcome {
        Ok(mut output) => {
            let parts = std::mem::take(&mut output.parts);
            let follow_up_messages = std::mem::take(&mut output.follow_up_messages);
            let postprocess_started_at = env.clock.now_ms();
            let mut content = render_output(parts);
            let mut hook_rewrote = false;
            // PostToolUse may override the model-visible text, never the
            // follow-up message channel.
            if let (Some(hooks), Content::Text(visible)) = (&env.hooks, &content)
                && let Some(Some(updated)) = hooked(
                    &env.cancel,
                    hooks.after_tool(
                        &call.id,
                        &GateCall {
                            name: target.name.clone(),
                            args: target_args_for_hook,
                            schema_name: target.schema_name.clone(),
                            cwd: target.cwd.clone(),
                            connector_account: target.connector_account.clone(),
                        },
                        visible,
                    ),
                )
                .await
            {
                content = Content::Text(updated.into());
                hook_rewrote = true;
                // A hook response depends on the current invocation, not
                // just on the arguments and filesystem dependency proof.
                reuse_write = None;
            }
            // A tool that answers `Error: …` instead of failing (an MCP tool, `agent`, `Skill`) failed as a hook's refusal does.
            let failed = result_text_failed(&content, &name, output.explicit_success);
            let kind = if failed { ToolKind::Error } else { ToolKind::Normal };
            let mut message = AgentMessage::tool_result(&call.id, content, kind);
            message.tool_timing = Some(timing(postprocess_started_at));
            message.ui_diff = output.meta.as_ref().and_then(|m| m.get("uiDiff")).and_then(|d| d.as_str()).map(str::to_owned);
            // A meta that names a `code` is the result's `toolMeta`; the other metas (`uiDiff`, telemetry) are not.
            message.tool_meta = output.meta.as_ref().filter(|m| m.get("code").and_then(|c| c.as_str()).is_some_and(|c| !c.is_empty())).cloned();
            Executed {
                message,
                failed,
                arg_failure: false,
                conflict: false,
                // `isValidNewMessage` (`tool-envelope.mjs`): an empty follow-up is no message.
                follow_ups: follow_up_messages
                    .into_iter()
                    .filter(|m| !mixdog_js::js_trim(&m.text).is_empty())
                    .map(|m| AgentMessage::sourced(Source::Skill, m.text))
                    .collect(),
                cache_hit: None,
                reuse_write,
                output: Some(output),
                // The tool's own error text is a result it returned, not a throw (`early_result`).
                returned: failed && !hook_rewrote,
                tool_ms: 0,
                execution_intervals: Vec::new(),
            }
        }
        Err(error) => {
            // A tool that fails gives the model `Error: <message>` (`execute-call.mjs:69`), once.
            let mut executed = Executed::error(&call.id, crate::agent_tool::dispatch::error_line(&error.message_for_model));
            // Fetch transports already include the failure in their ordered partial output. Keep
            // its image/text parts without changing the result's error classification.
            if matches!(execution_name.as_str(), "local_fetch" | "image_fetch")
                && let Some(output) = error.partial
            {
                executed.message.message.content = render_output(output.parts);
            }
            executed.message.tool_timing = Some(timing(execution_completed_at));
            executed.arg_failure = matches!(error.code, ToolErrorCode::InvalidArgs { .. });
            executed.conflict = matches!(error.code, ToolErrorCode::Conflict { matches } if matches >= 2);
            executed
        }
    }
}
/// A read-only I/O tool's wait ends the moment the run is aborted, and a deadline fires the tool's signal and leaves it
/// `TOOL_GRACE` to hand back what it collected, which an abort then no longer ends. Every other tool is reached by the abort
/// through its own token and the wait lasts until it settles. The flag says the deadline passed.
async fn wait_for_tool(
    handle: &mut tokio::task::JoinHandle<ToolOutcome>,
    read_only_io: bool,
    cancel: &CancellationToken,
    deadline: Option<Instant>,
    tool_cancel: &CancellationToken,
) -> (Scoped<Result<ToolOutcome, tokio::task::JoinError>>, bool) {
    if !read_only_io {
        return (Scope::new().deadline(deadline).run_with_grace(handle, TOOL_GRACE, || tool_cancel.cancel()).await, false);
    }
    match Scope::new().cancel(cancel).deadline(deadline).run(&mut *handle).await {
        Scoped::DeadlineExceeded => {
            tool_cancel.cancel();
            let waited = match Scope::new().within(TOOL_GRACE).run(handle).await {
                Scoped::Done(waited) => Scoped::Done(waited),
                _ => Scoped::DeadlineExceeded,
            };
            (waited, true)
        }
        ended => (ended, false),
    }
}

impl Run {
    pub(crate) async fn run_tool_phase(&mut self, response: ModelResponse) -> Result<(), AgentError> {
        let calls = response.tool_calls.clone();
        self.no_tool.note_tool_call_turn();
        // A capped turn: calls past its cap are answered unrun, and a batch
        // after it was told to reply ends it.
        let allowed = limits::calls_allowed(self.turn_limits(), self.turn_limit_noticed, self.tool_calls_total, self.env.clock.now_ms());
        let overrun = self.turn_limit_noticed;
        self.tool_calls_total += calls.len() as u64;
        // Mid-turn assistant text (a preamble before a tool call) is surfaced
        // for providers that return it only in the final response.
        if !mixdog_js::js_trim(&response.content).is_empty() {
            self.emit(RunEvent::AssistantText { text: response.content.clone(), committed: false });
        }
        // The audit records what runs: a bridged `call_tool` as its target (the wire calls stay the transcript's).
        let (execution, _, _) = self.execution_view(&calls);
        if let Some(first) = execution.first() {
            self.reach_call(first, &crate::batch::edit_groups(&execution));
        }
        self.settle_gate.send_replace(true);
        let batch = tool_batch(self.iterations, &execution);
        if let Some(log) = &self.env.failures {
            log.batch(&batch);
        }
        self.emit(RunEvent::ToolBatch(batch));
        self.emit(RunEvent::ExecutionCalls(execution));
        self.emit(RunEvent::ToolCalls { iteration: self.iterations, calls: calls.clone() });
        let mut assistant = tool_call_message(&response);
        assistant.message.tool_calls = crate::stored_args::compact_calls(&calls);
        assistant.turn_reminder = self.last_reminder.clone();
        let ticket = self.push(assistant).await?;
        or_cancelled(&self.cancel, self.env.sink.accepted(ticket)).await.ok_or(AgentError::Aborted)?;
        self.emit(RunEvent::ToolPhase(crate::env::ToolPhase::Started));
        let tools_started_ms = self.env.clock.now_ms();
        let results_from = self.messages.len();
        self.process_tool_batch(&calls, allowed).await?;
        // A turn recovered from a stream cut that dropped an in-flight tool
        // call carries a notice for the model, delivered after its results.
        if let Some(notice) = response.recovery_notice {
            self.push(notice).await?;
        }
        self.settle_turn_limits(overrun).await?;
        let tools_ended_ms = self.env.clock.now_ms();
        let elapsed_ms = u64::try_from(tools_ended_ms - tools_started_ms).unwrap_or(0);
        self.last_tool_batch_ended_ms = Some(tools_ended_ms);
        self.tool_batch_just_completed = true;
        self.note_tool_batch_completed(&calls, &response.content, results_from).await?;
        self.mark_step_effort(&calls, results_from);
        // The batch completes after its results are shown: a result reaches the thread through the sink's own queue and this
        // event through the observer's, so only a result already on disk (and with it accepted, in order) is ahead of the
        // event. The next request waits for the same ticket before it is sent.
        if let Some(ticket) = self.unsaved.take() {
            self.until_durable(ticket).await?;
        }
        self.trace("rows-committed", format_args!("rows={} calls={} batch_ms={elapsed_ms}", self.messages.len().saturating_sub(results_from), calls.len()));
        self.emit(RunEvent::ToolPhase(crate::env::ToolPhase::Completed { iteration: self.iterations, calls: calls.len(), elapsed_ms }));
        Ok(())
    }
}
