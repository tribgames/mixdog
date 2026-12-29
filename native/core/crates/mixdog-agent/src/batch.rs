//! The tool batch of one assistant turn: the serial decision of what each call
//! is (a guard's answer, a cached body, or a run), concurrent execution, the
//! in-order recording that feeds the next decision, and the ordered commit.
//!
//! Decisions and recording are serial in call order, exactly as the model
//! issued the calls: a guard sees every earlier call's recorded outcome. A
//! decision waits for earlier outcomes only when they could change it, so
//! independent calls still run together. Read-only calls may start while the
//! provider is still streaming ([`Run::try_eager`]).

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use futures::StreamExt;
use futures::stream::FuturesUnordered;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_rt::TaskClass;

use mixdog_core_api::domain::tool::ToolOutput;

use crate::barriers::{invalidates_reuse, may_affect_read, uses_result_cache};
use crate::env::GateCall;
use crate::env::ReuseKind;
use crate::env::ReuseWrite;
use crate::env::RunEvent;
use crate::env::or_cancelled;
use crate::limits;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;
use crate::native_search::NativeDefinitions;
use crate::run::AgentError;
use crate::run::Run;
use crate::tools::CallEnv;
use crate::tools::CallFuture;
use crate::tools::Earlier;
use crate::tools::Executed;
use crate::tools::Projection;
use crate::tools::ToolSet;
use crate::tools::arg_shape;
use crate::tools::failure_signature;
use crate::tools::record_intra_turn_duplicate;
use mixdog_core_api::domain::common::AbsPath;

/// A call started while the response streams.
pub(crate) struct EagerStarted {
    id: String,
    read_only: bool,
    /// The earlier calls that had not finished when this read started and may change what it reads.
    behind: Vec<String>,
}

/// A successfully executed tool that represents real edit or progress.
/// A result a tool marked partial (`meta.complete == false`: a federated
/// section failed or a cap cut the scan) must never be reused; a tool that says
/// nothing is whole.
fn output_is_complete(output: &ToolOutput) -> bool {
    output.meta.as_ref().and_then(|meta| meta.get("complete")).and_then(|complete| complete.as_bool()).unwrap_or(true)
}

/// The `meta` object a tool left for the call's trace row under `key`.
fn output_meta(output: Option<&ToolOutput>, key: &str) -> Option<serde_json::Value> {
    output?.meta.as_ref()?.get(key).cloned()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct EditGroupState {
    pub(crate) total: u32,
    pub(crate) done: u32,
    pub(crate) skip: u32,
}

pub(crate) type EditGroup = Arc<Mutex<EditGroupState>>;
/// The result-reuse writes, the outputs and the reuse kinds of a batch's calls, each by call index.
type CacheRefs<'a> = (&'a mut [Option<Box<dyn ReuseWrite>>], &'a [Option<ToolOutput>], &'a [Option<ReuseKind>]);

/// A streamed edit's group retry and its place at the file lock. The retry reaches the lock once the
/// batch is at the call (every call before it collected) and the streamed run has settled as ambiguous, whichever comes later:
/// the same-file edit that settlement lets go reaches the lock first, unless the batch was already waiting
/// for the call, whose resumption is queued ahead of that edit's barrier.
pub(crate) struct Settle {
    /// The call's file (`None`: not an edit, or one that names no file).
    key: Option<String>,
    locks: crate::barriers::EditLocks,
    /// The batch is at the call and its group has occurrences left.
    retry_due: bool,
    /// The streamed run settled as an ambiguous edit.
    ambiguous: bool,
    /// The retry's place at the lock, once it reached it.
    turn: Option<crate::barriers::EditTurn>,
    /// Whether this run's result is the one to keep for the call ([`Standing`]).
    standing: Standing,
    /// The result this run told while its standing was undecided, held for the batch's decision.
    held: Option<AgentMessage>,
    /// The run ended and told what it had to.
    settled: bool,
    /// Ends this run alone ([`Run::cut_started`]).
    cancel: tokio_util::sync::CancellationToken,
}

/// Whether a streamed run's result is the one a host keeps for its call until the call's row commits (it recovers the
/// call by it): a read from before a change that may affect it must not be recovered as the read after it. The batch
/// decides it, where it decides whether it takes the run's result or runs the call again (`kept` in
/// [`Run::process_tool_batch`]), from the calls before it that run, or answers the call without it ([`Run::pass`]). A
/// call the stream handed over behind a call that may change what it reads is undecided until then: whether that call
/// runs at all is the batch's to say.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Standing {
    /// The call's result: told as its early result.
    Kept,
    /// Not known yet: told as settled, and held.
    Undecided,
    /// The batch runs the call again or answers it without a run: told as settled, and nothing more.
    Superseded,
    /// The turn failed without it: the host closes the call, and nothing this run tells is heard.
    Cut,
}

pub(crate) type SettleSlot = Arc<Mutex<Settle>>;

impl Settle {
    fn reach_lock(&mut self, st: &mut crate::barriers::LockState) {
        if self.retry_due
            && self.ambiguous
            && self.turn.is_none()
            && let Some(key) = &self.key
        {
            self.turn = Some(st.take(key));
        }
    }
}

/// Settles a streamed call when its task ends, by finishing or by being dropped (a cancel, a panic), before its barrier
/// lets the calls behind it go.
struct Settler {
    id: String,
    slot: SettleSlot,
    /// The run settled as an ambiguous edit.
    ambiguous: bool,
    finished: tokio::sync::watch::Sender<bool>,
}

impl Drop for Settler {
    fn drop(&mut self) {
        {
            let mut s = self.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.ambiguous = self.ambiguous;
            let locks = s.locks.clone();
            // The retry's place (when the batch already waits for the call) and the places of the edits the barrier is about
            // to let go are taken here, in one step, before `finished` wakes them (`EditLocks::settle`).
            locks.settle(&self.id, |st| s.reach_lock(st));
        }
        self.finished.send_replace(true);
    }
}

/// One assistant turn issuing N `edit` calls with the same file and
/// `old_string` (not replace-all) and N distinct `new_string`s is
/// unambiguous as a whole: the k-th call takes the k-th occurrence. Members
/// run in order; an ambiguity-rejected member re-runs once with the remaining
/// count.
pub(crate) fn edit_groups(calls: &[ToolCall]) -> HashMap<String, EditGroup> {
    let mut counts: HashMap<String, (u32, HashSet<String>)> = HashMap::new();
    for call in calls.iter().filter(|c| c.name == "edit") {
        let Some(a) = call.arguments.as_object() else {
            continue;
        };
        let (Some(file), Some(old)) = (a.get("file_path").and_then(|v| v.as_str()), a.get("old_string").and_then(|v| v.as_str())) else {
            continue;
        };
        let replace_all = match a.get("replace_all") {
            Some(v) => v.as_bool() == Some(true) || v.to_string().trim_matches('"').eq_ignore_ascii_case("true"),
            None => false,
        };
        if old.is_empty() || replace_all {
            continue;
        }
        let entry = counts.entry(format!("{file}\u{0}{old}")).or_default();
        entry.0 += 1;
        entry.1.insert(a.get("new_string").and_then(|v| v.as_str()).unwrap_or("").to_owned());
    }
    counts
        .into_iter()
        .filter(|(_, (total, news))| *total >= 2 && news.len() as u32 == *total)
        .map(|(key, (total, _))| (key, Arc::new(Mutex::new(EditGroupState { total, done: 0, skip: 0 }))))
        .collect()
}

fn introduced_occurrences(call: &ToolCall) -> u32 {
    let Some(a) = call.arguments.as_object() else {
        return 0;
    };
    let (Some(old), Some(new)) =
        (a.get("old_string").or_else(|| a.get("old_str")).and_then(|v| v.as_str()), a.get("new_string").or_else(|| a.get("new_str")).and_then(|v| v.as_str()))
    else {
        return 0;
    };
    if old.is_empty() { 0 } else { new.matches(old).count() as u32 }
}

/// What the repeat guards know a call by: its normalized failure signature and its argument shape. A command's description
/// only names it: the same command described otherwise is the same call.
fn guard_keys(call: &ToolCall, cwd: &std::path::Path) -> (String, String) {
    let mut args = std::borrow::Cow::Borrowed(&call.arguments);
    if mixdog_protocol::tool_units::is_shell_call(&call.name, &args)
        && args.get("description").is_some()
        && let Some(args) = args.to_mut().as_object_mut()
    {
        args.shift_remove("description");
    }
    (failure_signature(&call.name, &args, cwd), format!("{}:{}", call.name, arg_shape(&args)))
}

