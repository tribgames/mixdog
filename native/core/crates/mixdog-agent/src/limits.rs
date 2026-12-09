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
/// Default tool-call safety ceiling for delegated subagent turns when no explicit limit is configured.
pub const DELEGATED_AGENT_MAX_TOOL_CALLS: u64 = 200;
/// Non-resetting ceiling on automatic compaction/rollover cycles in one logical turn.
pub const DEFAULT_MAX_TURN_COMPACTIONS: u32 = 5;
/// Circuit breaker on consecutive compaction failures or no-change passes.
pub const DEFAULT_MAX_CONSECUTIVE_COMPACTION_FAILURES: u32 = 3;
/// Circuit breaker on consecutive compaction cycles that did not free usable headroom.
pub const DEFAULT_MAX_CONSECUTIVE_INEFFECTIVE_COMPACTIONS: u32 = 2;

pub const MAX_OUTPUT_RESUME_PROMPT: &str = "[mixdog-runtime] Output token limit hit. Resume directly — no apology, no recap. Pick up exactly where you left off, and break the remaining work into smaller pieces.";
pub const REFUSAL_RECOVERY_PROMPT: &str = "[mixdog-runtime] The previous completion was refused by the provider safety classifier (stopReason=refusal). Do not repeat it. Complete your assigned output within policy by omitting or reframing disallowed content; if no compliant output is possible, briefly state the refusal.";
pub const COMPACTION_EXHAUSTED_NOTICE: &str = "[mixdog-runtime] Automatic compaction reached its per-turn safety limit and is disabled for the rest of this turn. Finish and reply now from what you already have, or report what remains open.";

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct TurnLimits {
    pub max_tool_calls: Option<u64>,
    /// Epoch milliseconds.
    pub wrap_up_at_ms: Option<i64>,
    pub max_tool_rounds: Option<u64>,
}

impl TurnLimits {
    pub fn heartbeat(now_ms: i64) -> Self {
        Self {
            max_tool_calls: Some(HEARTBEAT_MAX_TOOL_CALLS),
            wrap_up_at_ms: Some(now_ms + HEARTBEAT_WRAP_UP_MS),
            max_tool_rounds: None,
        }
    }

    pub fn delegated_default() -> Self {
        Self { max_tool_calls: Some(DELEGATED_AGENT_MAX_TOOL_CALLS), wrap_up_at_ms: None, max_tool_rounds: None }
    }
}

/// Logical-turn safety budget for automatic compaction and rollover recovery.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompactionBudget {
    pub max_cycles_per_turn: u32,
    pub max_consecutive_failures: u32,
    pub max_consecutive_ineffective: u32,
}

