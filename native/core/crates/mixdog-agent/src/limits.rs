//! A turn's caps: tool calls, a wrap-up time and tool-calling rounds. A call
//! past a cap, or one made after the wrap-up time, is answered without
//! running. Once a cap is reached the model is told once to reply, and every
//! later request of the turn forbids tool use. A response that still calls
//! tools after that ends the turn with no reply.

use std::sync::Arc;
use std::sync::Mutex;

use crate::env::NoticePayload;
use crate::message::AgentMessage;
use crate::message::Source;
use crate::message::ToolKind;

const NOTICE: &str = "[mixdog-runtime] This turn has reached its tool-call or time limit: no further tool call runs. Reply now with your final answer from what you already have.";
const REFUSAL: &str = "[turn-limit] This turn has reached its tool-call or time limit; this call was not run. Reply now without tools.";

/// Maximum `max_tokens` output-limit recovery continuations within a single turn.
pub const MAX_OUTPUT_RECOVERY_LIMIT: u32 = 3;
/// Maximum Stop-hook continuations within a single turn.
pub const STOP_CONTINUATION_LIMIT: u32 = 8;
/// Default heartbeat turn tool-call ceiling.
pub const HEARTBEAT_MAX_TOOL_CALLS: u64 = 8;
/// Default heartbeat turn wrap-up window (ms).
pub const HEARTBEAT_WRAP_UP_MS: i64 = 60_000;
/// Maximum automatic compactions in a row within one logical turn, each due within
/// [`RAPID_REFILL_ROUNDS`] of the one before it with no progress (a succeeded file-changing tool
/// call or assistant text delivered to the user) between them: the first, and three refills.
pub const DEFAULT_MAX_NO_PROGRESS_COMPACTIONS: u32 = 4;
/// A compaction due again after this many tool rounds follows ordinary use of the context, not a
/// context that fills up as soon as it is compacted.
pub const RAPID_REFILL_ROUNDS: u32 = 3;

pub const MAX_OUTPUT_RESUME_PROMPT: &str = "[mixdog-runtime] Output token limit hit. Resume directly — no apology, no recap. Pick up exactly where you left off, and break the remaining work into smaller pieces.";
pub const REFUSAL_RECOVERY_PROMPT: &str = "[mixdog-runtime] The previous completion was refused by the provider safety classifier (stopReason=refusal). Do not repeat it. Complete your assigned output within policy by omitting or reframing disallowed content; if no compliant output is possible, briefly state the refusal.";
pub const COMPACTION_LIMIT_MODEL_NOTICE: &str = "[mixdog-runtime] Automatic compaction is off for the rest of this turn because the context filled up again right after each of several compactions in a row. Do not explore further — reply now with what you have: your findings, current state, and what remains.";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TurnLimits {
    pub max_tool_calls: Option<u64>,
    /// Epoch milliseconds.
    pub wrap_up_at_ms: Option<i64>,
    pub max_tool_rounds: Option<u64>,
}

impl TurnLimits {
    pub fn heartbeat(now_ms: i64) -> Self {
        Self { max_tool_calls: Some(HEARTBEAT_MAX_TOOL_CALLS), wrap_up_at_ms: Some(now_ms + HEARTBEAT_WRAP_UP_MS), max_tool_rounds: None }
    }
}

/// One-shot user notice emitted when [`CompactionGuard`] stops automatic compaction for the turn.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompactionStopNotice {
    pub count: u32,
    pub limit: u32,
}

impl CompactionStopNotice {
    pub fn user_message(self) -> String {
        format!("Automatic compaction ran {} times in quick succession without an edit or reply and is off for the rest of this turn.", self.limit)
    }

    pub fn notice_payload(self) -> NoticePayload {
        NoticePayload::new("compaction-limit-reached")
            .param("reason", "no_progress")
            .param("count", self.count.to_string())
            .param("limit", self.limit.to_string())
    }
}

/// Whether a tool invocation's arguments request a dry run that validates without writing.
pub fn is_dry_run_args(args: &serde_json::Value) -> bool {
    args.get("dry_run").and_then(serde_json::Value::as_bool) == Some(true) || args.get("dryRun").and_then(serde_json::Value::as_bool) == Some(true)
}