/// A model response's number, larger than every one given before in this process: a tool tells by it whether a result
/// reached the model before a call was made.
pub(crate) fn next_response() -> u64 {
    static RESPONSES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    RESPONSES.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

fn edit_key(call: &ToolCall) -> Option<String> {
    if call.name != "edit" {
        return None;
    }
    let a = call.arguments.as_object()?;
    Some(format!("{}\u{0}{}", a.get("file_path")?.as_str()?, a.get("old_string")?.as_str()?))
}

fn count_done(group: &EditGroup, introduced: u32) {
    let mut g = group.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    g.done += 1;
    g.skip = g.skip.saturating_add(introduced);
}

async fn run_one(call: ToolCall, env: Arc<CallEnv>, cwd: AbsPath, group: Option<EditGroup>, dispatch_started_at: Option<i64>) -> Executed {
    let initial = group.as_ref().and_then(|g| {
        let g = g.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let remaining = g.total.saturating_sub(g.done);
        (remaining >= 1 && g.skip > 0).then_some(mixdog_core_api::domain::tool::EditOccurrence { expected: remaining, skip: g.skip })
    });
    let executed = crate::tools::execute_call_at(call.clone(), Arc::clone(&env), cwd, initial, dispatch_started_at, None).await;
    if initial.is_some() {
        if !executed.failed
            && let Some(group) = group
        {
            count_done(&group, introduced_occurrences(&call));
        }
        return executed;
    }
    retry_in_group(call, env, group, executed).await
}

/// The group retry of an ambiguous edit, run after a call's result is in, whether it ran in the batch or
/// streamed ahead of it.
pub(crate) async fn retry_in_group(call: ToolCall, env: Arc<CallEnv>, group: Option<EditGroup>, mut executed: Executed) -> Executed {
    let Some(group) = group else {
        return executed;
    };
    let (remaining, skip) = {
        let g = group.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        (g.total.saturating_sub(g.done), g.skip)
    };
    let introduced = introduced_occurrences(&call);
    if remaining >= 1 && executed.conflict {
        let occurrence = (remaining >= 2 || skip > 0).then_some(mixdog_core_api::domain::tool::EditOccurrence { expected: remaining, skip });
        let rerun = crate::tools::execute_call_occupying(call, env, occurrence).await;
        let intervals: Vec<(i64, i64)> = executed.intervals().into_iter().chain(rerun.intervals()).collect();
        let span = executed.tool_ms + rerun.tool_ms;
        executed = rerun;
        executed.tool_ms = span;
        executed.execution_intervals = intervals;
    }
    if !executed.failed {
        count_done(&group, introduced);
    }
    executed
}

/// The `old_string` the failed edit `call` looked for: its own, or that of the item of `edits` its error `text` names.
fn missed_old<'a>(call: &'a ToolCall, text: &str) -> Option<&'a str> {
    let from = match text.strip_prefix("Error: edits[") {
        Some(named) => call.arguments.get("edits")?.get(named.split(']').next()?.parse::<usize>().ok()?)?,
        None => &call.arguments,
    };
    from.get("old_string").or_else(|| from.get("old_str"))?.as_str().filter(|old| !old.is_empty())
}

/// Explains a same-response `old_string not found` failure when an earlier succeeded edit to the
/// same file in this batch had the target text before it ran.
fn annotate_prior_edit_miss(call: &ToolCall, message: &mut AgentMessage, history: &[(usize, Arc<String>)]) -> bool {
    let Content::Text(text) = &message.message.content else {
        return false;
    };
    if !text.contains("old_string not found") {
        return false;
    }
    let Some(old) = missed_old(call, text) else {
        return false;
    };
    let norm_old = old.replace("\r\n", "\n").replace('\r', "\n");
    for (edit_num, before) in history.iter().rev() {
        let norm_before = before.replace("\r\n", "\n").replace('\r', "\n");
        let Some(at) = norm_before.find(&norm_old) else {
            continue;
        };
        let start_line = norm_before[..at].matches('\n').count() + 1;
        let span_breaks = norm_old.strip_suffix('\n').unwrap_or(&norm_old).matches('\n').count();
        let end_line = start_line + span_breaks;
        let range = if start_line == end_line { format!("line {start_line}") } else { format!("lines {start_line}\u{2013}{end_line}") };
        let lines: Vec<&str> = norm_before.split('\n').collect();
        let ex_start = (start_line - 1).saturating_sub(3);
        let ex_end = lines.len().min(ex_start.saturating_add(10));
        let mut rows: Vec<String> = Vec::new();
        let mut chars = 0usize;
        for raw in lines.get(ex_start..ex_end).unwrap_or_default() {
            let shown = if mixdog_js::utf16_len(raw) > 240 { format!("{}…", mixdog_js::slice_utf16(raw, 240)) } else { (*raw).to_owned() };
            chars += mixdog_js::utf16_len(&shown) + 1;
            if chars > 3000 {
                rows.push("…".to_owned());
                break;
            }
            rows.push(shown);
        }
        let excerpt = if rows.is_empty() {
            String::new()
        } else {
            format!("\ntext before edit #{edit_num} (lines {}-{}):\n{}", ex_start + 1, ex_start + rows.len(), rows.join("\n"))
        };
        let note = format!("matches the text before edit #{edit_num} of this response ({range})");
        let updated = match text.split_once('\n') {
            Some((head, tail)) => match head.strip_suffix(')') {
                Some(prefix) => format!("{prefix} — {note}){excerpt}\n{tail}"),
                None => format!("{head} ({note}){excerpt}\n{tail}"),
            },
            None => match text.strip_suffix(')') {
                Some(prefix) => format!("{prefix} — {note}){excerpt}"),
                None => format!("{text} ({note}){excerpt}"),
            },
        };
        message.message.content = Content::Text(updated.into());
        return true;
    }
    false
}

/// The edits of a batch so far, per file: the text each successful edit saw before it ran, numbered in edit order, and
/// the file's last syntax check with the text before its first edit and the call it is of.
#[derive(Default)]
struct EditTrail {
    seq: usize,
    before: HashMap<String, Vec<(usize, Arc<String>)>>,
    syntax: Vec<(String, Option<Arc<String>>, usize, mixdog_core_api::domain::tool::EditSyntaxCheck)>,
}

impl EditTrail {
    /// Takes the edit facts of the call `index`'s result; a failed edit that misses text an earlier edit of its file saw is
    /// annotated with it. Whether it was.
    fn record(&mut self, index: usize, call: &ToolCall, result: &mut Executed, cwd: &std::path::Path) -> bool {
        let is_edit_call = crate::barriers::is_edit(&call.name);
        let has_syntax = result.output.as_ref().is_some_and(|o| o.edit_syntax.is_some());
        if !is_edit_call && !has_syntax {
            return false;
        }
        let before = result.output.as_mut().and_then(|o| o.edit_before.take());
        let syntax = result.output.as_mut().and_then(|o| o.edit_syntax.take());
        let file_key =
            crate::barriers::edit_path_key(&call.arguments, cwd).or_else(|| syntax.as_ref().map(|s| s.path.as_path().to_string_lossy().into_owned()));
        if is_edit_call {
            self.seq += 1;
        }
        let Some(key) = file_key else { return false };
        if result.failed {
            return is_edit_call && self.before.get(&key).is_some_and(|history| annotate_prior_edit_miss(call, &mut result.message, history));
        }
        if is_edit_call && let Some(before_ref) = &before {
            self.before.entry(key.clone()).or_default().push((self.seq, Arc::clone(before_ref)));
        }
        match syntax {
            Some(check) => {
                if let Some((_, _, last_idx, last_check)) = self.syntax.iter_mut().find(|(k, ..)| k == &key) {
                    *last_idx = index;
                    *last_check = check;
                } else {
                    self.syntax.push((key, before, index, check));
                }
            }
            None => self.syntax.retain(|(k, ..)| k != &key),
        }
        false
    }
}

/// The trace kind of a tool: the skill tools, then `apply_patch` / `code_graph` (builtin), the `mcp__`
/// prefix, a tool the session runs that is not a builtin (an internal tool, as `browser` reached through
/// the registry), else builtin.
fn trace_tool_kind(tools: &ToolSet, name: &str) -> &'static str {
    if matches!(name, "Skill" | "skills_list" | "skill_view") {
        "skill"
    } else if matches!(name, "apply_patch" | "code_graph") {
        "builtin"
    } else if name.starts_with("mcp__") {
        "mcp"
    } else if tools.resolve(name).is_some() && !tools.builtin_names().contains(&name) {
        "internal"
    } else {
        "builtin"
    }
}

#[allow(clippy::large_enum_variant, reason = "a short-lived per-call decision; the skip message is moved out once")]
enum Decision {
    Skip(AgentMessage),
    Run,
}

#[derive(Clone)]
enum PrejudgeCache {
    None,
    Run,
    Skip(Box<AgentMessage>),
}

/// The file a call's repeat guard reads and the pair of keys it judges the call by.
type GuardKey = (std::path::PathBuf, Arc<(String, String)>);

/// Of these tools only the first call of an assistant turn runs. A constant of the loop, not a setting.
pub(crate) fn is_single_call_per_turn_tool(name: &str) -> bool {
    name == "computer"
}

/// A step's calls as the batch judges them, from its first call: the execution view ([`Run::execution_view`]) with each
/// call's bridging and `call_tool` refusal, each call's identical twin before it, the first call of its one-per-turn tool, and
/// per-call cached validation, prejudge and repeat-guard keys.
#[derive(Default)]
pub(crate) struct StepCalls {
    calls: Vec<ToolCall>,
    bridged: Vec<bool>,
    unprojected: Vec<Option<String>>,
    dups: HashMap<usize, String>,
    first_by_sig: HashMap<String, String>,
    single_of: Vec<Option<String>>,
    single_firsts: HashMap<String, String>,
    read_like: Vec<bool>,
    invalidates_reuse: Vec<bool>,
    malformed: Vec<std::sync::OnceLock<bool>>,
    prejudge: Vec<Mutex<Option<PrejudgeCache>>>,
    guard_keys: Vec<Mutex<Option<GuardKey>>>,
}

