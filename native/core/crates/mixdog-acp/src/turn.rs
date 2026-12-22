//! One turn of an agent. A prompt's turn sends the prompt and shows what the agent streams back
//! until the agent closes the prompt. The turn of a reply the agent began on its own shows what
//! has arrived of it and ends: it waits on nothing, so a prompt queued behind it is never held.
//!
//! Every wait of a turn ends with the turn's cancel, the agent's exit or its pipe closing, and
//! every item a turn starts and every call it shows is settled however the turn ends.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::handed::Handed;
use mixdog_agent::handed::HandedCalls;
use mixdog_agent::handed::Judged;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::UsdTicks;
use mixdog_core_review::turn_review::line_diff::LineDiffer;
use mixdog_core_run::run_host::progress::RunProgress;
use mixdog_core_run::run_host::progress::StreamKind;
use mixdog_core_session::session::ItemCommit;
use mixdog_core_session::session::run::RunError;
use mixdog_core_session::session::run::new_item_id;
use mixdog_core_session::session::transcript_writer::TurnTranscript;
use mixdog_protocol::ApprovalRemember;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ItemId;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_rt::TaskClass;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::connection::Incoming;
use crate::connection::RpcError;
use crate::mcp::Handover;
use crate::mcp::ToolAsk;
use crate::notice;
use crate::rows;
use crate::rows::AgentTool;
use crate::rows::Picture;
use crate::runs::ShownImage;
use crate::session::AgentSession;
use crate::session::Background;
use crate::session::ContextUse;
use crate::surface::CallMark;
use crate::surface::TurnSurface;
use crate::surface::TurnUsage;

mod budget;
mod calls;
mod context;
mod finish;
mod handed;
mod launch;
mod permission;
mod pictures;
mod progress;
mod run_loop;
mod stream;
#[cfg(test)]
mod tests;

pub(crate) use self::budget::*;
#[cfg(test)]
use self::calls::*;
pub use self::context::*;
pub use self::finish::*;
pub(crate) use self::launch::*;
pub use self::permission::*;
use self::progress::*;
pub use self::run_loop::*;

/// What a turn sends the agent.
pub enum Ask {
    /// `session/prompt` with these content blocks.
    Prompt(Vec<Value>),
    /// Nothing: the agent began a reply on its own, and the turn shows what has arrived of it.
    Reply,
}