pub(crate) fn unwrap_tool_call<'a>(name: &'a str, args: &'a serde_json::Value) -> (&'a str, &'a serde_json::Value) {
    let bare = name.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(name);
    if bare == "call_tool"
        && let Some(inner) = args.get("name").and_then(serde_json::Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty())
    {
        (inner.strip_prefix("mcp__plugin_mixdog_mixdog__").unwrap_or(inner), args.get("arguments").unwrap_or(&serde_json::Value::Null))
    } else {
        (bare, args)
    }
}

/// Whether a succeeded Mixdog tool call (after unwrapping MCP prefix and `call_tool`) is a file-changing edit.
/// Excludes dry runs (`dry_run: true`, `tidy fix` without `apply: true`) and never guesses shell mutations.
pub fn is_file_changing_tool_call(name: &str, args: &serde_json::Value) -> bool {
    let (target, target_args) = unwrap_tool_call(name, args);
    if is_dry_run_args(target_args) {
        return false;
    }
    match target.to_ascii_lowercase().as_str() {
        "edit" | "write" | "apply_patch" | "strreplace" | "str_replace" | "str_replace_editor" | "search_replace" => true,
        "office" => target_args
            .get("action")
            .and_then(serde_json::Value::as_str)
            .map(str::to_ascii_lowercase)
            .is_some_and(|action| mixdog_tools::orch::office::writes(&action, target_args)),
        "tidy" => {
            target_args.get("action").and_then(serde_json::Value::as_str).is_some_and(|action| action.eq_ignore_ascii_case("fix"))
                && target_args.get("apply") == Some(&serde_json::Value::Bool(true))
        }
        _ => false,
    }
}

fn is_no_change_patch_result(target: &str, result_text: &str) -> bool {
    if !target.eq_ignore_ascii_case("apply_patch") {
        return false;
    }
    let mut lines = result_text.lines().map(str::trim).filter(|line| !line.is_empty());
    let Some(count) = lines
        .next()
        .and_then(|first| first.strip_prefix("apply_patch: applied ").or_else(|| first.strip_prefix("apply_patch: validated ")))
        .and_then(|rest| rest.strip_suffix(" section(s)"))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|&n| n > 0)
    else {
        return false;
    };
    lines.take(count).filter(|line| line.starts_with("(no changes) ")).count() == count
}

/// Whether a succeeded Mixdog tool call represents a committed file edit: excludes dry runs and
/// known no-change outcomes, prefers an existing committed-change signal (`ui_diff`) over the
/// tool's ability to write, and falls back to [`is_file_changing_tool_call`] for tools or
/// environments without a card diff.
pub fn is_committed_file_edit(name: &str, args: &serde_json::Value, ui_diff: Option<&str>, result_text: Option<&str>) -> bool {
    let (target, target_args) = unwrap_tool_call(name, args);
    if is_dry_run_args(target_args) {
        return false;
    }
    if ui_diff.is_some_and(|diff| !diff.trim().is_empty()) {
        return true;
    }
    if result_text.is_some_and(|text| is_no_change_patch_result(target, text)) {
        return false;
    }
    is_file_changing_tool_call(name, args)
}

#[derive(Debug)]
struct CompactionGuardState {
    limit: u32,
    consecutive_no_progress: u32,
    rounds_since_compaction: u32,
    stopped: bool,
    notice_emitted: bool,
    model_notice_emitted: bool,
}