impl StepCalls {
    fn with_capacity(n: usize) -> Self {
        Self {
            calls: Vec::with_capacity(n),
            bridged: Vec::with_capacity(n),
            unprojected: Vec::with_capacity(n),
            dups: HashMap::new(),
            first_by_sig: HashMap::new(),
            single_of: Vec::with_capacity(n),
            single_firsts: HashMap::new(),
            read_like: Vec::with_capacity(n),
            invalidates_reuse: Vec::with_capacity(n),
            malformed: Vec::with_capacity(n),
            prejudge: Vec::with_capacity(n),
            guard_keys: Vec::with_capacity(n),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.calls.len()
    }

    pub(crate) fn projected_name(&self, i: usize) -> Option<&str> {
        self.calls.get(i).map(|call| call.name.as_str())
    }

    fn clear_prejudge(&self, i: usize) {
        if let Some(slot) = self.prejudge.get(i) {
            *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
        }
    }

    fn guard_keys(&self, i: usize, cwd: &std::path::Path) -> Arc<(String, String)> {
        let mut slot = self.guard_keys[i].lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((cached_cwd, keys)) = slot.as_ref()
            && cached_cwd == cwd
        {
            return Arc::clone(keys);
        }
        let keys = Arc::new(guard_keys(&self.calls[i], cwd));
        *slot = Some((cwd.to_path_buf(), Arc::clone(&keys)));
        keys
    }
}

/// Where one call of a batch stands.
#[allow(clippy::large_enum_variant, reason = "a short-lived per-call state; the outcome is moved out once, when recorded")]
enum CallState {
    /// Not decided yet.
    Pending,
    /// Answered unrun, past the turn's limits.
    Refused,
    /// Answered unrun by a guard.
    Skipped,
    /// Decided to run, with its guard signatures.
    Ready((String, String)),
    Running((String, String)),
    /// Its run ended; the outcome waits for its place in call order, and is taken when recorded.
    Done {
        sigs: (String, String),
        executed: Option<Executed>,
    },
}

impl CallState {
    /// Whether the call runs, once decided.
    fn runs(&self) -> Option<bool> {
        match self {
            Self::Pending => None,
            Self::Refused | Self::Skipped => Some(false),
            Self::Ready(_) | Self::Running(_) | Self::Done { .. } => Some(true),
        }
    }

    fn is_pending(&self) -> bool {
        matches!(self, Self::Pending)
    }

    fn is_finished(&self) -> bool {
        matches!(self, Self::Refused | Self::Skipped | Self::Done { .. })
    }

    fn start(&mut self) {
        if let Self::Ready(sigs) = std::mem::replace(self, Self::Pending) {
            *self = Self::Running(sigs);
        }
    }

    fn finish(&mut self, executed: Executed) {
        let sigs = match std::mem::replace(self, Self::Pending) {
            Self::Ready(sigs) | Self::Running(sigs) | Self::Done { sigs, .. } => sigs,
            Self::Pending | Self::Refused | Self::Skipped => Default::default(),
        };
        *self = Self::Done { sigs, executed: Some(executed) };
    }
}

/// The batch's recorded results by call: what the budgets, offload and cache work on once every call is in.
struct BatchResults {
    staged: Vec<Option<AgentMessage>>,
    executed: Vec<bool>,
    tool_ms: Vec<i64>,
    intervals: Vec<Vec<(i64, i64)>>,
    writes: Vec<Option<Box<dyn ReuseWrite>>>,
    outputs: Vec<Option<ToolOutput>>,
    hits: Vec<Option<ReuseKind>>,
}

impl BatchResults {
    fn new(n: usize) -> Self {
        Self {
            staged: vec![None; n],
            executed: vec![false; n],
            tool_ms: vec![0; n],
            intervals: vec![Vec::new(); n],
            writes: (0..n).map(|_| None).collect(),
            outputs: (0..n).map(|_| None).collect(),
            hits: vec![None; n],
        }
    }
}

/// What the batch has made of a step's calls: the repeat guards hold the outcomes of the calls before `recorded`, and
/// `states` says where each call stands. A step still streaming has neither.
#[derive(Clone, Copy, Default)]
pub(crate) struct Decided<'a> {
    recorded: usize,
    states: &'a [CallState],
}

impl Decided<'_> {
    fn of(&self, i: usize) -> Option<bool> {
        self.states.get(i).and_then(CallState::runs)
    }

    fn is_finished(&self, i: usize) -> bool {
        i < self.recorded || self.states.get(i).is_some_and(CallState::is_finished)
    }
}

impl Run {
    /// `wire` in the execution view, whether it was bridged, and the refusal of a `call_tool` that names no usable target.
    fn project_call(&self, wire: &ToolCall) -> (ToolCall, bool, Option<String>) {
        let canonical = ToolCall { name: self.tools.canonical(&wire.name), ..wire.clone() };
        match self.tools.project(&self.tool_env.thread_id, &canonical) {
            Projection::Plain => (canonical, false, None),
            Projection::Target(target) => (target, true, None),
            Projection::Refused(text) => (canonical, false, Some(text)),
        }
    }

    /// Appends one wire call incrementally to `step` without re-cloning or re-projecting earlier calls.
    pub(crate) fn push_step_call(&self, step: &mut StepCalls, wire: &ToolCall) {
        let i = step.calls.len();
        let (call, bridged, unprojected) = self.project_call(wire);
        if let Some(first) = record_intra_turn_duplicate(&mut step.first_by_sig, &call, &self.tools) {
            step.dups.insert(i, first);
        }
        let single = if call.id.is_empty() || !is_single_call_per_turn_tool(&call.name) {
            None
        } else {
            match step.single_firsts.get(&call.name) {
                None => {
                    step.single_firsts.insert(call.name.clone(), call.id.clone());
                    None
                }
                Some(first) => Some(first.clone()),
            }
        };
        step.read_like.push(self.read_like(&call));
        step.invalidates_reuse.push(invalidates_reuse(&call.name, &call.arguments));
        step.calls.push(call);
        step.bridged.push(bridged);
        step.unprojected.push(unprojected);
        step.single_of.push(single);
        step.malformed.push(std::sync::OnceLock::new());
        step.prejudge.push(Mutex::new(None));
        step.guard_keys.push(Mutex::new(None));
    }

    /// The step of `wire_calls`, from its first call, as the batch judges it.
    pub(crate) fn step_calls(&self, wire_calls: &[ToolCall]) -> StepCalls {
        let mut step = StepCalls::with_capacity(wire_calls.len());
        for wire in wire_calls {
            self.push_step_call(&mut step, wire);
        }
        step
    }

    /// Whether the call `i` of `step` can record a failed validation ([`crate::tools::ToolSet::may_fail_validation`]).
    fn malformed(&self, step: &StepCalls, i: usize) -> bool {
        *step.malformed[i].get_or_init(|| self.tools.may_fail_validation(&step.calls[i]))
    }

    /// Whether `call` only reads: a read-only call, or one the result cache serves.
    fn read_like(&self, call: &ToolCall) -> bool {
        self.tools.call_read_only(&call.name, &call.arguments) || uses_result_cache(&call.name)
    }

    /// Whether the earlier call `writer` may change what the read `reader` observes: a workspace write what its targets may
    /// overlap ([`may_affect_read`]); any other write what a call of a tool with writing calls of its own reads, and nothing
    /// a tool that declares every call read-only reads.
    fn may_change_read(&self, writer: &ToolCall, reader: &ToolCall, cwd: &std::path::Path) -> bool {
        if invalidates_reuse(&writer.name, &writer.arguments) {
            return may_affect_read(&writer.name, &writer.arguments, &reader.name, &reader.arguments, cwd);
        }
        !self.tools.call_read_only(&writer.name, &writer.arguments) && !self.tools.declares_read_only(&reader.name) && !uses_result_cache(&reader.name)
    }

    /// The batch answered the call `id` with `answer`, without its run: no retry is due and a place the retry took is given
    /// up. A run the stream started for it is not its result: what that run told is taken back for the answer, and what it
    /// tells later is told superseded.
    fn pass(&self, id: &str, answer: &AgentMessage) {
        let Some(slot) = self.eager_settles.get(id) else { return };
        let mut s = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        s.retry_due = false;
        s.turn = None;
        s.standing = Standing::Superseded;
        s.held = None;
        self.step.end_call(id);
        self.env.observer.early_result_replaced(self.env.observer.send_generation(), id, Some(answer.clone()));
    }

    /// The batch is at `call`: its group retry is due if its group has occurrences left.
    pub(crate) fn reach_call(&self, call: &ToolCall, groups: &HashMap<String, EditGroup>) {
        if let Some(slot) = self.eager_settles.get(&call.id) {
            let due = edit_key(call).and_then(|k| groups.get(&k)).is_some_and(|g| {
                let g = g.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                g.total > g.done
            });
            let mut s = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            s.retry_due = due;
            let locks = s.locks.clone();
            locks.with(|st| s.reach_lock(st));
        }
    }

    pub(crate) fn call_env(&self) -> Arc<CallEnv> {
        let mut tool_env = self.tool_env.clone();
        tool_env.progress = self.step.sink();
        Arc::new(CallEnv {
            reuse: self.env.reuse.clone(),
            tools: self.tools.clone(),
            gate: Arc::clone(&self.env.gate),
            hooks: self.env.hooks.clone(),
            observer: Arc::clone(&self.env.observer),
            guards: Arc::clone(&self.env.guards),
            tool_env,
            live_cwd: self.config.live_cwd.clone(),
            cancel: self.cancel.clone(),
            signal: self.config.signal.clone().unwrap_or_else(|| crate::cancel::Cancel::from_token(&self.cancel)),
            clock: Arc::clone(&self.env.clock),
            mcp: self.env.mcp.clone(),
            prepared: false,
            bypass_reuse: false,
            outside: self.outside,
            answer_by: self.answer_by.clone(),
            // An outside agent's model does not read the session's rows, so its calls name no response of the loop's.
            response: (!self.outside).then_some(self.response_number),
            native_pdf: self.provider.native_pdf(),
            sees_images: self.config.vision.as_ref().is_none_or(|vision| vision.sees_images(self.provider.id().as_str(), &self.model)),
            computer_coordinate_space: self
                .computer_coordinate_space
                .unwrap_or_else(|| self.provider.computer_coordinate_space(self.served_model.as_deref().unwrap_or(&self.model))),
            ignore_user_input_wake: self.ignore_user_input_wake,
            mirrored_plan: self.mirrored_plan,
            background: self.background.clone(),
            artifacts: self.env.artifacts.clone(),
            sink: Arc::clone(&self.env.sink),
            disk_stop: Arc::clone(&self.disk_stop),
        })
    }

    /// The session's folder now, else the turn's.
    pub(crate) fn live_cwd(&self) -> AbsPath {
        self.config.live_cwd.as_ref().and_then(|live| live()).unwrap_or_else(|| self.tool_env.cwd.clone())
    }

