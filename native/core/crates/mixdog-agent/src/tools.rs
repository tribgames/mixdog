//! The tool half of a round: guards that answer a call without running it,
//! the policy and approval wait, concurrent execution, and the ordered commit
//! of results.
//!
//! Calls start together unless one of the ordering barriers holds a call back
//! ([`crate::barriers`]); results are committed in the assistant's call order, so the
//! transcript never depends on which call finished first.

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
use mixdog_core_api::domain::tool::BackgroundAsk;
use mixdog_core_api::domain::tool::CallBackground;
use mixdog_core_api::domain::tool::CallOptions;
use mixdog_core_api::domain::tool::EditOccurrence;
use mixdog_core_api::domain::tool::ImageData;
use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::SurfaceKind;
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
use mixdog_tools::orch::agent::TaskResult;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::agent_tool::board::JobOwner;
use crate::agent_tool::board::NewJob;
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
use crate::interrupt::AbortReason;
use crate::limits;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::message::ToolTiming;
use crate::response::ModelResponse;
use crate::response::tool_call_message;
use crate::run::AgentError;
use crate::run::Run;

mod repeat;
mod set;

pub(crate) use repeat::Earlier;
pub use repeat::REPEAT_FAIL_LIMIT;
pub use repeat::RepeatGuards;
pub(crate) use repeat::arg_shape;
pub(crate) use repeat::failure_signature;
pub(crate) use repeat::record_intra_turn_duplicate;
pub(crate) use set::Projection;
pub use set::ToolSet;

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
    /// Where a call that leaves the foreground goes on ([`detaches_on_input`]); `None` keeps every call in the foreground.
    pub background: Option<ToolBackground>,
}

/// What a call moved to the background needs: the wake that tells of new user input (`None`: none moves a call) and the
/// table of background tool calls that runs it on, delivers its result to the session and cancels it.
#[derive(Clone)]
pub struct ToolBackground {
    pub wake: Option<Arc<mixdog_tools::exec::WakeHub>>,
    pub calls: crate::agent_tool::board::JobBoard,
}

/// The calls new user input moves to the background beside generations ([`generates_media`]): long reads, whose result can
/// arrive later as a task notification.
fn detaches_on_input(name: &str) -> bool {
    matches!(name, "explore" | "web_search" | "web_fetch")
}

/// A media generation. It may cost credits, so it also goes on past its own wait and past a turn a new message takes over.
pub fn generates_media(name: &str, args: &JsonValue) -> bool {
    let (name, args) = crate::limits::unwrap_tool_call(name, args);
    name == "media" && args.get("action").and_then(JsonValue::as_str).is_some_and(|action| mixdog_js::js_trim(action).eq_ignore_ascii_case("generate"))
}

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

/// Every call that went through `executeBatchCall` is a completed call and its result carries a `toolTiming`
/// (`completedToolResult`, `tool-batch/finalize.mjs:295`), a refusal, an invalid-argument notice or a skip included; only a call the
/// batch answers beforehand (a duplicate, a guard, a limit) has none. A call that ran has its own marks already.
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
pub(crate) struct AbortOnDrop(Option<tokio::task::AbortHandle>);

impl AbortOnDrop {
    pub(crate) fn new(handle: tokio::task::AbortHandle) -> Self {
        Self(Some(handle))
    }

    /// The task outlives its waiter: it was handed on to run in the background.
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if let Some(handle) = &self.0 {
            handle.abort();
        }
    }
}

/// The execution of a call, over as its tool task ends or when the call is handed on to the background, whichever comes first.
type SharedExecution = Arc<std::sync::Mutex<Option<crate::execution::Execution>>>;

fn end_execution(execution: &SharedExecution) {
    drop(execution.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take());
}

struct EndsExecution(SharedExecution);

impl Drop for EndsExecution {
    fn drop(&mut self) {
        end_execution(&self.0);
    }
}