/// Shared logical-turn guard that stops automatic compaction for the rest of a turn once
/// automatic compactions repeat `limit` times (default [`DEFAULT_MAX_NO_PROGRESS_COMPACTIONS`]),
/// each within [`RAPID_REFILL_ROUNDS`] of the last and with no intervening progress. Work that only
/// reads compacts as often as it needs while each compaction lasts that many rounds.
///
/// A round is one model response on a native route. An outside agent does not tell its responses
/// apart, so there it is a report of its context, or, from an agent that makes none, a tool call
/// after new output.
///
/// Progress resets the consecutive streak while the guard has not tripped and is defined as:
/// - **Committed edit:** a succeeded file-changing tool call that actually writes (prefers a
///   committed-change signal such as a non-empty `ui_diff` / card diff; excludes dry runs, failed
///   or skipped calls, and shell commands).
/// - **Standalone answer:** non-blank assistant text actually retained or delivered to the user
///   and not attached to tool calls (includes kept retry partials and trailing standalone text
///   committed on an ACP rollover; excludes tool-call preambles/narration, reasoning, runtime
///   notices, safety/account refusals, and retracted drafts).
///
/// One guard instance is shared across the entire logical turn, including native <-> outside route
/// handoffs. Once tripped, `stopped` latches for the remainder of the turn and emits at most one
/// `"compaction-limit-reached"` notice; the guard touches automatic compaction only (never tools,
/// completion reminders, Stop hooks, or manual `/compact`). Cache-only cold passes below the
/// ordinary compaction trigger do not increment the streak, though a stopped guard still switches
/// them off.
#[derive(Clone, Debug)]
pub struct CompactionGuard {
    state: Arc<Mutex<CompactionGuardState>>,
}

impl Default for CompactionGuard {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS)
    }
}