    fn cwd_now(&self) -> std::path::PathBuf {
        self.live_cwd().as_path().to_path_buf()
    }

    /// Whether an earlier call of `step` that may run and invalidate result reuse has not yet finished.
    fn has_unfinished_reuse_invalidator(&self, step: &StepCalls, decided: Decided<'_>, k: usize) -> bool {
        (0..k).any(|i| step.invalidates_reuse[i] && !decided.is_finished(i) && decided.of(i) != Some(false) && self.prejudge_runs(step, i) != Some(false))
    }

    /// Whether the call `i` of `step` has finished: its outcome is in, or its early run settled for good.
    fn has_finished(&self, step: &StepCalls, decided: Decided<'_>, i: usize) -> bool {
        decided.is_finished(i) || self.settled_early(&step.calls[i].id)
    }

    /// Whether the early run of the call `id` settled for good: it settled, and not as an ambiguous edit, which its edit
    /// group may run again.
    fn settled_early(&self, id: &str) -> bool {
        self.barriers.finished(id) && !self.eager_settles.get(id).is_some_and(|slot| slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).ambiguous)
    }

    /// The earlier calls of `step` that may run, have not finished, and may change what the read-type call `k` reads: a
    /// run of `k` started now reads from before them.
    fn behind_affecting_change(&self, step: &StepCalls, decided: Decided<'_>, k: usize, cwd: &std::path::Path) -> Vec<String> {
        if !step.read_like[k] {
            return Vec::new();
        }
        let call = &step.calls[k];
        (0..k)
            .filter(|&i| decided.of(i) != Some(false) && !self.has_finished(step, decided, i) && self.may_change_read(&step.calls[i], call, cwd))
            .map(|i| step.calls[i].id.clone())
            .collect()
    }

    /// Cheap O(1) / structural pre-checks before computing `behind_affecting_change`,
    /// `has_unfinished_reuse_invalidator`, policy refreshes, or repeat-guard keys.
    fn can_try_eager(&self, step: &StepCalls, k: usize, decided: Decided<'_>) -> bool {
        let call = &step.calls[k];
        if self.turn_limit_noticed
            || self.env.sink.disk_full()
            || call.id.is_empty()
            || self.eager_settles.contains_key(&call.id)
            || decided.of(k) == Some(false)
            || step.dups.contains_key(&k)
            || step.unprojected[k].is_some()
            || crate::tools::is_invalid_args_marker(&call.arguments)
        {
            return false;
        }
        if self.config.limits.is_some_and(|l| l.max_tool_calls.is_some() || l.wrap_up_at_ms.is_some()) {
            return false;
        }
        step.read_like[k] || (0..k).all(|i| self.clears_the_way(step, decided, i))
    }

    /// The call `k` of `step` as it will run (a `call_tool` as its target) when nothing in the batch could answer it
    /// differently: no limit, no answer the batch gives it before the repeat guards ([`Self::prejudge`]), no twin, receipt
    /// or cached body, and no repeat guard that could answer it. For a read that is a guard refusing it now: a read started
    /// early leaves nothing behind but a result the batch takes back when it answers the call ([`Self::pass`]). For any
    /// other call it is a guard answering it in any state the calls before it can leave, as the batch has `decided` them or
    /// will decide them by its rules, and a changing call before it that may still start ([`Self::clears_the_way`]): changing
    /// calls start in call order, each with every changing call before it in the barriers it waits on. `None` leaves it to the
    /// serial batch.
    async fn admit_eager(&self, step: &StepCalls, k: usize, decided: Decided<'_>, cwd: &AbsPath, bypass_reuse: bool) -> Option<ToolCall> {
        let call = &step.calls[k];
        let name = &call.name;
        let changes = !step.read_like[k];
        if uses_result_cache(name) && self.barriers.has_reuse_invalidator_for(name, &call.arguments, cwd.as_path(), |id| self.settled_early(id)) {
            return None;
        }
        self.env.gate.refresh_policy(&GateCall::new(name.clone(), call.arguments.clone())).await;
        step.clear_prejudge(k);
        if self.prejudge_runs(step, k).is_some() {
            return None;
        }
        let earlier = if changes { self.unrecorded(step, decided, k, cwd.as_path()) } else { Vec::new() };
        let keys = step.guard_keys(k, cwd.as_path());
        if self.with_repeat_ref(|repeat| repeat.could_answer(&earlier, &keys.0, &keys.1)) {
            return None;
        }
        let dedup = self.tools.dedup_eligible(name, &call.arguments) && (step.bridged[k] || self.tools.get(name).is_some());
        if !bypass_reuse
            && (dedup || uses_result_cache(name))
            && let Some(reuse) = self.env.reuse.clone()
            && let Some(invocation) = self.tools.reuse_invocation(call)
            && reuse.has_candidate(&invocation, cwd.as_path()).await
        {
            return None;
        }
        Some(call.clone())
    }

    /// Whether the call `i` of `step` lets a changing call after it start: it is a read, its run is in the barriers (started
    /// early), its outcome is recorded, or the batch decided not to run it.
    fn clears_the_way(&self, step: &StepCalls, decided: Decided<'_>, i: usize) -> bool {
        step.read_like[i] || i < decided.recorded || decided.of(i) == Some(false) || self.eager_settles.contains_key(&step.calls[i].id)
    }

    /// Starts the call `k` of `step` (`call` as the wire carries it) ahead of the batch's decision, as the provider streams
    /// it or as the batch starts what it decided, when [`Self::admit_eager`] admits it. A call that did not start here is
    /// decided by the serial batch. `cwd` is the session's folder the caller read for this start: the calls one start takes
    /// together are prepared in order from one read, so a sibling's Project switch landing meanwhile moves none of them.
    pub(crate) async fn try_eager(
        &mut self,
        call: &ToolCall,
        cwd: &AbsPath,
        step: &StepCalls,
        k: usize,
        decided: Decided<'_>,
        dispatch_started_at: Option<i64>,
    ) {
        if !self.can_try_eager(step, k, decided) {
            return;
        }
        let queued_at = dispatch_started_at.unwrap_or_else(|| self.env.clock.now_ms());
        let behind = self.behind_affecting_change(step, decided, k, cwd.as_path());
        let bypass_reuse = self.has_unfinished_reuse_invalidator(step, decided, k);
        let Some(exec) = self.admit_eager(step, k, decided, cwd, bypass_reuse).await else { return };
        let name = exec.name.clone();
        let read_only = step.read_like[k];
        let mut env = self.call_env();
        let id = call.id.clone();
        let (observer, early_id) = (Arc::clone(&self.env.observer), id.clone());
        let generation = observer.send_generation();
        let start_cwd = cwd.clone();
        let cwd = cwd.as_path().to_path_buf();
        let preceding = self.barriers.preceding_for(&name, &exec.arguments, &cwd);
        if preceding.none()
            && crate::tools::needs_mcp_refresh(&name)
            && let Some(mcp) = &self.env.mcp
            && crate::env::or_cancelled(&self.cancel, mcp.refresh()).await.is_some()
        {
            Arc::get_mut(&mut env).expect("a call's own environment").prepared = true;
        }
        if bypass_reuse {
            Arc::get_mut(&mut env).expect("a call's own environment").bypass_reuse = true;
        }
        // The batch's own starts come after the commit of the message that names them.
        let streaming = dispatch_started_at.is_none();
        if streaming && !self.env.observer.streamed_call_starts(call, &exec) {
            return;
        }
        let waits = !preceding.ids().is_empty();
        let (finished, done) = tokio::sync::watch::channel(false);
        let key = crate::barriers::is_edit(&name).then(|| crate::barriers::edit_path_key(&exec.arguments, &cwd)).flatten();
        let locks = self.barriers.locks.clone();
        // Begun here, not where its tool starts, so the batch can end it for a run it does not take.
        let execution = crate::execution::Execution::start(&env.tool_env.progress, &id);
        let cancel = self.cancel.child_token();
        let slot: SettleSlot = Arc::new(Mutex::new(Settle {
            key: key.clone(),
            locks: locks.clone(),
            retry_due: false,
            ambiguous: false,
            turn: None,
            standing: if behind.is_empty() { Standing::Kept } else { Standing::Undecided },
            held: None,
            settled: false,
            cancel: cancel.clone(),
        }));
        Arc::get_mut(&mut env).expect("a call's own environment").cancel = cancel;
        self.eager_settles.insert(id.clone(), Arc::clone(&slot));
        let failed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.barriers.register(&id, &name, &exec.arguments, &cwd, done, failed.clone());
        let place = key.as_deref().map(|key| locks.enqueue(key, preceding.ids()));
        let mut settler = Settler { id: id.clone(), slot, ambiguous: false, finished };
        let mut gate = self.settle_gate.subscribe();
        let identity = self.trace_identity();
        let in_flight = self.config.signal.as_ref().map(|signal| signal.track_tool_call(id.clone(), name.clone()));
        let handle = mixdog_rt::spawn("agent.eager", TaskClass::Work, async move {
            let _in_flight = in_flight;
            let executed = match preceding.wait(&exec.name).await {
                Some(text) => crate::tools::stamp_timing(Executed::skipped(&exec.id, text), queued_at, env.clock.as_ref()),
                None => {
                    #[cfg(feature = "test-support")]
                    if let Some(key) = &key {
                        crate::test_hooks::edit_start(key, &exec.id).await;
                    }
                    let mut turn = place.map(|place| {
                        place.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take().expect("the settlement that let the edit go handed it its place")
                    });
                    if let Some(turn) = &mut turn {
                        turn.ready().await;
                    }
                    let cwd = if waits { env.cwd_now() } else { start_cwd };
                    crate::tools::execute_call_at(exec, env, cwd, None, Some(queued_at), Some(execution)).await
                }
            };
            if executed.conflict {
                #[cfg(feature = "test-support")]
                if let Some(key) = &key {
                    crate::test_hooks::at_gate(key, &early_id, *gate.borrow());
                }
                // A closed gate: the run is gone, and nothing waits for the order.
                let _ = gate.wait_for(|open| *open).await;
            }
            failed.store(executed.failed, std::sync::atomic::Ordering::Release);
            // The instant this streamed call settles, whatever consumes it later (call order) or nothing does.
            mixdog_rt::turn_trace!("[turn] {identity} phase=tool-finished call={early_id} failed={} tool_ms={}", executed.failed, executed.tool_ms);
            {
                // Held across the notice: the batch decides the run's standing, and acts on what this run told, in one
                // step, so a notice is told under the standing it has.
                let mut slot = settler.slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                slot.settled = true;
                if executed.cache_hit.is_none() {
                    let result = early_result(&early_id, &executed);
                    match slot.standing {
                        Standing::Kept => observer.early_result_of(generation, result),
                        Standing::Undecided => {
                            slot.held = Some(result.clone());
                            observer.early_result_superseded(generation, result);
                        }
                        Standing::Superseded => observer.early_result_superseded(generation, result),
                        Standing::Cut => {}
                    }
                }
            }
            settler.ambiguous = executed.conflict;
            drop(settler);
            executed
        });
        self.eager_started.push(EagerStarted { id: id.clone(), read_only, behind });
        self.eager.insert(id, handle);
    }

    /// What the started calls still held showed is taken back: no listed call consumed their runs, so their results never
    /// reach the model.
    fn cut_unconsumed(&self) {
        let cut: Vec<String> = self.eager.keys().cloned().collect();
        if !self.outside
            && !cut.is_empty()
            && let Some(reuse) = &self.env.reuse
        {
            reuse.results_cut(self.response_number, &cut);
        }
    }

    /// The send failed for good, and the turn with it: the calls it streamed that still run are cancelled, as a stop of the
    /// turn cancels them. One that settled keeps what it told, and one handed on to the background goes on there.
    pub(crate) fn cut_started(&self) {
        if self.cancel.is_cancelled() {
            return;
        }
        for slot in self.eager.keys().filter_map(|id| self.eager_settles.get(id)) {
            let mut slot = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if !slot.settled {
                slot.standing = Standing::Cut;
                slot.cancel.cancel();
            }
        }
    }

    /// Eager results of a dead attempt are dropped before the next attempt. A read is wound down; a write that started
    /// is not stopped (its cancel token ends it with the run).
    pub(crate) fn drop_eager(&mut self) {
        self.settle_gate.send_replace(true);
        self.cut_unconsumed();
        for (id, handle) in self.eager.drain() {
            if self.eager_started.iter().any(|e| e.id == id && e.read_only) {
                handle.abort();
            }
        }
        self.forget_step();
    }

    /// The batch is over, or its turn was cancelled. A started call no listed call consumed (the provider ran a
    /// text-recovered call and then returned the native call that repeats it, or the cancel ended the batch first) is
    /// left to finish and tell the host it settled; its result is never stored.
    fn release_eager(&mut self) {
        self.settle_gate.send_replace(true);
        self.cut_unconsumed();
        self.eager.clear();
        self.forget_step();
    }

    fn forget_step(&mut self) {
        self.next_step();
        self.eager_settles.clear();
        self.eager_started.clear();
        self.barriers.clear();
        self.streamed_ids.clear();
    }

    /// The step is over: what its calls' runs still going report is no call's, and the next step's calls report anew, as
    /// calls of the next response.
    fn next_step(&mut self) {
        self.step = crate::execution::Step::over(&self.tool_env.progress, &self.cancel);
        self.response_number = next_response();
        self.disk_stop = Arc::default();
    }

    /// The response's final call list is `listed`: a streamed call it leaves out is no call of the turn's (no listed call
    /// consumes its run, which goes on), so what that run reports is no call's from now.
    pub(crate) fn give_up_unlisted(&self, listed: &[ToolCall]) {
        for id in self.eager_settles.keys().filter(|id| !listed.iter().any(|call| call.id == **id)) {
            self.step.end_call(id);
        }
    }

    /// Whether the stream of the request in flight handed this complete call over, admitted for an eager run or not.
    pub(crate) fn stream_dispatched(&self, id: &str) -> bool {
        self.streamed_ids.contains(id)
    }

    /// What the call `j` of `step` is: surface denial, one-per-turn tools, intra-turn twin and repeat-failure guards. The
    /// guards answer it only when they hold every earlier outcome (`settled`); before that the batch decides it only once no
    /// state the earlier calls can leave lets a guard answer it, so it runs. Policy refresh for the pass runs concurrently
    /// before this decision loop.
    fn decide(&mut self, step: &StepCalls, j: usize, sig: &str, shape_sig: &str, settled: bool) -> Decision {
        let call = &step.calls[j];
        if let Some(decision) = self.prejudge(step, j) {
            return decision;
        }
        if !settled {
            return Decision::Run;
        }
        match self.with_repeat(|repeat| repeat.skip(&call.name, sig, shape_sig)) {
            Some(text) => Decision::Skip(AgentMessage::tool_text(&call.id, text, ToolKind::Error)),
            None => Decision::Run,
        }
    }

    fn cached_prejudge<R>(&self, step: &StepCalls, i: usize, read: impl FnOnce(&PrejudgeCache) -> R) -> R {
        let mut slot = step.prejudge[i].lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        read(&*slot.get_or_insert_with(|| match self.compute_prejudge(step, i) {
            None => PrejudgeCache::None,
            Some(Decision::Run) => PrejudgeCache::Run,
            Some(Decision::Skip(message)) => PrejudgeCache::Skip(Box::new(message)),
        }))
    }

    /// Cached classification of [`Self::prejudge`] without cloning any skip `AgentMessage`:
    /// `None` = repeat guards judge it; `Some(true)` = `Run`; `Some(false)` = `Skip`.
    fn prejudge_runs(&self, step: &StepCalls, i: usize) -> Option<bool> {
        self.cached_prejudge(step, i, |cached| match cached {
            PrejudgeCache::None => None,
            PrejudgeCache::Run => Some(true),
            PrejudgeCache::Skip(_) => Some(false),
        })
    }

    /// What the batch makes of the call `i` of `step` before the repeat guards are asked, whatever the outcomes before it:
    /// an answer without a run, a run no guard is asked about, or `None` when the guards judge it next. The gate reads the
    /// policy as last refreshed.
    fn prejudge(&self, step: &StepCalls, i: usize) -> Option<Decision> {
        self.cached_prejudge(step, i, |cached| match cached {
            PrejudgeCache::None => None,
            PrejudgeCache::Run => Some(Decision::Run),
            PrejudgeCache::Skip(message) => Some(Decision::Skip(message.as_ref().clone())),
        })
    }

    fn compute_prejudge(&self, step: &StepCalls, i: usize) -> Option<Decision> {
        let call = &step.calls[i];
        // A `call_tool` that names no tool answers its wire id with the bridge error; it never meets a guard.
        if let Some(text) = &step.unprojected[i] {
            return Some(Decision::Skip(AgentMessage::tool_text(&call.id, text.clone(), ToolKind::Error)));
        }
        if crate::tools::is_invalid_args_marker(&call.arguments) {
            return Some(Decision::Run);
        }
        if let Some(text) = self.env.gate.pre_dispatch_deny(&GateCall::new(call.name.clone(), call.arguments.clone())) {
            return Some(Decision::Skip(AgentMessage::tool_text(&call.id, text, ToolKind::Error)));
        }
        if let Some(first) = &step.single_of[i] {
            return Some(Decision::Skip(AgentMessage::tool_text(
                &call.id,
                format!(
                    "[computer-call-cardinality] Only the first Computer Use call in an assistant turn is executed (tool_use_id={first}). This call was not executed. Inspect the first call's fresh result, then issue at most one next computer call; use sequence only for a deterministic same-window focus chain."
                ),
                ToolKind::Error,
            )));
        }
        if let Some(why) = self.dropped_tools.get(&call.name) {
            return Some(Decision::Skip(AgentMessage::tool_text(&call.id, format!("Error: {why}"), ToolKind::Error)));
        }
        if let Some(first) = step.dups.get(&i)
            && !uses_result_cache(&call.name)
        {
            return Some(Decision::Skip(AgentMessage::tool_text(
                &call.id,
                format!(
                    "[intra-turn-dedup] identical read-only `{}` call was already executed in this same assistant turn as tool_use_id={first}. The first call's tool_result is in context immediately above; skipping re-execution to save tokens. If you needed a different slice of the file, narrow the next call (different path / offset / limit / pattern) so it has a distinct signature.",
                    call.name
                ),
                ToolKind::Skipped,
            )));
        }
        None
    }

    /// How the repeat guards will meet the calls of `step` from `decided.recorded` up to `k`, whose outcomes they do not hold
    /// yet: a call the batch decided as it decided it, any other as the batch's rules make it before the guards are asked.
    fn unrecorded(&self, step: &StepCalls, decided: Decided<'_>, k: usize, cwd: &std::path::Path) -> Vec<Earlier> {
        (decided.recorded..k)
            .map(|i| {
                let guarded = match decided.of(i).or_else(|| self.prejudge_runs(step, i)) {
                    Some(false) => return Earlier::Unrun,
                    Some(true) => false,
                    None => true,
                };
                let keys = step.guard_keys(i, cwd);
                Earlier::Runs { sig: keys.0.clone(), shape_sig: keys.1.clone(), guarded, malformed: self.malformed(step, i) }
            })
            .collect()
    }

    /// A failed executed call keeps its FULL command text in the stored assistant turn, so the model
    /// retries against its own draft and not the compaction marker.
    fn restore_failed_call_body(&mut self, wire_calls: &[ToolCall], call_id: &str) {
        if let Some(assistant) = self.messages.iter_mut().rev().find(|m| m.tool_calls().iter().any(|call| call.id == call_id)) {
            crate::stored_args::restore_call_body(assistant, wire_calls, call_id);
        }
    }

    /// Bookkeeping once a call has its result, in call order; only a `malformed` call records a failed validation.
    /// Returns whether the body is a cache candidate (stored after the batch's
    /// budgets, so cache and transcript receive the same body).
    fn record_executed(&mut self, executed: &Executed, sigs: (String, String), malformed: bool, later_mutation: bool) -> bool {
        self.with_repeat(|repeat| repeat.record(executed.failed, sigs.0, sigs.1, executed.arg_failure && malformed));
        // A body that predates a later mutation of the batch is not cached.
        executed.reuse_write.is_some()
            && !executed.failed
            && executed.cache_hit.is_none()
            && !later_mutation
            && executed.output.as_ref().is_none_or(output_is_complete)
            && executed.message.tool_kind == Some(ToolKind::Normal)
            && matches!(&executed.message.message.content, Content::Text(_))
    }

    /// The execution view: typo aliases and case variants canonicalized,
    /// and a `call_tool` of a bridge session replaced by its target, so that every layer below sees the
    /// target itself. The wire calls stay what the transcript holds. Also, per call, whether it was
    /// bridged and the refusal of a `call_tool` that names no usable target.
    pub(crate) fn execution_view(&self, wire_calls: &[ToolCall]) -> (Vec<ToolCall>, Vec<bool>, Vec<Option<String>>) {
        let n = wire_calls.len();
        let (mut calls, mut bridged, mut unprojected) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
        for wire in wire_calls {
            let (call, was_bridged, refusal) = self.project_call(wire);
            calls.push(call);
            bridged.push(was_bridged);
            unprojected.push(refusal);
        }
        (calls, bridged, unprojected)
    }

    /// The gate's policies for the calls about to be decided, refreshed concurrently across their distinct tool names.
    async fn refresh_gate_policies(&self, step: &StepCalls, states: &[CallState], allowed: u64) {
        let calls = &step.calls;
        let mut seen_names: HashSet<&str> = HashSet::new();
        let mut to_refresh: Vec<GateCall> = Vec::new();
        for j in 0..calls.len() {
            if !states[j].is_pending() || (j as u64) >= allowed {
                continue;
            }
            let call = &calls[j];
            if step.unprojected[j].is_none() && !crate::tools::is_invalid_args_marker(&call.arguments) {
                step.clear_prejudge(j);
                if seen_names.insert(call.name.as_str()) {
                    to_refresh.push(GateCall::new(call.name.clone(), call.arguments.clone()));
                }
            }
        }
        if !to_refresh.is_empty() {
            let gate = &self.env.gate;
            futures::future::join_all(to_refresh.iter().map(|gc| gate.refresh_policy(gc))).await;
        }
    }

    /// A streamed run's standing once its call is decided: `kept`, or superseded by the run the call starts. A change ends a
    /// superseded run's executions and settles what the run told meanwhile.
    fn settle_standing(&self, id: &str, kept: bool) {
        if self.eager.contains_key(id)
            && let Some(slot) = self.eager_settles.get(id)
        {
            let mut first = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let standing = if kept { Standing::Kept } else { Standing::Superseded };
            if first.standing != standing {
                first.standing = standing;
                if !kept {
                    self.step.end_call(id);
                }
                let (generation, held) = (self.env.observer.send_generation(), first.held.take());
                // Taken: what the run told meanwhile is the call's result after all. Run again: the run that
                // starts is the call's last, and nothing the first one told is its result.
                if !kept || held.is_some() {
                    self.env.observer.early_result_replaced(generation, id, held.filter(|_| kept));
                }
            }
        }
    }

    /// A message that takes the turn over leaves its generations running in the background. Their answers are heard before the
    /// turn closes, or the next request would read the calls as cancelled and generate again.
    async fn hear_handed_on(&self, calls: &[ToolCall], states: &[CallState], running: &mut FuturesUnordered<CallFuture>) {
        if self.config.signal.as_ref().is_none_or(|signal| signal.close_reason() != crate::interrupt::AbortReason::TakenOver) {
            return;
        }
        let handed_on = |at: usize| matches!(states[at], CallState::Running(_)) && crate::tools::generates_media(&calls[at].name, &calls[at].arguments);
        let mut waiting: HashSet<usize> = (0..calls.len()).filter(|&at| handed_on(at)).collect();
        while !waiting.is_empty()
            && let Some((at, result)) = running.next().await
        {
            if waiting.remove(&at) {
                let mut answer = early_result(&calls[at].id, &result);
                answer.tool_meta = result.message.tool_meta;
                // An outside agent's calls are answered by the turn that launched them.
                if !self.outside {
                    self.env.observer.handed_on(answer);
                }
            }
        }
    }

    /// No result of a cancelled response reaches the model: what its calls showed is taken back, and again once the calls
    /// still running have ended, since one of them may finish with a result.
    fn cut_cancelled(&self, calls: &[ToolCall], mut running: FuturesUnordered<CallFuture>, response: u64) {
        let cut: Vec<String> = calls.iter().map(|call| call.id.clone()).collect();
        let reuse = self.env.reuse.clone().filter(|_| !self.outside);
        if let Some(reuse) = &reuse {
            reuse.results_cut(response, &cut);
        }
        if !running.is_empty() {
            mixdog_rt::spawn("agent.batch.cancelled", TaskClass::Work, async move {
                while running.next().await.is_some() {}
                if let Some(reuse) = reuse {
                    reuse.results_cut(response, &cut);
                }
            });
        }
    }

    /// The syntax check of each file the batch edited, appended to the result of its last edit.
    async fn warn_edit_syntax(&self, trail: EditTrail, calls: &[ToolCall], staged: &mut [Option<AgentMessage>], streamed: &HashSet<usize>) {
        let n = calls.len();
        for (_, first_before, last_idx, check) in trail.syntax {
            // A later patch, write or command of the batch may have rewritten the file: `check.after` is no longer its text.
            if (last_idx + 1..n).any(|k| !crate::barriers::is_edit(&calls[k].name) && invalidates_reuse(&calls[k].name, &calls[k].arguments)) {
                continue;
            }
            if let Some(warning) =
                mixdog_tools::fs::check_edit_syntax_on_durability(self.tool_env.io.durability, &self.cancel, check.path, check.shown, first_before, check.after)
                    .await
                && let Some(message) = staged[last_idx].as_mut()
            {
                if let Content::Text(text) = &message.message.content {
                    let updated = if text.is_empty() { warning } else { format!("{text}\n{warning}") };
                    message.message.content = Content::Text(updated.into());
                }
                if streamed.contains(&last_idx) {
                    self.env.observer.early_result_replaced(self.env.observer.send_generation(), &calls[last_idx].id, Some(message.clone()));
                }
            }
        }
    }

    pub(crate) async fn process_tool_batch(&mut self, wire_calls: &[ToolCall], allowed: u64) -> Result<(), AgentError> {
        let batch_started_at = self.env.clock.now_ms();
        let n = wire_calls.len();
        let step = self.step_calls(wire_calls);
        let calls = &step.calls;
        let groups = edit_groups(calls);
        let wrap_up = self.turn_limits().and_then(|l| l.wrap_up_at_ms);
        let cwd = self.cwd_now();

        let mut states: Vec<CallState> = (0..n).map(|_| CallState::Pending).collect();
        let mut results = BatchResults::new(n);
        let mut recorded = 0usize;
        let mut follow_ups: Vec<AgentMessage> = Vec::new();
        let env = self.call_env();
        let mut running: FuturesUnordered<CallFuture> = FuturesUnordered::new();
        let mut streamed: HashSet<usize> = HashSet::new();
        let mut trail = EditTrail::default();
        let mut aborted = false;
        let (reach_tx, reach_rx) = tokio::sync::watch::channel(0usize);
        let mut reached: Option<usize> = None;

        loop {
            // 1. Decide, in call order (refresh gate policies concurrently across distinct tool names first).
            if !wrap_up.is_some_and(|at| self.env.clock.now_ms() >= at) {
                self.refresh_gate_policies(&step, &states, allowed).await;
            }
            for j in 0..n {
                if !states[j].is_pending() {
                    continue;
                }
                let call = &calls[j];
                if (j as u64) >= allowed || wrap_up.is_some_and(|at| self.env.clock.now_ms() >= at) {
                    let refusal = limits::refusal(&call.id);
                    self.pass(&call.id, &refusal);
                    results.staged[j] = Some(refusal);
                    states[j] = CallState::Refused;
                    continue;
                }
                let keys = step.guard_keys(j, &cwd);
                // Earlier outcomes not recorded yet change this decision only when a guard could answer it in a state they
                // can leave.
                let settled = recorded == j;
                if !settled {
                    let earlier = self.unrecorded(&step, Decided { recorded, states: &states }, j, &cwd);
                    if self.with_repeat_ref(|repeat| repeat.could_answer(&earlier, &keys.0, &keys.1)) {
                        break;
                    }
                }
                match self.decide(&step, j, &keys.0, &keys.1, settled) {
                    Decision::Skip(message) => {
                        self.pass(&call.id, &message);
                        results.staged[j] = Some(message);
                        states[j] = CallState::Skipped;
                    }
                    Decision::Run => states[j] = CallState::Ready((keys.0.clone(), keys.1.clone())),
                }
            }
            // 2. Record finished outcomes in call order.
            while recorded < n && states[recorded].is_finished() {
                if let CallState::Done { sigs, executed } = &mut states[recorded]
                    && let Some(mut result) = executed.take()
                {
                    let later_mutation = (recorded + 1..n).any(|k| invalidates_reuse(&calls[k].name, &calls[k].arguments));
                    let sig_pair = std::mem::take(sigs);
                    let malformed = self.malformed(&step, recorded);
                    if self.record_executed(&result, sig_pair, malformed, later_mutation) {
                        results.writes[recorded] = result.reuse_write.take();
                    }
                    results.hits[recorded] = result.cache_hit.as_ref().map(|(_, kind)| *kind);
                    if result.failed {
                        self.restore_failed_call_body(wire_calls, &wire_calls[recorded].id);
                    }
                    if trail.record(recorded, &calls[recorded], &mut result, &cwd) && streamed.contains(&recorded) {
                        self.env.observer.early_result_replaced(self.env.observer.send_generation(), &calls[recorded].id, Some(result.message.clone()));
                    }
                    results.outputs[recorded] = result.output.take();
                    results.executed[recorded] = true;
                    results.tool_ms[recorded] = result.tool_ms;
                    if results.hits[recorded].is_none() {
                        results.intervals[recorded] = result.intervals();
                    }
                    follow_ups.extend(result.follow_ups.iter().cloned());
                    results.staged[recorded] = Some(result.message);
                }
                recorded += 1;
            }
            if recorded == n {
                break;
            }
            if !states[recorded].is_pending() && !states[recorded].is_finished() && reached != Some(recorded) {
                reached = Some(recorded);
                self.reach_call(&calls[recorded], &groups);
                reach_tx.send_replace(recorded);
            }
            // 3. Start what is ready.
            let mut eager_pass_done = false;
            for j in 0..n {
                if !matches!(states[j], CallState::Ready(_)) {
                    continue;
                }
                if !eager_pass_done {
                    eager_pass_done = true;
                    let started_in = self.live_cwd();
                    for (k, wire_call) in wire_calls.iter().enumerate().skip(j) {
                        self.try_eager(wire_call, &started_in, &step, k, Decided { recorded, states: &states }, Some(batch_started_at)).await;
                    }
                }
                let call = calls[j].clone();
                let read_like = step.read_like[j];
                let affects = |i: usize| !matches!(states[i], CallState::Skipped) && self.may_change_read(&calls[i], &call, &cwd);
                let behind = self.eager_started.iter().find(|e| e.id == call.id).map(|e| e.behind.clone()).unwrap_or_default();
                let intervening = read_like && (0..j).any(|i| behind.contains(&calls[i].id) && affects(i));
                let kept = self.eager.contains_key(&call.id) && (!read_like || !intervening);
                // The one place a streamed run's standing is decided, from the same answer the rerun is: every call before
                // this one has been decided by now, so `intervening` counts those that run of the ones its start was behind.
                self.settle_standing(&call.id, kept);
                let held_by_earlier = if read_like { (0..j).any(|i| !states[i].is_finished() && affects(i)) } else { !(0..j).all(|i| states[i].is_finished()) };
                if !kept && held_by_earlier {
                    continue;
                }
                states[j].start();
                let execution_cwd = self.live_cwd();
                let eager = self.eager.remove(&call.id);
                let rerun = eager.is_some();
                if rerun {
                    streamed.insert(j);
                }
                let eager = eager.filter(|_| kept);
                let group = edit_key(&call).and_then(|k| groups.get(&k).cloned());
                if let Some(handle) = eager {
                    streamed.insert(j);
                    let id = call.id.clone();
                    let env = Arc::clone(&env);
                    let slot = self.eager_settles.get(&id).cloned();
                    let mut reach = reach_rx.clone();
                    let in_flight = self.config.signal.as_ref().map(|signal| signal.track_tool_call(id.clone(), call.name.clone()));
                    running.push(Box::pin(async move {
                        let _in_flight = in_flight;
                        let result = handle.await.unwrap_or_else(|_| Executed::error(&id, "Error: tool task failed".to_owned()));
                        let mut turn = None;
                        if group.is_some() {
                            let _ = reach.wait_for(|at| *at >= j).await;
                            if let Some(slot) = slot {
                                let mut s = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                turn = s.turn.take();
                                #[cfg(feature = "test-support")]
                                if let (Some(turn), Some(key)) = (&turn, &s.key) {
                                    crate::test_hooks::retry_queued(key, &id, turn.waits());
                                }
                            }
                        }
                        if let Some(turn) = &mut turn {
                            turn.ready().await;
                        }
                        (j, retry_in_group(call, env, group, result).await)
                    }));
                } else {
                    let bypass_reuse = self.has_unfinished_reuse_invalidator(&step, Decided { recorded, states: &states }, j);
                    let call_env = if bypass_reuse {
                        let mut custom = self.call_env();
                        Arc::get_mut(&mut custom).expect("a call's own environment").bypass_reuse = true;
                        custom
                    } else {
                        Arc::clone(&env)
                    };
                    let announce = !rerun && !crate::tools::is_invalid_args_marker(&call.arguments);
                    if announce {
                        streamed.insert(j);
                    }
                    let (observer, identity, id) = (Arc::clone(&self.env.observer), self.trace_identity(), call.id.clone());
                    let generation = observer.send_generation();
                    let in_flight = self.config.signal.as_ref().map(|signal| signal.track_tool_call(id.clone(), call.name.clone()));
                    let task = mixdog_rt::spawn("agent.call", TaskClass::Work, async move {
                        let _in_flight = in_flight;
                        let executed = run_one(call, call_env, execution_cwd, group, Some(batch_started_at)).await;
                        if announce && executed.cache_hit.is_none() {
                            mixdog_rt::turn_trace!("[turn] {identity} phase=tool-finished call={id} failed={} tool_ms={}", executed.failed, executed.tool_ms);
                            observer.early_result_of(generation, early_result(&id, &executed));
                        } else if rerun && executed.cache_hit.is_none() {
                            observer.early_result_replaced(generation, &id, Some(early_result(&id, &executed)));
                        }
                        executed
                    });
                    let id = calls[j].id.clone();
                    running.push(Box::pin(async move { (j, task.await.unwrap_or_else(|_| Executed::error(&id, "Error: tool task failed".to_owned()))) }));
                }
            }
            if running.is_empty() {
                // Everything decided so far was answered without a run; the calls after it are decided next,
                // once the outcomes before them are recorded.
                if states.iter().all(|state| state.is_pending() || state.is_finished()) {
                    continue;
                }
                break;
            }
            match or_cancelled(&self.cancel, running.next()).await {
                None => {
                    aborted = true;
                    break;
                }
                Some(None) => break,
                Some(Some((idx, result))) => {
                    if !streamed.contains(&idx) && !crate::tools::is_invalid_args_marker(&calls[idx].arguments) {
                        self.trace(
                            "tool-finished",
                            format_args!("call={} tool={} failed={} tool_ms={}", calls[idx].id, calls[idx].name, result.failed, result.tool_ms),
                        );
                        self.emit(RunEvent::EarlyResult(early_result(&calls[idx].id, &result)));
                    }
                    states[idx].finish(result);
                }
            }
        }
        let response = self.response_number;
        self.release_eager();
        if aborted {
            self.hear_handed_on(calls, &states, &mut running).await;
            self.cut_cancelled(calls, running, response);
            return Err(AgentError::Aborted);
        }
        drop(running);

        self.warn_edit_syntax(trail, calls, &mut results.staged, &streamed).await;

        self.finalize_results(calls, &mut results, response).await;
        for message in results.staged.into_iter().flatten() {
            if let (Some(id), Some(kind)) = (message.tool_call_id(), message.tool_kind) {
                self.emit(RunEvent::ToolResult { call_id: id.to_owned(), kind });
            }
            self.push(message).await?;
        }
        for message in follow_ups {
            if message.source == Some(Source::Skill) && self.messages.iter().any(|m| m.source == Some(Source::Skill) && m.text() == message.text()) {
                continue;
            }
            self.push(message).await?;
        }
        if let Some(hooks) = self.env.hooks.clone()
            && n > 0
            && let Some(reason) = hooks.after_batch(n).await
        {
            let reason = mixdog_js::js_trim(&reason);
            if !reason.is_empty() {
                self.push(AgentMessage::sourced(Source::Hook, format!("<system-reminder>\n{reason}\n</system-reminder>"))).await?;
            }
        }
        if env.disk_stop.load(std::sync::atomic::Ordering::Acquire) {
            return Err(AgentError::Commit(crate::env::CommitError::DiskFull));
        }
        Ok(())
    }

    /// Budgets of the batch's executed results, then the cache writes: the error kind, native
    /// tool-search definitions, offload, inline-image compaction, and the reusable text bodies
    /// handed to the cache only if still complete after offloading.
    async fn finalize_results(&mut self, calls: &[ToolCall], results: &mut BatchResults, response: u64) {
        let BatchResults { staged, executed, tool_ms, intervals, writes, outputs, hits } = results;
        let indices: Vec<usize> = (0..calls.len()).filter(|i| executed[*i] && staged[*i].is_some()).collect();
        classify_error_results(calls, staged, outputs, &indices);
        self.keep_new_native_definitions(staged, &indices);
        self.offload_results(calls, staged, hits, &indices, response).await;
        self.trace_and_cache(calls, staged, tool_ms, intervals, (&mut writes[..], &outputs[..], &hits[..]), indices).await;
    }

    /// A loading tool's native tool-search payload keeps only the definitions the transcript does not hold already.
    fn keep_new_native_definitions(&self, staged: &mut [Option<AgentMessage>], indices: &[usize]) {
        let mut definitions = None;
        for i in indices {
            if let Some(m) = staged[*i].as_mut()
                && let Some(native) = m.message.native_tool_search.take()
            {
                let definitions = definitions.get_or_insert_with(|| NativeDefinitions::held(self.messages.iter()));
                m.message.native_tool_search = definitions.take_new(native);
            }
        }
    }

    /// The per-tool and per-message offload of the executed bodies, then inline-image compaction. `response` is the
    /// model response the calls were of: the batch has moved on to the next by now.
    async fn offload_results(&self, calls: &[ToolCall], staged: &mut [Option<AgentMessage>], hits: &[Option<ReuseKind>], indices: &[usize], response: u64) {
        if let Some(store) = self.env.artifacts.clone() {
            let mut slots = Vec::new();
            let mut entries = Vec::new();
            for &i in indices {
                if hits[i].is_none()
                    && let Some(m) = staged[i].as_mut()
                {
                    slots.push(i);
                    entries.push(crate::offload::BatchEntry {
                        tool: crate::barriers::bare(&calls[i].name).to_owned(),
                        content: std::mem::replace(&mut m.message.content, Content::Text(String::new().into())),
                    });
                }
            }
            let before: Vec<usize> = entries.iter().map(|entry| crate::offload::inline_len(&entry.content)).collect();
            crate::offload::offload_batch(store.as_ref(), &mut entries).await;
            let cut: Vec<String> = slots
                .iter()
                .zip(entries.iter().zip(&before))
                .filter(|(_, (entry, before))| crate::offload::inline_len(&entry.content) != **before)
                .map(|(i, _)| calls[*i].id.clone())
                .collect();
            if !self.outside
                && !cut.is_empty()
                && let Some(reuse) = &self.env.reuse
            {
                reuse.results_cut(response, &cut);
            }
            for (i, entry) in slots.into_iter().zip(entries) {
                if let Some(m) = staged[i].as_mut() {
                    m.message.content = entry.content;
                }
            }
        }
        if let Some(images) = self.env.images.clone() {
            for i in indices {
                if let Some(m) = staged[*i].as_mut() {
                    let body = std::mem::replace(&mut m.message.content, Content::Text(String::new().into()));
                    let largest = self.largest_capture(&calls[*i]);
                    m.message.content = crate::offload::compact_owned_images(images.as_ref(), body, largest).await;
                }
            }
        }
    }

    /// The size the picture `call` captured of a page is kept at: the largest the run's model reads, the box every model takes where
    /// nobody states one. Any other tool's picture is no capture: `read` holds its own to that box, and one of the computer tool
    /// keeps its size, so that a point in it stays where it is.
    fn largest_capture(&self, call: &ToolCall) -> Option<mixdog_imaging::Profile> {
        let captures = matches!(crate::limits::unwrap_tool_call(&call.name, &call.arguments).0, "browser" | "browser_devtools" | "visualize");
        let largest = mixdog_core_api::domain::ext::ImageProfile::largest(self.provider.id().as_str(), &self.model);
        captures.then(|| largest.map_or(mixdog_imaging::Profile::Anthropic, |largest| mixdog_imaging::Profile::from_name(largest.name())))
    }

    /// Per call in call order: the call's trace rows (and, for an error call, its failure row) on the
    /// result the transcript holds, then a normal call's reusable body to the cache.
    async fn trace_and_cache(
        &mut self,
        calls: &[ToolCall],
        staged: &[Option<AgentMessage>],
        tool_ms: &[i64],
        intervals: &mut [Vec<(i64, i64)>],
        cache: CacheRefs<'_>,
        indices: Vec<usize>,
    ) {
        let (writes, outputs, hits) = cache;
        let mut pending_stores: Vec<(Box<dyn ReuseWrite>, &str, &ToolOutput)> = Vec::new();
        for i in indices {
            let Some(m) = &staged[i] else {
                continue;
            };
            let error = m.tool_kind == Some(ToolKind::Error);
            if error && !pending_stores.is_empty() {
                futures::future::join_all(pending_stores.drain(..).map(|(write, text, output)| write.store(text, output))).await;
            }
            let hit = hits[i];
            if let Some(log) = &self.env.failures {
                log.tool(crate::env::TracedCall {
                    iteration: self.iterations,
                    tool_call_id: calls[i].id.clone(),
                    tool_name: calls[i].name.clone(),
                    tool_kind: trace_tool_kind(&self.tools, &calls[i].name),
                    tool_ms: tool_ms[i],
                    tool_args: if hit.is_some() { serde_json::Value::Null } else { calls[i].arguments.clone() },
                    model: self.model.clone(),
                    result_kind: match (hit, m.tool_kind) {
                        (_, Some(ToolKind::Error)) => "error",
                        (Some(ReuseKind::Read), _) => "cache-hit",
                        (Some(ReuseKind::Scoped), _) => "scoped-cache-hit",
                        (_, Some(ToolKind::Skipped)) => "skipped",
                        _ => "normal",
                    },
                    result: if hit.is_some() { serde_json::Value::Null } else { trace_result(&m.message.content) },
                    result_text: if hit.is_some() { String::new() } else { trace_text(&m.message.content) },
                    timing: m.tool_timing,
                    execution_intervals: std::mem::take(&mut intervals[i]),
                    result_telemetry: output_meta(outputs[i].as_ref(), "resultTelemetry"),
                    local_search: output_meta(outputs[i].as_ref(), "localSearchTelemetry"),
                });
            }
            if !error
                && let Content::Text(text) = &m.message.content
                && !crate::offload::is_offloaded(text)
                && let (Some(write), Some(output)) = (writes[i].take(), &outputs[i])
            {
                pending_stores.push((write, text.as_str(), output));
            }
        }
        if !pending_stores.is_empty() {
            futures::future::join_all(pending_stores.into_iter().map(|(write, text, output)| write.store(text, output))).await;
        }
    }
}