impl Default for CompactionBudget {
    fn default() -> Self {
        Self {
            max_cycles_per_turn: DEFAULT_MAX_TURN_COMPACTIONS,
            max_consecutive_failures: DEFAULT_MAX_CONSECUTIVE_COMPACTION_FAILURES,
            max_consecutive_ineffective: DEFAULT_MAX_CONSECUTIVE_INEFFECTIVE_COMPACTIONS,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CompactionBlockReason {
    TurnCycleLimit { cycles: u32, limit: u32 },
    ConsecutiveFailures { failures: u32, limit: u32 },
    ConsecutiveIneffective { ineffective: u32, limit: u32 },
}

impl CompactionBlockReason {
    pub fn code_reason(self) -> &'static str {
        match self {
            Self::TurnCycleLimit { .. } => "cycle_limit",
            Self::ConsecutiveFailures { .. } => "consecutive_failures",
            Self::ConsecutiveIneffective { .. } => "consecutive_ineffective",
        }
    }

    pub fn user_message(self) -> String {
        match self {
            Self::TurnCycleLimit { limit, .. } => {
                format!("Automatic compaction reached its per-turn limit ({limit} cycles) and is paused for the rest of this turn.")
            }
            Self::ConsecutiveFailures { limit, .. } => {
                format!("Automatic compaction failed {limit} times in a row and is paused for the rest of this turn.")
            }
            Self::ConsecutiveIneffective { limit, .. } => {
                format!("Automatic compaction did not free usable context room {limit} times in a row and is paused for the rest of this turn.")
            }
        }
    }

    pub fn notice_payload(self) -> NoticePayload {
        let (count, limit) = match self {
            Self::TurnCycleLimit { cycles, limit } => (cycles, limit),
            Self::ConsecutiveFailures { failures, limit } => (failures, limit),
            Self::ConsecutiveIneffective { ineffective, limit } => (ineffective, limit),
        };
        NoticePayload::new("compaction-limit-reached")
            .param("reason", self.code_reason())
            .param("count", count.to_string())
            .param("limit", limit.to_string())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompactionGuardSnapshot {
    pub cycles: u32,
    pub consecutive_failures: u32,
    pub consecutive_ineffective: u32,
    pub blocked: Option<CompactionBlockReason>,
}

#[derive(Debug)]
struct CompactionGuardState {
    budget: CompactionBudget,
    cycles: u32,
    consecutive_failures: u32,
    consecutive_ineffective: u32,
    pending_rollover_check: bool,
    notice_emitted: bool,
}

impl CompactionGuardState {
    fn block_reason(&self) -> Option<CompactionBlockReason> {
        if self.budget.max_cycles_per_turn > 0 && self.cycles >= self.budget.max_cycles_per_turn {
            return Some(CompactionBlockReason::TurnCycleLimit { cycles: self.cycles, limit: self.budget.max_cycles_per_turn });
        }
        if self.budget.max_consecutive_failures > 0 && self.consecutive_failures >= self.budget.max_consecutive_failures {
            return Some(CompactionBlockReason::ConsecutiveFailures {
                failures: self.consecutive_failures,
                limit: self.budget.max_consecutive_failures,
            });
        }
        if self.budget.max_consecutive_ineffective > 0 && self.consecutive_ineffective >= self.budget.max_consecutive_ineffective {
            return Some(CompactionBlockReason::ConsecutiveIneffective {
                ineffective: self.consecutive_ineffective,
                limit: self.budget.max_consecutive_ineffective,
            });
        }
        None
    }
}

/// Shared logical-turn compaction/rollover circuit breaker used across native requests,
/// ACP rollover segments, and outer continuation rounds.
#[derive(Clone, Debug)]
pub struct CompactionGuard {
    state: Arc<Mutex<CompactionGuardState>>,
}

impl Default for CompactionGuard {
    fn default() -> Self {
        Self::new(CompactionBudget::default())
    }
}

impl CompactionGuard {
    pub fn new(budget: CompactionBudget) -> Self {
        Self {
            state: Arc::new(Mutex::new(CompactionGuardState {
                budget,
                cycles: 0,
                consecutive_failures: 0,
                consecutive_ineffective: 0,
                pending_rollover_check: false,
                notice_emitted: false,
            })),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, CompactionGuardState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn block_reason(&self) -> Option<CompactionBlockReason> {
        self.lock().block_reason()
    }

    pub fn is_exhausted(&self) -> bool {
        self.block_reason().is_some()
    }

    /// Charges one automatic compaction or rollover cycle. Never resets within the logical turn.
    pub fn record_cycle(&self) -> Option<CompactionBlockReason> {
        let mut state = self.lock();
        state.cycles = state.cycles.saturating_add(1);
        state.block_reason()
    }

    /// Marks a cycle as having freed usable context headroom; clears consecutive failure/ineffective streaks
    /// while preserving the non-resetting turn cycle count.
    pub fn record_effective(&self) {
        let mut state = self.lock();
        state.consecutive_failures = 0;
        state.consecutive_ineffective = 0;
    }

    pub fn record_ineffective(&self) -> Option<CompactionBlockReason> {
        let mut state = self.lock();
        state.consecutive_ineffective = state.consecutive_ineffective.saturating_add(1);
        state.block_reason()
    }

    pub fn record_failure(&self) -> Option<CompactionBlockReason> {
        let mut state = self.lock();
        state.consecutive_failures = state.consecutive_failures.saturating_add(1);
        state.block_reason()
    }

    /// Arms a one-shot post-rollover headroom check for the next fresh session's first live usage report.
    pub fn begin_rollover_check(&self) {
        self.lock().pending_rollover_check = true;
    }

    /// Consumes the armed post-rollover headroom check once; subsequent calls for the same session are no-ops.
    pub fn finish_rollover_check(&self, effective: bool) -> Option<CompactionBlockReason> {
        let mut state = self.lock();
        if !state.pending_rollover_check {
            return None;
        }
        state.pending_rollover_check = false;
        if effective {
            state.consecutive_failures = 0;
            state.consecutive_ineffective = 0;
            None
        } else {
            state.consecutive_ineffective = state.consecutive_ineffective.saturating_add(1);
            state.block_reason()
        }
    }

    /// Returns the exhaustion reason at most once per logical turn so hosts emit one user notice.
    pub fn take_exhaustion_notice(&self) -> Option<CompactionBlockReason> {
        let mut state = self.lock();
        if state.notice_emitted {
            return None;
        }
        let reason = state.block_reason()?;
        state.notice_emitted = true;
        Some(reason)
    }

    pub fn snapshot(&self) -> CompactionGuardSnapshot {
        let state = self.lock();
        CompactionGuardSnapshot {
            cycles: state.cycles,
            consecutive_failures: state.consecutive_failures,
            consecutive_ineffective: state.consecutive_ineffective,
            blocked: state.block_reason(),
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
    fn compaction_guard_cycle_limit_never_resets_on_effective_compaction() {
        let guard = CompactionGuard::new(CompactionBudget {
            max_cycles_per_turn: 3,
            max_consecutive_failures: 3,
            max_consecutive_ineffective: 2,
        });
        for _ in 0..2 {
            assert!(guard.record_cycle().is_none());
            guard.record_effective();
            assert!(!guard.is_exhausted());
        }
        assert_eq!(guard.record_cycle(), Some(CompactionBlockReason::TurnCycleLimit { cycles: 3, limit: 3 }));
        guard.record_effective();
        assert!(guard.is_exhausted(), "effective compaction must not reset turn cycle ceiling");
        assert_eq!(guard.take_exhaustion_notice(), Some(CompactionBlockReason::TurnCycleLimit { cycles: 3, limit: 3 }));
        assert_eq!(guard.take_exhaustion_notice(), None, "exhaustion notice fires once");
    }

    #[test]
    fn compaction_guard_breaks_on_consecutive_failures_and_ineffective_passes() {
        let failures = CompactionGuard::new(CompactionBudget {
            max_cycles_per_turn: 10,
            max_consecutive_failures: 3,
            max_consecutive_ineffective: 2,
        });
        assert!(failures.record_failure().is_none());
        assert!(failures.record_failure().is_none());
        failures.record_effective();
        assert!(failures.record_failure().is_none());
        assert!(failures.record_failure().is_none());
        assert_eq!(failures.record_failure(), Some(CompactionBlockReason::ConsecutiveFailures { failures: 3, limit: 3 }));

        let ineffective = CompactionGuard::new(CompactionBudget {
            max_cycles_per_turn: 10,
            max_consecutive_failures: 3,
            max_consecutive_ineffective: 2,
        });
        assert!(ineffective.record_ineffective().is_none());
        assert_eq!(ineffective.record_ineffective(), Some(CompactionBlockReason::ConsecutiveIneffective { ineffective: 2, limit: 2 }));

        let rollover = CompactionGuard::new(CompactionBudget {
            max_cycles_per_turn: 10,
            max_consecutive_failures: 3,
            max_consecutive_ineffective: 2,
        });
        rollover.begin_rollover_check();
        assert!(rollover.finish_rollover_check(false).is_none());
        assert!(rollover.finish_rollover_check(false).is_none(), "second call without new rollover must be a no-op");
        assert_eq!(rollover.snapshot().consecutive_ineffective, 1);
    }
}