/// A completed Mixdog tool call whose result was committed locally, then withheld from the agent with a compaction
/// refusal so the turn could roll over. If mid-turn compaction fails and the turn continues on the same session,
/// these results are delivered in the continuation prompt so the agent sees them without re-running the call.
#[derive(Clone, Debug, PartialEq)]
pub struct WithheldToolResult {
    pub tool_name: String,
    pub is_error: bool,
    pub content: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TurnEnd {
    Completed {
        /// The text of the reply's last part.
        text: String,
        stop_reason: Option<String>,
        tool_calls: u64,
    },
    /// The agent's context reached Mixdog's compaction trigger mid-turn at a quiet point; the old prompt was cancelled
    /// and its response observed so the caller can compact Mixdog's transcript and continue on a fresh session.
    CompactNeeded {
        due: crate::runs::Due,
        effective_window: u64,
        tool_calls: u64,
        withheld_tool_results: Vec<WithheldToolResult>,
    },
    /// `session/cancel` had already been sent for a mid-turn rollover, then a live `usage_update` below the trigger
    /// arrived before Mixdog's rollover began (external self-compaction): continue in the same session without rolling
    /// over.
    CompactionWithdrawn {
        tool_calls: u64,
        withheld_tool_results: Vec<WithheldToolResult>,
    },
    /// The agent rejected the prompt with a context-length error so the caller can compact and roll over once.
    ContextOverflow {
        message: String,
        used: u64,
        effective_window: Option<u64>,
        tool_calls: u64,
    },
    Interrupted,
    Failed {
        message: String,
        code: Option<i64>,
        /// The agent itself reported the failure for the prompt (its error answer or its notice), as against one of
        /// the turn's own (the process ended, a step before the prompt failed).
        reported: bool,
        /// Optional structured localization payload (code + params + raw detail) for locally generated or typed ACP failures.
        notice: Option<mixdog_agent::env::NoticePayload>,
    },
    /// The agent answered that the signed-in account may not use it; `message` is what it said.
    Refused {
        message: String,
    },
}

/// The result of an agent's call still open when its turn failed: the agent never told how it ended, so a model that
/// goes on from the turn is told it may have taken effect.
const INTERRUPTED_CALL: &str =
    "Interrupted: the agent's turn failed before this call ended, so whether it took effect is unknown. Check its effect before running it again.";

/// What a call of a Mixdog tool is refused with once the turn rolls over to a fresh session.
const COMPACTED: &str = "Context compacted; continuing in a fresh session.";

/// State of mid-turn compaction when a live `usage_update` reaches Mixdog's trigger.
#[derive(Clone, Copy, Debug)]
enum MidTurnCompact {
    /// Context crossed the trigger while quiet; the reading describes the completed step and may be superseded by the
    /// external agent's own self-compaction. Never cancels a tool call on stale information.
    Armed { due: crate::runs::Due, effective_window: u64 },
    /// A tool call started after `Armed`, and no fresh live `usage_update` has yet reported whether that step
    /// self-compacted or stayed over the trigger; `settled` marks that the observed round returned to quiet without a
    /// usage report.
    Observing { due: crate::runs::Due, effective_window: u64, settled: bool },
    /// Confirmed over the trigger while quiet after observing a step; wait to see whether the agent finishes
    /// (`Incoming::Response`) or starts new work.
    Confirmed { due: crate::runs::Due, effective_window: u64 },
    /// Work was open when the trigger was crossed, or new work began after confirmation; roll over at the next
    /// provably quiet point.
    Trigger { due: crate::runs::Due, effective_window: u64 },
    /// Quiet point reached: `session/cancel` was sent and the loop is observing updates until the agent answers the prompt.
    Cancelling { due: crate::runs::Due, effective_window: u64 },
    /// `session/cancel` was already sent, then a live `usage_update` below the trigger arrived before the prompt closed
    /// (before Mixdog's rollover began): continue in the same already-compacted session.
    Withdrawn,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum StepUsage {
    /// No model step is awaiting a live `usage_update`; the next model output with no turn calls open starts one.
    #[default]
    Idle,
    /// The current/upcoming model step already received its live `usage_update` and has not finished any tool call yet.
    Received,
    /// The current model step started without a live `usage_update`; `sealed` holds prior tool tokens already submitted
    /// into it, and `tools_handed` marks that this step already delivered at least one tool answer or closed an agent tool.
    Awaiting { sealed: u64, tools_handed: bool },
}

struct Reply<'a> {
    session: &'a Arc<AgentSession>,
    surface: Arc<dyn TurnSurface>,
    context: &'a TurnContext,
    replying: bool,
    cwd: String,
    /// How many times calls have left the session's model context, as the session counted at the turn's start.
    epoch: u64,
    text: Option<(ItemId, String)>,
    /// White space the agent sent before any text of an item: it opens none.
    blank: String,
    reasoning: Option<(ItemId, String)>,
    /// The turn's calls by the agent's id of each.
    calls: HashMap<String, Call>,
    /// The agent's call ids in the order it made them.
    order: Vec<String>,
    /// Results shown here of calls an earlier turn made.
    late: u64,
    last_text: String,
    /// Non-blank text committed via `end_text` (e.g. before a thought) that counts as a standalone
    /// answer only if no tool call follows before the segment closes.
    standalone_text_pending: bool,
    /// Buffered `self.text` preceded a Mixdog tool call whose card has not been opened (e.g. refused on rollover).
    text_attached_to_call: bool,
    /// The step the spinner was last told of.
    marked: Option<CallMark>,
    model_time: ModelTime,
    /// Calls of Mixdog tools the agent made through the session's server.
    handed: u64,
    /// How many of those run now, and their tasks.
    running: usize,
    /// How many of those are the writes of the agent's plans.
    planning: usize,
    launches: Vec<tokio::task::JoinHandle<()>>,
    /// Where a call of a Mixdog tool tells the turn it ended, with its result row and answer.
    launched: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    /// Ends the calls of Mixdog tools still running where they are: the turn's cancel, or its end on a failure.
    stop: CancellationToken,
    /// A message the user sends now takes the turn over: a generation still running goes on as a background task before `stop`
    /// ends the turn's other calls.
    taken_over: CancellationToken,
    /// Lets the calls of Mixdog tools still running go on as background tasks: the turn ends without them.
    release: CancellationToken,
    /// The cards of the pictures the turn showed.
    shown: HashSet<String>,
    /// The agent's ids of its own reports of those calls: Mixdog shows each as its tool's call, once.
    reports: HashSet<String>,
    /// The names of the tools the session's server lists, as last read in this turn.
    listed: Option<Vec<String>>,
    /// The `tools/list` digest observed when `listed` was populated.
    tools_digest: Option<String>,
    /// Everything the agent said in the turn.
    said: String,
    differ: LineDiffer,
    /// The latest unreported context report actually observed and surfaced by this turn, with its report count.
    seen_context: Option<(u64, ContextUse)>,
    /// The window the session was last told the agent holds its context in.
    window: Option<u64>,
    /// The occupancy the session was last told the agent's context holds.
    occupancy: Option<u64>,
    /// Tracks whether the current model step is awaiting or has received its live `usage_update`, and holds the
    /// estimated tokens of prior tool batch(es) already submitted into an unmeasured step (cleared in full on that
    /// reading so per-round estimation error never accumulates across rounds).
    step_usage: StepUsage,
    /// The estimated tokens of the tool answers handed in the current batch, not yet entered into a model request.
    appended: u64,
    /// Inline UTF-16 characters of non-excluded tool results already handed in the current tool batch (reset on a new
    /// live usage report or model output with no turn calls open).
    batch_inline_chars: usize,
    /// The agent gave output since the last call that opened with no other open.
    responded: bool,
    /// Mid-turn compaction state once the agent's context, as read or as its next request is estimated, reaches Mixdog's trigger.
    mid_turn_compact: Option<MidTurnCompact>,
    /// Whether this segment has already observed a live `usage_update` with `used > 0`.
    saw_live_usage: bool,
    /// Set when a fresh post-rollover session's first live `usage_update` is already at or over the trigger.
    mid_turn_disabled: bool,
    /// Completed Mixdog tool results committed locally and withheld with a compaction refusal.
    withheld_tool_results: Vec<WithheldToolResult>,
    /// The cost the agent reported in `usage_update` during this turn.
    cost: Option<UsdTicks>,
    /// The agent's text held back while it may be its notice of a failure of its own: the prompt's end tells whether it
    /// is one, and any real output the agent sends after it shows it as reply text.
    held: Option<notice::Held>,
    draft: Draft,
    /// User-input calls (`ask_user`, `handoff_user`) moved to background tasks during this turn; follow-up tool calls
    /// in the same turn are refused while any of them is still running.
    pending_user_input_tasks: Vec<String>,
    /// Cancelled when `turn::run` exits on any path so armed HTTP steer writers are signalled to finish or abort.
    turn_end: CancellationToken,
}

impl<'a> Reply<'a> {
    /// A reply of which nothing has arrived yet; the calls it launches tell their ends on `launched`.
    fn new(
        session: &'a Arc<AgentSession>,
        surface: Arc<dyn TurnSurface>,
        context: &'a TurnContext,
        launched: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
    ) -> Self {
        Self {
            session,
            surface,
            context,
            replying: false,
            cwd: String::new(),
            epoch: 0,
            text: None,
            blank: String::new(),
            reasoning: None,
            calls: HashMap::new(),
            order: Vec::new(),
            late: 0,
            last_text: String::new(),
            standalone_text_pending: false,
            text_attached_to_call: false,
            marked: None,
            model_time: ModelTime::starting(0),
            handed: 0,
            running: 0,
            planning: 0,
            launches: Vec::new(),
            launched,
            stop: CancellationToken::new(),
            taken_over: CancellationToken::new(),
            release: CancellationToken::new(),
            shown: HashSet::new(),
            reports: HashSet::new(),
            listed: None,
            tools_digest: None,
            said: String::new(),
            differ: LineDiffer::new(),
            seen_context: None,
            window: None,
            occupancy: None,
            step_usage: StepUsage::Idle,
            appended: 0,
            batch_inline_chars: 0,
            responded: true,
            mid_turn_compact: None,
            saw_live_usage: false,
            mid_turn_disabled: false,
            withheld_tool_results: Vec::new(),
            cost: None,
            held: None,
            draft: Draft::default(),
            pending_user_input_tasks: Vec::new(),
            turn_end: CancellationToken::new(),
        }
    }
}

#[derive(Clone, Copy)]
enum TextClose {
    Plain,
    Refusal,
    FinalOrDefer,
}

enum Ended {
    /// The agent closed the prompt, or what had arrived of a reply it began on its own is shown (`None`).
    Agent(Option<Result<Value, RpcError>>),
    /// Mid-turn compaction triggered before the agent could start another round; the agent's answer of the cancel.
    Compact(crate::runs::Due, u64, Value),
    /// Mid-turn cancel was sent, then a below-trigger `usage_update` withdrew the rollover before the prompt closed.
    CompactionWithdrawn(Value),
    /// ACP send-now (`turn/steer` -> prioritize) cancelled the prompt and waited for its response to settle;
    /// the outer loop sends `QueuedId` alone as the next `session/prompt`.
    SendNow(mixdog_core_api::ids::QueuedId, Option<Value>),
    Stopped,
    /// The agent's process ended.
    Gone,
    /// The session stopped taking the turn's reports: storage failure, closed session, or cancellation.
    Surface(RunError),
}