/// A call that returned text reading as an error (the delegated-agent, skill and MCP tools answer
/// `Error: …` instead of failing) is an error call, unless the tool's own `explicit_success` says
/// otherwise; only a text return is read, a structured one is normal. The kind is set on the message
/// before anything rewrites it, so the request this turn sends and the one the next turn rebuilds from
/// the transcript are the same message.
fn classify_error_results(calls: &[ToolCall], staged: &mut [Option<AgentMessage>], outputs: &[Option<ToolOutput>], indices: &[usize]) {
    for i in indices {
        let explicit_success = outputs[*i].as_ref().is_some_and(|o| o.explicit_success);
        if let Some(m) = staged[*i].as_mut()
            && m.tool_kind == Some(ToolKind::Normal)
            && let Content::Text(text) = &m.message.content
            && !explicit_success
            && crate::result_kind::classify_result_kind(text, &calls[*i].name) == crate::result_kind::ResultKind::Error
        {
            m.tool_kind = Some(ToolKind::Error);
            m.message.is_error = true;
        }
    }
}

/// The text a failure row is cut from: a text as it is, a structured result's text parts joined by
/// newlines, its images and other parts left out.
fn trace_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                mixdog_core_api::domain::provider::ContentPart::Text(text, _) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// The result the trace is given: a text as a string, a structured result as its text parts (`{type, text}`).
fn trace_result(content: &Content) -> serde_json::Value {
    match content {
        Content::Text(text) => serde_json::Value::String(text.to_string()),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                mixdog_core_api::domain::provider::ContentPart::Text(text, _) => Some(serde_json::json!({ "type": "text", "text": text })),
                _ => None,
            })
            .collect(),
    }
}