impl CompactionGuard {
    pub fn new(limit: u32) -> Self {
        Self {
            state: Arc::new(Mutex::new(CompactionGuardState {
                limit,
                consecutive_no_progress: 0,
                rounds_since_compaction: 0,
                stopped: false,
                notice_emitted: false,
                model_notice_emitted: false,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CompactionGuardState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn is_stopped(&self) -> bool {
        self.lock().stopped
    }

    pub fn consecutive_no_progress(&self) -> u32 {
        self.lock().consecutive_no_progress
    }

    /// Charges one automatic compaction pass or rollover. Latches stopped once the run of
    /// no-progress compactions in quick succession reaches `limit`.
    pub fn record_compaction(&self) -> bool {
        let mut state = self.lock();
        if state.stopped {
            return true;
        }
        if state.rounds_since_compaction >= RAPID_REFILL_ROUNDS {
            state.consecutive_no_progress = 0;
        }
        state.rounds_since_compaction = 0;
        state.consecutive_no_progress = state.consecutive_no_progress.saturating_add(1);
        if state.limit > 0 && state.consecutive_no_progress >= state.limit {
            state.stopped = true;
        }
        state.stopped
    }

    pub fn record_round(&self) {
        let mut state = self.lock();
        state.rounds_since_compaction = state.rounds_since_compaction.saturating_add(1);
    }

    /// Resets the consecutive no-progress compaction streak after a succeeded edit or delivered
    /// assistant answer. Once stopped, automatic compaction stays off for the rest of the turn.
    pub fn record_progress(&self) {
        let mut state = self.lock();
        if !state.stopped {
            state.consecutive_no_progress = 0;
        }
    }

    /// Returns the stop notice at most once per logical turn once the guard has tripped.
    pub fn take_stop_notice(&self) -> Option<CompactionStopNotice> {
        let mut state = self.lock();
        if !state.stopped || state.notice_emitted {
            return None;
        }
        state.notice_emitted = true;
        Some(CompactionStopNotice { count: state.consecutive_no_progress, limit: state.limit })
    }

    /// Returns the one-shot advisory instruction for the model at most once per logical turn once
    /// the guard has tripped. Consume only when a model request or prompt is actually being sent.
    pub fn take_model_notice(&self) -> Option<&'static str> {
        let mut state = self.lock();
        if !state.stopped || state.model_notice_emitted {
            return None;
        }
        state.model_notice_emitted = true;
        Some(COMPACTION_LIMIT_MODEL_NOTICE)
    }

    /// Re-arms the one-shot model instruction if a route consumed it for a round that failed
    /// before producing output and handed off to another route.
    pub fn restore_model_notice(&self) {
        let mut state = self.lock();
        if state.stopped {
            state.model_notice_emitted = false;
        }
    }
}

/// How many calls of the next batch may run.
pub fn calls_allowed(limits: Option<&TurnLimits>, noticed: bool, tool_calls_total: u64, now_ms: i64) -> u64 {
    let Some(limits) = limits else {
        return u64::MAX;
    };
    if noticed || limits.wrap_up_at_ms.is_some_and(|at| now_ms >= at) {
        return 0;
    }
    match limits.max_tool_calls {
        Some(max) => max.saturating_sub(tool_calls_total),
        None => u64::MAX,
    }
}

/// The answer to a call a cap kept from running.
pub fn refusal(call_id: &str) -> AgentMessage {
    AgentMessage::tool_text(call_id, REFUSAL, ToolKind::Error)
}

/// After a tool batch, once a cap is reached: the one-time notice. `None`
/// while the turn is within its caps.
pub fn notice_if_reached(limits: Option<&TurnLimits>, tool_calls_total: u64, iterations: u64, now_ms: i64) -> Option<AgentMessage> {
    let limits = limits?;
    let within_calls = limits.max_tool_calls.is_none_or(|max| tool_calls_total < max);
    let within_time = limits.wrap_up_at_ms.is_none_or(|at| now_ms < at);
    let within_rounds = limits.max_tool_rounds.is_none_or(|max| iterations < max);
    if within_calls && within_time && within_rounds {
        return None;
    }
    Some(AgentMessage::sourced(Source::TurnLimit, NOTICE))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_answer_calls_unrun_and_notice_once_reached() {
        let limits = TurnLimits { max_tool_calls: Some(3), ..TurnLimits::default() };
        assert_eq!(calls_allowed(Some(&limits), false, 1, 0), 2);
        assert_eq!(calls_allowed(Some(&limits), true, 1, 0), 0);
        assert_eq!(calls_allowed(None, false, 9, 0), u64::MAX);
        assert!(notice_if_reached(Some(&limits), 2, 1, 0).is_none());
        let notice = notice_if_reached(Some(&limits), 3, 1, 0).unwrap();
        assert_eq!(notice.source, Some(Source::TurnLimit));
        let timed = TurnLimits { wrap_up_at_ms: Some(10), ..TurnLimits::default() };
        assert_eq!(calls_allowed(Some(&timed), false, 0, 10), 0);
    }

    #[test]
    fn compaction_guard_trips_at_no_progress_limit_latches_and_emits_notice_once() {
        let guard = CompactionGuard::default();
        for expected in 1..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
            assert!(!guard.record_compaction());
            assert!(!guard.is_stopped());
            assert_eq!(guard.consecutive_no_progress(), expected);
            assert_eq!(guard.take_stop_notice(), None);
            assert_eq!(guard.take_model_notice(), None);
        }
        assert!(guard.record_compaction());
        assert!(guard.is_stopped());
        guard.record_progress();
        assert!(guard.is_stopped(), "once tripped, compaction stays off for the rest of the turn");

        let notice = guard.take_stop_notice().expect("stop notice fires once");
        assert_eq!(notice, CompactionStopNotice { count: DEFAULT_MAX_NO_PROGRESS_COMPACTIONS, limit: DEFAULT_MAX_NO_PROGRESS_COMPACTIONS });
        let payload = notice.notice_payload();
        assert_eq!(payload.code, "compaction-limit-reached");
        assert_eq!(payload.params.get("reason").map(String::as_str), Some("no_progress"));
        assert_eq!(payload.params.get("count").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
        assert_eq!(payload.params.get("limit").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
        assert_eq!(guard.take_stop_notice(), None, "stop notice fires at most once");
        assert_eq!(guard.take_model_notice(), Some(COMPACTION_LIMIT_MODEL_NOTICE), "model notice fires once");
        assert_eq!(guard.take_model_notice(), None, "model notice fires at most once");
        guard.restore_model_notice();
        assert_eq!(guard.take_model_notice(), Some(COMPACTION_LIMIT_MODEL_NOTICE), "restore re-arms one-shot model notice");
        assert_eq!(guard.take_model_notice(), None);
    }

    #[test]
    fn compaction_guard_resets_streak_on_progress_before_limit() {
        let guard = CompactionGuard::new(3);
        for _ in 0..8 {
            assert!(!guard.record_compaction());
            assert!(!guard.record_compaction());
            assert_eq!(guard.consecutive_no_progress(), 2);
            guard.record_progress();
            assert_eq!(guard.consecutive_no_progress(), 0);
            assert!(!guard.is_stopped());
        }
        assert_eq!(guard.take_stop_notice(), None);
    }

    #[test]
    fn compaction_guard_restarts_streak_only_after_enough_rounds() {
        let guard = CompactionGuard::default();
        for _ in 0..10 {
            assert!(!guard.record_compaction());
            assert_eq!(guard.consecutive_no_progress(), 1);
            for _ in 0..RAPID_REFILL_ROUNDS {
                guard.record_round();
            }
        }
        for expected in 1..DEFAULT_MAX_NO_PROGRESS_COMPACTIONS {
            assert!(!guard.record_compaction());
            assert_eq!(guard.consecutive_no_progress(), expected);
            for _ in 1..RAPID_REFILL_ROUNDS {
                guard.record_round();
            }
        }
        assert!(guard.record_compaction(), "a context that refills within the limit every time must trip the guard");
    }

    #[test]
    fn is_file_changing_tool_call_classifies_edits_and_ignores_reads() {
        use serde_json::json;

        assert!(is_file_changing_tool_call("edit", &json!({})));
        assert!(is_file_changing_tool_call("write", &json!({})));
        assert!(is_file_changing_tool_call("apply_patch", &json!({})));
        assert!(is_file_changing_tool_call("mcp__plugin_mixdog_mixdog__edit", &json!({})));
        assert!(is_file_changing_tool_call("call_tool", &json!({ "name": "office", "arguments": { "action": "save" } })));
        assert!(is_file_changing_tool_call("tidy", &json!({ "action": "fix", "apply": true })));

        assert!(!is_file_changing_tool_call("read", &json!({})));
        assert!(!is_file_changing_tool_call("grep", &json!({})));
        assert!(!is_file_changing_tool_call("shell", &json!({ "command": "echo hi" })));
        assert!(!is_file_changing_tool_call("office", &json!({ "action": "get" })));
        assert!(!is_file_changing_tool_call("tidy", &json!({ "action": "fix", "apply": false })));
        assert!(!is_file_changing_tool_call("tidy", &json!({ "action": "check" })));
    }

    #[test]
    fn dry_run_edit_does_not_count_as_progress_while_committed_diff_does() {
        use serde_json::json;

        assert!(!is_file_changing_tool_call("apply_patch", &json!({ "patch": "*** Begin Patch", "dry_run": true })));
        assert!(!is_file_changing_tool_call("apply_patch", &json!({ "patch": "*** Begin Patch", "dryRun": true })));
        assert!(!is_file_changing_tool_call("call_tool", &json!({ "name": "apply_patch", "arguments": { "patch": "*** Begin Patch", "dry_run": true } })));
        assert!(!is_committed_file_edit("apply_patch", &json!({ "dry_run": true }), Some("@@ -1 +1 @@\n-a\n+b"), None));
        assert!(!is_committed_file_edit("shell", &json!({ "command": "echo hi > a.txt" }), None, None));

        assert!(!is_committed_file_edit(
            "apply_patch",
            &json!({ "patch": "*** Begin Patch", "dry_run": false }),
            None,
            Some("apply_patch: applied 2 section(s)\n(no changes) a.txt\n(no changes) b.txt"),
        ));
        assert!(!is_committed_file_edit(
            "call_tool",
            &json!({ "name": "apply_patch", "arguments": { "patch": "*** Begin Patch" } }),
            None,
            Some("apply_patch: applied 1 section(s)\n(no changes) a.txt\n[apply_patch] warning"),
        ));
        assert!(is_committed_file_edit(
            "apply_patch",
            &json!({ "patch": "*** Begin Patch", "dry_run": false }),
            None,
            Some("apply_patch: applied 2 section(s)\n(no changes) a.txt\n  OK b.txt (+1/-1)"),
        ));
        assert!(is_committed_file_edit("apply_patch", &json!({ "patch": "*** Begin Patch", "dry_run": false }), None, None));
        assert!(is_committed_file_edit("custom_writer", &json!({}), Some("@@ -1 +1 @@\n-a\n+b"), None));
        assert!(!is_committed_file_edit("custom_writer", &json!({}), Some("   "), None));
    }
}