/// The array inputs of the tools that take several targets in one call (`ARRAY_INPUTS`, `tool-batch-trace.mjs:6`), each dimension
/// counted on its own.
fn array_inputs(tool: &str) -> Option<&'static [&'static str]> {
    match tool {
        "read" => Some(&["file_path", "path"]),
        "grep" => Some(&["pattern", "path"]),
        "glob" => Some(&["pattern"]),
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

    use mixdog_core_api::domain::tool::Tool;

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
            ignore_user_input_wake: false,
            mirrored_plan: false,
            background: None,
            artifacts: None,
            live_cwd: None,
            sink: Arc::new(crate::one_shot::DiscardSink),
            disk_stop: Default::default(),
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
                background: None,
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
    /// Passive tool waits ignore queued `UserInput` wakes ([`CallOptions::ignore_user_input_wake`]).
    pub(crate) ignore_user_input_wake: bool,
    /// The call mirrors an outside agent's plan ([`CallOptions::mirrored_plan`]).
    pub(crate) mirrored_plan: bool,
    /// The one call's way to the background, when its caller holds it too ([`crate::handed`]).
    pub(crate) background: Option<CallBackground>,
    /// Where the run offloads a large result; a call moved to the background offloads its result here too.
    pub(crate) artifacts: Option<Arc<dyn crate::offload::ArtifactStore>>,
    /// Tells whether a full disk keeps the session's rows from being stored: no tool starts then.
    pub(crate) sink: Arc<dyn crate::env::TranscriptSink>,
    /// A full disk kept a call of this step from running.
    pub(crate) disk_stop: Arc<std::sync::atomic::AtomicBool>,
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
    let hook_call = GateCall { args: args.clone(), ..target };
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
            mirrored_plan: env.mirrored_plan,
            response: env.response,
            ignore_user_input_wake: env.ignore_user_input_wake,
            background: None,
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
    // Asked again where the tool starts: an approval may take long.
    if let Some(refused) = kept_by_full_disk(env, &call.id).await {
        return refused;
    }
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
    let generates = generates_media(&spec.name, &target.args);
    let heeds_input = !env.ignore_user_input_wake && env.tool_env.background.as_ref().is_some_and(|background| background.wake.is_some());
    let background = env.tool_env.background.clone().filter(|_| generates || (heeds_input && detaches_on_input(&spec.name)));
    // A call that may go on in the background holds a token of its own: the turn's stop reaches it only while it is in the
    // foreground, and once it is handed on only its task's cancel, its session's close or the turn's undo ends it.
    let going_on = env.background.clone().unwrap_or_default();
    if background.is_some() {
        ctx.cancel = going_on.stop().clone();
        ctx.options.background = Some(going_on.clone());
    }
    let parent_task_id = ctx.options.parent_task_id.clone();
    let unchanged = name == target.name && call.arguments == target.args && target.schema_name.is_none() && target.connector_account.is_none();
    let mut args = target.args;
    crate::coerce::coerce_args_to_schema(&mut args, &spec.input_schema);
    let target_args_for_hook = args.clone();
    let (tool_cancel, deadline) = (ctx.cancel.clone(), ctx.deadline);
    let read_only_io = READ_ONLY_IO_TOOL_NAMES.contains(&spec.name.as_str());
    // A rewritten invocation must not fill the original call's key, and a call running behind an unfinished
    // reuse invalidator in the same batch must not be served from (or populate) the reuse cache.
    let reuse_write = if !env.bypass_reuse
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
    if let Some(refused) = kept_by_full_disk(env, &call.id).await {
        return refused;
    }
    let mutation_guard = mutation.and_then(|reuse| reuse.mutation_guard());
    let execution_started_at = env.clock.now_ms();
    // The call's lane jobs name the tool when one waits past the lanes' slow-wait threshold.
    let label = mixdog_rt::tool_label(&execution_name);
    let turn = if background.is_some() { tool_cancel.clone() } else { env.cancel.clone() };
    let execution: SharedExecution = Arc::new(std::sync::Mutex::new(Some(execution)));
    let ends = EndsExecution(Arc::clone(&execution));
    let mut handle = mixdog_rt::spawn("agent.tool", TaskClass::Work, async move {
        // Over as the tool returns, before anything waits to learn of it, or as this task is dropped.
        let _execution = ends;
        crate::compact::blob_reads::within_turn(turn, mixdog_rt::in_tool_call(label, tool.call(&ctx, args))).await
    });
    let mut abort = AbortOnDrop::new(handle.abort_handle());
    // What the call's tool left running ends with the call when it ends in the foreground, dropped or settled; handed on, it
    // ends with its task.
    let mut held = background.as_ref().map(|_| EndsWithCall { call: Some(tool_cancel.clone()), only_with: generates.then(|| env.cancel.clone()) });
    let (waited, past_deadline) = match &background {
        None => wait_for_tool(&mut handle, read_only_io, &env.cancel, deadline, &tool_cancel).await,
        // The call's caller handed it on before its tool started: only its task's stop ends it.
        Some(_) if !going_on.at_tool() => wait_for_tool(&mut handle, read_only_io, &tool_cancel, deadline, &tool_cancel).await,
        Some(background) => {
            let input = background.wake.as_ref().filter(|_| heeds_input).map(|wake| wake.watch_user_input(&env.tool_env.thread_id));
            let new_input = async {
                match &input {
                    Some(input) => {
                        input.released().await;
                    }
                    None => std::future::pending().await,
                }
            };
            // Why the call goes on in the background: its own ask, or new user input (`None`). Else how it ended, if it did.
            let going = tokio::select! {
                biased;
                waited = wait_for_tool(&mut handle, read_only_io, &env.cancel, deadline, &tool_cancel) => Err(Some(waited)),
                () = env.cancel.cancelled() => if generates && env.signal.close_reason() == AbortReason::TakenOver { Ok(None) } else { Err(None) },
                ask = going_on.asked() => Ok(Some(ask)),
                () = new_input => Ok(None),
            };
            drop(input);
            let label = background_label(&execution_name, &target_args_for_hook);
            let admitted = match going {
                Err(waited) => Err(waited),
                Ok(ask) => {
                    let launch = Launch { call_id: &call.id, tool: &execution_name, label: label.as_deref(), parent_task_id: parent_task_id.as_deref() };
                    admitted(env, background, launch).await.map(|admission| (admission, ask)).map_err(|()| None)
                }
            };
            match admitted {
                Ok((admission, ask)) => {
                    abort.disarm();
                    if let Some(held) = &mut held {
                        held.call = None;
                    }
                    end_execution(&execution);
                    // The placeholder answer is no result of the call: nothing of it is kept for reuse.
                    drop(reuse_write);
                    drop(mutation_guard);
                    let running = Running { handle, cancel: tool_cancel, label, going_on, ask };
                    return detached(
                        env,
                        &call.id,
                        &execution_name,
                        execution_cwd.as_path(),
                        background,
                        running,
                        admission,
                        (dispatch_started_at, execution_started_at),
                    );
                }
                Err(Some(waited)) => waited,
                // Stopped by the turn, or refused the background (its turn is being undone): the call ends in the foreground.
                Err(None) => {
                    tool_cancel.cancel();
                    wait_for_tool(&mut handle, read_only_io, &env.cancel, deadline, &tool_cancel).await
                }
            }
        }
    };
    drop(held);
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
            Ok(out) => result_text_failed(&render_output(out.parts.clone()), &execution_name, out.explicit_success),
        };
        reuse.after_call(&execution_name, &target_args_for_hook, execution_cwd.as_path(), failed).await;
    }
    drop(mutation_guard);
    match outcome {
        Ok(output) => {
            let hook_call = GateCall { args: target_args_for_hook, ..target };
            completed(env, &call.id, &name, hook_call, output, timing, reuse_write).await
        }
        Err(error) => {
            // A tool that fails gives the model `Error: <message>` (`execute-call.mjs:69`), once.
            let mut executed = Executed::error(&call.id, crate::agent_tool::dispatch::error_line(&error.message_for_model));
            executed.message.tool_meta = error.partial.as_deref().and_then(tool_meta_of);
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

/// Ends what the call's tool left running when the call ends or is dropped.
struct EndsWithCall {
    /// `None` once the call is handed on.
    call: Option<CancellationToken>,
    /// A generation may cost credits: a call dropped by anything but its turn's stop (this token), such as its agent's end or
    /// the process's, leaves its job to finish into the gallery.
    only_with: Option<CancellationToken>,
}

impl Drop for EndsWithCall {
    fn drop(&mut self) {
        if self.only_with.as_ref().is_none_or(CancellationToken::is_cancelled)
            && let Some(call) = &self.call
        {
            call.cancel();
        }
    }
}

/// A call's tool task as it is handed on to the background.
struct Running {
    handle: tokio::task::JoinHandle<ToolOutcome>,
    /// The call's own token, which the task's cancel fires.
    cancel: CancellationToken,
    label: Option<String>,
    going_on: CallBackground,
    /// The tool's own ask for the hand-off; `None` when new user input made it.
    ask: Option<BackgroundAsk>,
}

/// What a background call names its work by: what it generates, the address it fetches or the question it asks.
fn background_label(tool: &str, args: &JsonValue) -> Option<String> {
    if tool == "media" {
        return generation_label(tool, args);
    }
    let label = match args.get("url").or_else(|| args.get("query"))? {
        JsonValue::String(text) => text.clone(),
        JsonValue::Array(items) => items.iter().filter_map(JsonValue::as_str).collect::<Vec<_>>().join(", "),
        _ => return None,
    };
    (!label.is_empty()).then_some(label)
}

/// A generation's kind and the start of its prompt, else the name of the edit it makes: `image: a red fox in the snow`.
pub fn generation_label(name: &str, args: &JsonValue) -> Option<String> {
    const PROMPT_CHARS: usize = 80;
    let (_, args) = crate::limits::unwrap_tool_call(name, args);
    let text = |value: Option<&JsonValue>| value.and_then(JsonValue::as_str).unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
    let prompt = text(args.get("prompt"));
    let about = if prompt.is_empty() { text(args.pointer("/edit/id")) } else { prompt };
    let shown = mixdog_js::slice_utf16(&about, PROMPT_CHARS);
    let about = if shown.len() < about.len() { format!("{shown}…") } else { shown };
    let label = [text(args.get("kind")), about].into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(": ");
    (!label.is_empty()).then_some(label)
}

/// What a call handed on to the background launches, as the turn's undo finds it.
struct Launch<'a> {
    call_id: &'a str,
    tool: &'a str,
    label: Option<&'a str>,
    parent_task_id: Option<&'a str>,
}

/// The task a call handed on to the background runs as, with its launch recorded where the turn's other background work is.
struct Admission {
    task_id: String,
    lease: Option<mixdog_core_api::work_provenance::WorkLease>,
}

/// Records the launch of the call's task under the turn that made it, so that undoing the turn stops the task and drops its
/// report. `Err` when the record is refused (the turn is being undone) or cannot be kept.
async fn admitted(env: &CallEnv, background: &ToolBackground, launch: Launch<'_>) -> Result<Admission, ()> {
    let task_id = background.calls.new_task_id();
    let Some(provenance) = background.calls.provenance() else {
        return Ok(Admission { task_id, lease: None });
    };
    let (thread, turn) = (env.tool_env.thread_id.as_str(), env.tool_env.turn_id.as_str());
    let parent_task_id = launch.parent_task_id.map(str::to_owned).or_else(|| provenance.parent_task_for_turn(thread, turn));
    provenance.check_admission(thread, Some(turn), parent_task_id.as_deref()).map_err(drop)?;
    let record = mixdog_core_api::work_provenance::LaunchProvenance {
        task_id: task_id.clone(),
        kind: mixdog_core_api::work_provenance::WorkKind::AgentTask,
        origin_thread: thread.to_owned(),
        turn_id: Some(turn.to_owned()),
        tool_call_id: Some(launch.call_id.to_owned()),
        parent_task_id,
        operation: Some(launch.tool.to_owned()),
        label: launch.label.map(str::to_owned),
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        host_pid: std::process::id(),
        runtime_id: provenance.runtime_id().to_owned(),
        state: mixdog_core_api::work_provenance::WorkState::Running,
        admitted_at_ms: u64::try_from(env.clock.now_ms()).unwrap_or(0),
        settled_at_ms: None,
        completion_qid: None,
    };
    let lease = provenance.admit(record).await.map_err(drop)?;
    Ok(Admission { task_id, lease: Some(lease) })
}

/// Hands a call whose tool still runs on to the session's table of background tool calls: the task ends with the call,
/// its result reaches the session as a task notification, and a cancel of the task, the session's close or the turn's undo
/// stops the call. The call answers now with the task's running row.
#[allow(clippy::too_many_arguments, reason = "One hand-off of the call's parts.")]
fn detached(
    env: &CallEnv,
    call_id: &str,
    tool: &str,
    cwd: &std::path::Path,
    background: &ToolBackground,
    running: Running,
    admission: Admission,
    (dispatch_started_at, execution_started_at): (i64, i64),
) -> Executed {
    let Running { handle, cancel, label, going_on, ask } = running;
    let Admission { task_id, lease } = admission;
    going_on.handed_on(&task_id);
    let stop = handle.abort_handle();
    let leftovers = cancel.clone();
    let job = NewJob {
        task_id: Some(task_id),
        operation: tool.to_owned(),
        label,
        owner: JobOwner { caller_session_id: Some(env.tool_env.thread_id.as_str().to_owned()), ..JobOwner::default() },
        cancel: Some(Arc::new(move || {
            cancel.cancel();
            stop.abort();
        })),
        cwd: Some(cwd.to_string_lossy().into_owned()),
        ..NewJob::default()
    };
    let (name, artifacts) = (tool.to_owned(), env.artifacts.clone());
    let (call, board) = (going_on.clone(), background.calls.clone());
    let task_id = background
        .calls
        .start(job, move |task_id| async move {
            let outcome = handle.await;
            // Never as this task is dropped unended: only the process's end does that, and a generation the media store holds
            // for its provider starts again with the next process unless it was cancelled.
            leftovers.cancel();
            let result = match outcome {
                Ok(outcome) => background_result(outcome, &name, artifacts.as_deref()).await,
                Err(_) => Err("The call was stopped before it ended.".to_owned()),
            };
            if call.is_told() {
                board.told(&task_id);
            }
            result
        })
        .expect("the id the table made for the task is new");
    if let Some(lease) = lease {
        background.calls.lease_run(&task_id, lease);
    }
    let now = env.clock.now_ms();
    let mut text = format!(
        "background task\ntask_id: {task_id}\nsurface: tool\ntool: {tool}\nstatus: running\n\n{}",
        mixdog_tools::exec::call_background_message(ask, u64::try_from(now - execution_started_at).unwrap_or(0))
    );
    let under_way = going_on.under_way();
    if !under_way.is_empty() {
        text.push_str("\n\n");
        text.push_str(&under_way);
    }
    let mut message = AgentMessage::tool_text(call_id, text, ToolKind::Normal);
    // The task-report chain reads this meta as it reads a shell job's: a reported turn's answer waits for this task's result.
    message.tool_meta = Some(serde_json::json!({ "code": "shell-report", "executionId": task_id }));
    message.tool_timing =
        Some(ToolTiming { dispatch_started_at, execution_started_at, execution_completed_at: now, postprocess_started_at: now, result_completed_at: now });
    Executed { message, failed: false, ..Executed::error(call_id, String::new()) }
}

/// A background call's result as its task keeps it: the text the call would have answered with, a large body offloaded as
/// the turn's results are, and a failure as the error the call would have answered with.
async fn background_result(outcome: ToolOutcome, tool: &str, artifacts: Option<&dyn crate::offload::ArtifactStore>) -> Result<Option<TaskResult>, String> {
    let mut output = outcome.map_err(|error| crate::agent_tool::dispatch::error_line(&error.message_for_model))?;
    let mut content = render_output(std::mem::take(&mut output.parts));
    let failed = result_text_failed(&content, tool, output.explicit_success);
    if let Some(store) = artifacts {
        content = crate::offload::offload_result(store, tool, &content, false).await;
    }
    let text = crate::message::content_text(&content);
    if failed { Err(text) } else { Ok(Some(TaskResult::Content(text))) }
}

/// A result that told how a background call ended (a media job's `status`, its `cancel`) is that task's completion: the table
/// does not announce it again and its notice wakes no wait.
fn settle_told_task(env: &CallEnv, meta: Option<&JsonValue>) {
    let Some(background) = &env.tool_env.background else { return };
    let Some(meta) = meta.filter(|meta| meta.get("code").and_then(JsonValue::as_str) == Some("task-completion")) else { return };
    let Some(task_id) = meta.get("executionId").and_then(JsonValue::as_str) else { return };
    background.calls.told(task_id);
    if let Some(wake) = &background.wake {
        wake.clear_notification(&env.tool_env.thread_id, task_id);
    }
}

/// A meta that names a `code` is the result's `toolMeta`; the other metas (`uiDiff`, telemetry) are not.
fn tool_meta_of(output: &ToolOutput) -> Option<JsonValue> {
    output.meta.as_ref().filter(|m| m.get("code").and_then(|c| c.as_str()).is_some_and(|c| !c.is_empty())).cloned()
}

/// A tool's returned output as the call's answer.
async fn completed(
    env: &CallEnv,
    call_id: &str,
    name: &str,
    hook_call: GateCall,
    mut output: ToolOutput,
    timing: impl Fn(i64) -> ToolTiming,
    mut reuse_write: Option<Box<dyn crate::env::ReuseWrite>>,
) -> Executed {
    let parts = std::mem::take(&mut output.parts);
    let follow_up_messages = std::mem::take(&mut output.follow_up_messages);
    let postprocess_started_at = env.clock.now_ms();
    let mut content = render_output(parts);
    let mut hook_rewrote = false;
    // PostToolUse may override the model-visible text, never the
    // follow-up message channel.
    if let (Some(hooks), Content::Text(visible)) = (&env.hooks, &content)
        && let Some(Some(updated)) = hooked(&env.cancel, hooks.after_tool(call_id, &hook_call, visible)).await
    {
        content = Content::Text(updated.into());
        hook_rewrote = true;
        // A hook response depends on the current invocation, not
        // just on the arguments and filesystem dependency proof.
        reuse_write = None;
    }
    // A tool that answers `Error: …` instead of failing (an MCP tool, `agent`, `Skill`) failed as a hook's refusal does.
    let failed = result_text_failed(&content, name, output.explicit_success);
    let kind = if failed { ToolKind::Error } else { ToolKind::Normal };
    let mut message = AgentMessage::tool_result(call_id, content, kind);
    crate::native_search::adopt(name, &mut message);
    message.tool_timing = Some(timing(postprocess_started_at));
    message.ui_diff = output.meta.as_ref().and_then(|m| m.get("uiDiff")).and_then(|d| d.as_str()).map(str::to_owned);
    message.tool_meta = tool_meta_of(&output);
    settle_told_task(env, message.tool_meta.as_ref());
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

/// The result of a call the full disk kept from running.
const DISK_FULL_REFUSAL: &str = "[disk-full] The disk is full and the conversation cannot be saved; this call was not run.";

/// The answer of a call the full disk keeps from running, asked where the call would start: a call that started keeps the
/// outcome it had. Once one call of a batch is refused none after it starts, since they were asked for in that order.
async fn kept_by_full_disk(env: &CallEnv, call_id: &str) -> Option<Executed> {
    let refused = || Some(Executed::error(call_id, DISK_FULL_REFUSAL.to_owned()));
    if env.disk_stop.load(std::sync::atomic::Ordering::Acquire) {
        return refused();
    }
    if !env.sink.disk_full() {
        return None;
    }
    match or_cancelled(&env.cancel, env.sink.still_full()).await {
        None => Some(Executed::error(call_id, cancelled_text(&env.signal))),
        Some(false) => None,
        Some(true) => {
            // An outside agent's calls come one by one with no batch to end.
            if !env.outside {
                env.disk_stop.store(true, std::sync::atomic::Ordering::Release);
            }
            refused()
        }
    }
}

impl Run {
    pub(crate) async fn run_tool_phase(&mut self, response: ModelResponse) -> Result<(), AgentError> {
        let calls = response.tool_calls.clone();
        self.no_tool.note_tool_call_turn();
        // A capped turn: calls past its cap are answered unrun, and a batch
        // after it was told to reply ends it.
        // A late sibling of the last allowed round was requested before the notice. Time and call limits still apply.
        let sibling = self.question_transport.as_mut().is_some_and(|t| t.note_tool_step(response.provider_metadata.as_ref()));
        let allowed = limits::calls_allowed(self.turn_limits(), self.turn_limit_noticed && !sibling, self.tool_calls_total, self.env.clock.now_ms());
        let overrun = self.turn_limit_noticed && allowed == 0;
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
        // event through the observer's, so only a result the thread has accepted is ahead of the event. The results are saved
        // while the next request is prepared; it waits for them before it is sent (`Run::unsaved`).
        if let Some(ticket) = self.unsaved {
            or_cancelled(&self.cancel, self.env.sink.accepted(ticket)).await.ok_or(AgentError::Aborted)?;
        }
        self.trace("rows-committed", format_args!("rows={} calls={} batch_ms={elapsed_ms}", self.messages.len().saturating_sub(results_from), calls.len()));
        self.emit(RunEvent::ToolPhase(crate::env::ToolPhase::Completed { iteration: self.iterations, calls: calls.len(), elapsed_ms }));
        Ok(())
    }
}