/// What a call that settled before the stop tells the host: the model-visible text and the diff of its card; `error` only when
/// the call threw (the executor's `Err`). A thrown call's text is its `message_for_model`, which already
/// reads `Error: <message>`, so nothing is prefixed here. A tool that returned an error outcome, or a
/// gate denial the executor returns as text (`Executed.returned`), is not a thrown call.
pub(crate) fn early_result(call_id: &str, result: &Executed) -> AgentMessage {
    if result.failed && !result.returned {
        let mut early = AgentMessage::tool_text(call_id, result.message.text(), ToolKind::Error);
        early.tool_timing = result.message.tool_timing;
        return early;
    }
    let mut early = AgentMessage::tool_text(call_id, result.message.text(), ToolKind::Normal);
    early.tool_kind = None;
    early.message.native_tool_search.clone_from(&result.message.message.native_tool_search);
    early.tool_timing = result.message.tool_timing;
    early.ui_diff.clone_from(&result.message.ui_diff);
    early
}

#[cfg(test)]
mod early_tests {
    use super::*;

    #[test]
    fn a_reworded_description_leaves_a_command_the_same_call_for_the_repeat_guards() {
        for name in ["shell", "Bash", "Shell", "run", "RunCommand", "terminal", "run_terminal_cmd"] {
            let keys = |arguments: serde_json::Value| {
                guard_keys(&ToolCall { id: "c".into(), name: name.into(), arguments, native_type: None }, std::path::Path::new("/w"))
            };
            let plain = keys(serde_json::json!({ "command": "npm test" }));
            assert_eq!(keys(serde_json::json!({ "command": "npm test", "description": "Run the tests" })), plain, "{name}");
            assert_ne!(keys(serde_json::json!({ "command": "npm run build", "description": "Run the tests" })), plain, "{name}");
        }
    }

    #[test]
    fn edits_by_lines_of_one_view_form_no_occurrence_group() {
        let call = |id: &str, arguments: serde_json::Value| ToolCall { id: id.into(), name: "edit".into(), arguments, native_type: None };
        let by_lines =
            |id: &str, text: &str| call(id, serde_json::json!({ "file_path": "a.txt", "view": "ab12", "edits": [{ "lines": [3, 3], "text": text }] }));
        let calls = [by_lines("l1", "x"), by_lines("l2", "y")];
        assert!(edit_groups(&calls).is_empty());
        assert!(calls.iter().all(|c| edit_key(c).is_none()));
        let by_text = |id: &str, new: &str| call(id, serde_json::json!({ "file_path": "a.txt", "old_string": "o", "new_string": new }));
        let mixed = [by_lines("l1", "x"), by_text("t1", "p"), by_text("t2", "q")];
        let groups = edit_groups(&mixed);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[&edit_key(&mixed[1]).unwrap()].lock().unwrap().total, 2, "the range edit is no member");
    }
}
