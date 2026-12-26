//! The live end of a turn, built from what the run showed while it ran, not from the durable
//! completion the history restores from. The two share the turn's own identity (and for a failure
//! the failure record); the live row adds the stream's counters (`finalOutputTokens`,
//! `accumulatedThinkingMs`, `cards.toolCards`) and stamps the close time, where the completion
//! stamps the start.

use std::collections::HashSet;

use mixdog_js::js_trim;
use mixdog_js::value_to_string;
use mixdog_protocol::tool_visibility::call_display_identity;
use mixdog_protocol::tool_visibility::is_hidden_control_tool_name;
use mixdog_protocol::tool_visibility::is_skill_tool_name;
use mixdog_protocol::tool_visibility::is_task_wait;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::failure_record::Facts;

/// The names of the built-in skills a load at `cwd` delivers without a card, trimmed and lower-cased (`skillsStatus().skills`
/// with `source === 'builtin'`, `builtinSkillNamesFor`, `turn-tool-cards.mjs:39-55`): the ones the `Skill` tool may load there
/// now, not one another source's skill of the name stands before, nor one it would refuse whoever invoked it. A live turn reads
/// them when it makes a skill call, to know before the result exists whether the call has a card. `None`: the status could not be read.
pub trait BuiltinSkills: Send + Sync + 'static {
    fn names(&self, cwd: &std::path::Path) -> Option<HashSet<String>>;
    /// A turn starts: a list never read, or changed since, is read again without holding the turn, for the calls to come.
    fn refresh(&self);
}

/// `TURN_DONE_VERBS` (`tui/session/labels.mjs`).
const DONE_VERBS: [&str; 8] = ["Thought", "Reasoned", "Mapped", "Checked", "Solved", "Composed", "Synthesized", "Wrapped"];

/// `pickDoneVerb(turn)`: the verb of the turn that follows `turn` closed ones (`stats.turns`).
pub fn done_verb(turn: usize) -> &'static str {
    DONE_VERBS[(turn * 5 + 2) % DONE_VERBS.len()]
}

pub(crate) fn live_form(
    mut item: mixdog_protocol::ThreadItem,
    attempt: Option<&str>,
    verb: Option<&str>,
    turn: Option<&Value>,
    raw: Option<&str>,
    at: i64,
) -> mixdog_protocol::ThreadItem {
    use mixdog_protocol::MaybeBlob;
    use mixdog_protocol::ThreadItem;
    match &mut item {
        ThreadItem::UserMessage { checkpoint_id, .. } => *checkpoint_id = None,
        ThreadItem::AgentMessage { text, meta, .. } => {
            if let Some(attempt) = attempt {
                meta.ext.insert("attemptId".into(), json!(attempt));
                // The answer of a turn the stored row states the attempt of still carries the device that sent the prompt.
                if let Some(device) = turn.and_then(|turn| turn.get("device")).and_then(Value::as_str).filter(|device| !device.is_empty()) {
                    meta.ext.entry("device").or_insert_with(|| json!(device));
                }
            } else if let Some(turn) = turn.and_then(Value::as_object) {
                for key in ["agent", "model", "modelId", "provider", "attemptId", "device"] {
                    if let Some(value) = turn.get(key).filter(|value| value.as_str().is_some_and(|text| !text.is_empty())) {
                        meta.ext.entry(key.to_owned()).or_insert_with(|| value.clone());
                    }
                }
                meta.ext.entry("at").or_insert_with(|| json!(at));
                meta.ext.entry("messageId").or_insert_with(|| json!(format!("msg_{}", uuid::Uuid::new_v4().simple())));
                if let (MaybeBlob::Inline(shown), Some(raw)) = (&mut *text, raw)
                    && js_trim(raw) == *shown
                {
                    *shown = raw.to_owned();
                }
            }
            // `beginTurn`'s `transcriptMeta` rides every live row of the turn: a bot's message names its sender and chain.
            if let Some(turn) = turn.and_then(Value::as_object) {
                for key in ["sender", "fromAgent", "hop", "botChain"] {
                    if let Some(value) = turn.get(key) {
                        meta.ext.entry(key.to_owned()).or_insert_with(|| value.clone());
                    }
                }
            }
            if let Some(verb) = verb {
                meta.ext.insert("completionVerb".into(), json!(verb));
            }
            meta.ext.insert("streaming".into(), json!(false));
        }
        ThreadItem::ToolCall { run, .. } => {
            run.live = Some(true);
            // The card starts when it shows (`startedAt: Date.now()`); the stored message may state no time, and a card
            // without a start has no elapsed time on the desktop. A result update (it has a result) never restamps it.
            if run.result.is_none() {
                run.started_at.get_or_insert(at);
            }
        }
        _ => {}
    }
    open_call(&mut item);
    item
}

/// A call no result has reached yet opens unfinished (`openToolCalls` -> turn-tool-cards.mjs:60-78: `completedCount: 0`,
/// `result: null`, no `completedAt`) and its result completes it; the restore rule that reads a stored call as finished
/// (`restoredToolCallItems`) holds only for a call whose result is stored.
pub(crate) fn open_call(item: &mut mixdog_protocol::ThreadItem) {
    if let mixdog_protocol::ThreadItem::ToolCall { run, output, meta, .. } = item
        && run.result.is_none()
    {
        run.completed_count = Some(0);
        run.completed_at = None;
        meta.status = None;
        *output = None;
    }
}

pub(crate) fn live_result(
    mut update: mixdog_protocol::ThreadItem,
    at: i64,
    abort_ended: &std::collections::HashMap<String, String>,
) -> mixdog_protocol::ThreadItem {
    if let mixdog_protocol::ThreadItem::ToolCall { run, output, meta, .. } = &mut update {
        run.completed_at = Some(at);
        // The result counts its calls done (`completedCount: visualCompleted`, aggregate-result.mjs:35-45): the card opened at 0.
        if run.completed_count.is_none() {
            run.completed_count = Some(run.count.unwrap_or(1));
        }
        if let Some(text) = run.call_id.as_deref().and_then(|call| abort_ended.get(call)) {
            // The card the Stop ended is finalized as cancelled (`finalizeOpenCards(…, { cancelled })`, tool-card-results.mjs:88-97).
            meta.status = Some(mixdog_protocol::ItemStatus::Interrupted);
            let text = mixdog_protocol::SharedText::from(text.as_str());
            run.result = Some(mixdog_protocol::MaybeBlob::Inline(text.clone()));
            run.is_error = Some(true);
            *output = Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::ToolOutput::Text(text)));
        }
    }
    update
}

pub(super) use mixdog_js::truthy;

/// The first of `paths` the call has and is not null (`a ?? b ?? c`); a path is a key or `key/key`.
fn first<'a>(call: &'a Value, paths: &[&str]) -> Option<&'a Value> {
    paths.iter().find_map(|path| call.pointer(&format!("/{path}")).filter(|value| !value.is_null()))
}

/// `toolCallName`, `toolCallArgs` (`tool-call-fields.mjs`): the call's name (`tool` when it states none) and arguments.
fn call_name(call: &Value) -> String {
    first(call, &["name", "function/name", "toolName", "tool_name"])
        .map_or_else(|| "tool".to_owned(), |name| name.as_str().map_or_else(|| value_to_string(name), str::to_owned))
}

fn call_args(call: &Value) -> Option<&Value> {
    first(call, &["arguments", "args", "input", "function/arguments"])
}

/// The skill a call loads, trimmed and lower-cased as [`BuiltinSkills`] names them (empty: it names none); `None` for a call of
/// another tool.
fn called_skill(name: &str, args: Option<&Value>) -> Option<String> {
    let (target_name, target_args) = call_display_identity(name, args);
    if !is_skill_tool_name(&target_name) {
        return None;
    }
    let field = |key: &str| target_args.as_ref().and_then(|args| args.get(key)).filter(|value| truthy(value));
    let skill = field("name").or_else(|| field("skill")).or_else(|| field("skill_name")).map(value_to_string).unwrap_or_default();
    Some(js_trim(&skill).to_lowercase())
}

/// `transcriptToolCallDisplayMode(..) !== 'visible'` of a call whose skill source is `builtin` (`turn-tool-cards.mjs:25-35`).
fn hidden_mode(name: &str, args: Option<&Value>, builtin: Option<&HashSet<String>>) -> bool {
    let (target_name, target_args) = call_display_identity(name, args);
    if is_task_wait(&target_name, target_args.as_ref()) || is_hidden_control_tool_name(&target_name) {
        return true;
    }
    builtin.is_some_and(|builtin| called_skill(name, args).is_some_and(|skill| builtin.contains(&skill)))
}

/// The mark of a skill call's item whose card stands from the call on: the skill is known to be no built-in one. Without it the
/// call shows no card until its result says what it loaded.
pub(crate) const SKILL_SHOWN: &str = "skillShown";

/// Whether the call's card stands from the call on ([`SKILL_SHOWN`]); `None` for a call of another tool.
pub(crate) fn skill_card(name: &str, args: Option<&Value>, skills: &dyn BuiltinSkills, cwd: &std::path::Path) -> Option<bool> {
    let skill = called_skill(name, args)?;
    Some(!skill.is_empty() && skills.names(cwd).is_some_and(|builtin| !builtin.contains(&skill)))
}

/// What the turn's stream and cards counted: `stream.assistantText` and `stream.thinkingText` (UTF-16 code units, as
/// `String.length`), the spinner's `outputTokens`, the thinking segments (`startThinkingSegment`,
/// `closeThinkingSegment`) and `cards.toolCards`.
#[derive(Debug, Default)]
pub(crate) struct LiveCounts {
    output_tokens: u64,
    /// What the calls no bill covers put out, by the live count, in tokens.
    unbilled_tokens: u64,
    reply_units: u64,
    reasoning_units: u64,
    /// Words of a thought were shown, or the line of one whose words are redacted.
    thought_shown: bool,
    tool_cards: u64,
    /// `stream.thinkingStartedAt` is set: the turn thought at all.
    thought: bool,
    /// `stream.accumulatedThinkingMs`.
    thinking_ms: i64,
    /// `stream.thinkingSegmentStartedAt`: the open segment's start.
    segment_since: Option<i64>,
    /// When the model's last output ended or its request started: a thinking block that follows counts from here, as a
    /// thinking message counts from the message before it.
    output_at: Option<i64>,
    /// The thinking streams as progress updates: their text ends no thinking.
    updates: bool,
    /// The thinking figures last published on the spinner.
    thinking_shown: Option<(Option<i64>, i64)>,
    /// The reply's text so far (`stream.currentAssistantText`), and when its text batch flushes (`scheduleStreamFlush`).
    reply_text: String,
    flush_due: Option<i64>,
    /// The unfinished-line publication's timer (`schedulePartial`) and its last publication (`partialPublishedAt`).
    partial_due: Option<i64>,
    partial_at: Option<i64>,
    /// The row's identity time (`claimAssistantIdentity`'s `assistantAt`): claimed by the first publication of the reply, the
    /// text batch that showed a completed visible line (`ensureAssistant`) or the unfinished line's first (`partialNow`).
    tail_at: Option<i64>,
}

/// `STREAM_BATCH_INTERVAL_MS` (`turn-stream.mjs:15`): `TUI_FRAME_MS`, `Math.ceil(1000 / 120)` (render-timing.mjs:26).
const STREAM_BATCH_MS: i64 = 9;
/// `PARTIAL_INTERVAL_MS` (`turn-stream.mjs:19`).
const PARTIAL_MS: i64 = 40;
/// The most one thinking segment counts: a gap this long is a wait (a stalled stream, a queued request), not thought.
const THINKING_SEGMENT_MAX_MS: i64 = 600_000;

fn units(text: &str) -> u64 {
    text.encode_utf16().count() as u64
}

impl LiveCounts {
    /// A run whose model request started at `now`.
    pub(crate) fn requested(now: i64) -> Self {
        Self { output_at: Some(now), ..Self::default() }
    }

    /// A model request, or a new attempt of one, started at `now`, or the model has the turn back from its tools: what was
    /// open of thinking ends, and a thinking block that follows counts from here.
    pub(crate) fn request(&mut self, now: i64) {
        self.end_thinking(now);
        self.updates = false;
        self.output_at = Some(now);
    }

    /// The attempt failed at `now`: its thinking ends, and the wait before another attempt counts as none.
    pub(crate) fn interrupted(&mut self, now: i64) {
        self.end_thinking(now);
        self.updates = false;
        self.output_at = None;
    }

    /// One model call's `deltaOutput` (`applyUsageDelta` into the spinner's `outputTokens`): the call ended.
    pub(crate) fn usage(&mut self, output_tokens: u64, now: i64) {
        self.output_tokens += output_tokens;
        self.output(now);
    }

    /// The run ended with `tokens` of output, by the live count, that no bill covers.
    pub(crate) fn unbilled(&mut self, tokens: u64) {
        self.unbilled_tokens = tokens;
    }

    /// Output that is not thinking (text, a tool call or its arguments) ended the open thinking segment at `now`.
    pub(crate) fn output(&mut self, now: i64) {
        self.end_thinking(now);
        self.updates = false;
        self.output_at = Some(now);
    }

    /// An assistant text delta (`appendTextDelta`): the open thinking segment ends, unless the text is a progress update
    /// of the thinking. An empty chunk is nothing (`onTextDelta`).
    pub(crate) fn text(&mut self, text: &str, now: i64) {
        if text.is_empty() {
            return;
        }
        if !self.updates {
            self.output(now);
        }
        self.reply_units += units(text);
        self.flush_until(now);
        self.reply_text.push_str(text);
        self.flush_due.get_or_insert(now + STREAM_BATCH_MS);
        // `schedulePartial`: `Math.max(STREAM_BATCH_INTERVAL_MS, PARTIAL_INTERVAL_MS - (Date.now() - partialPublishedAt))`.
        if self.partial_due.is_none() {
            let since = self.partial_at.map_or(i64::MAX, |at| now - at);
            self.partial_due = Some(now + STREAM_BATCH_MS.max(PARTIAL_MS.saturating_sub(since)));
        }
    }

    fn flush_until(&mut self, now: i64) {
        loop {
            let text = self.flush_due.filter(|due| *due <= now);
            let partial = self.partial_due.filter(|due| *due <= now);
            match (text, partial) {
                (Some(due), partial) if partial.is_none_or(|partial| due <= partial) => {
                    self.flush_due = None;
                    let visible = self.reply_text.rfind('\n').map_or("", |end| &self.reply_text[..=end]);
                    if !js_trim(visible).is_empty() {
                        self.tail_at.get_or_insert(due);
                        // `if (rowCreated || patch.streamingTail) publishPartial(stream)`.
                        self.partial_due = None;
                        self.partial_at = Some(due);
                    }
                }
                (_, Some(due)) => {
                    self.partial_due = None;
                    if !js_trim(&self.reply_text).is_empty() {
                        self.tail_at.get_or_insert(due);
                        self.partial_at = Some(due);
                    }
                }
                _ => return,
            }
        }
    }

    /// When the reply shown so far first showed (`streamingTail.at`), read at `now`; `None`: no row showed.
    pub(crate) fn tail_at(&mut self, now: i64) -> Option<i64> {
        self.flush_until(now);
        self.tail_at
    }

    /// A reasoning delta (`appendReasoningDelta`): a segment opens unless one is open.
    pub(crate) fn reasoning(&mut self, text: &str, now: i64) {
        self.thinking(now);
        self.reasoning_units += units(text);
        self.thought_shown |= !text.trim().is_empty();
    }

    /// The line of a thought whose words are redacted shows.
    pub(crate) fn thought_line(&mut self) {
        self.thought_shown = true;
    }

    /// The model thinks with no reasoning text shown (an encrypted, redacted or omitted thinking block): a segment opens,
    /// from the output before it, unless one is open.
    pub(crate) fn thinking(&mut self, now: i64) {
        self.thought = true;
        self.segment_since.get_or_insert(self.output_at.unwrap_or(now));
    }

    /// The thinking streams as progress updates from `now` (`true`: a segment opens as for [`Self::thinking`]), or they ended
    /// and the output that follows ends the segment.
    pub(crate) fn thinking_updates(&mut self, on: bool, now: i64) {
        self.updates = on;
        if on {
            self.thinking(now);
        }
    }

    /// The spinner's thinking figures (`thinkingSegmentStartedAt`, `thinkingAccumulatedMs`) when they changed since last asked.
    pub(crate) fn thinking_patch(&mut self) -> Option<[(&'static str, Value); 2]> {
        let figures = (self.segment_since, self.thinking_ms);
        if self.thinking_shown == Some(figures) || (self.thinking_shown.is_none() && figures == (None, 0)) {
            return None;
        }
        self.thinking_shown = Some(figures);
        Some([("thinkingSegmentStartedAt", json!(figures.0)), ("thinkingAccumulatedMs", json!(figures.1))])
    }

    pub(crate) fn tool_batch(&mut self, calls: &[Value], skills: &dyn BuiltinSkills, cwd: &std::path::Path, now: i64) {
        let calls: Vec<&Value> = calls.iter().filter(|call| truthy(call)).collect();
        if calls.is_empty() {
            return;
        }
        let builtin = calls.iter().any(|call| called_skill(&call_name(call), call_args(call)).is_some()).then(|| skills.names(cwd)).flatten();
        let shown = calls
            .iter()
            .filter(|call| {
                let id = first(call, &["id", "toolCallId", "tool_call_id", "call_id"]);
                !hidden_mode(&call_name(call), call_args(call), builtin.as_ref()) || !id.is_some_and(truthy)
            })
            .count();
        self.output(now);
        self.tool_cards += shown as u64;
        // The reply before the calls is settled (`finalizeAssistant`); the next text opens a row of its own.
        self.flush_until(now);
        (self.reply_text, self.flush_due, self.partial_due, self.tail_at) = (String::new(), None, None, None);
    }

    /// `closeThinkingSegment` at the turn's close.
    pub(crate) fn close(&mut self, now: i64) {
        self.end_thinking(now);
    }

    /// `isNoOpTurn` of a turn that finished normally (`publishTurnClose`, `turn.mjs:615-624`): no tool card, no
    /// result content, no assistant output and no thought shown, so the turn is not marked with an end.
    pub(crate) fn is_no_op(&self, result: &str) -> bool {
        self.tool_cards == 0 && self.reply_units == 0 && !self.thought_shown && js_trim(result).is_empty()
    }

    fn end_thinking(&mut self, now: i64) {
        if let Some(since) = self.segment_since.take() {
            self.thinking_ms += (now - since).clamp(0, THINKING_SEGMENT_MAX_MS);
        }
    }

    /// `finalOutputTokens`: what the calls were billed and the live count of what no bill covers, or the estimate of the text
    /// and thinking when it is larger (`Math.round(length / 4)`, half up).
    fn final_output_tokens(&self) -> u64 {
        (self.output_tokens + self.unbilled_tokens).max((self.reply_units + self.reasoning_units + 2) / 4)
    }
}

#[allow(clippy::too_many_arguments, reason = "the turn's end row, each part as the caller holds it")]
pub(crate) fn live_end_row(
    counts: &LiveCounts,
    facts: &Facts<'_>,
    route: &Map<String, Value>,
    status: &str,
    final_assistant: Option<&str>,
    record: &Map<String, Value>,
    changes: Option<&mixdog_protocol::TurnEndChanges>,
    id: &str,
) -> Map<String, Value> {
    let mut row = Map::new();
    row.insert("kind".into(), json!("turndone"));
    row.insert("id".into(), json!(id));
    if let Some(checkpoint) = facts.text("checkpointId") {
        row.insert("checkpointId".into(), json!(checkpoint));
    }
    row.insert("elapsedMs".into(), json!(facts.elapsed_ms()));
    row.insert("status".into(), json!(status));
    if let Some(reply) = final_assistant {
        row.insert("finalAssistantId".into(), json!(reply));
    }
    row.insert("outputTokens".into(), json!(counts.final_output_tokens()));
    row.insert("thinkingElapsedMs".into(), json!(if counts.thought { counts.thinking_ms } else { 0 }));
    row.insert("toolCount".into(), json!(counts.tool_cards));
    // Not read from the thinking time, which a model that shows no words of its thinking has too.
    if counts.thought_shown {
        row.insert("thoughtShown".into(), json!(true));
    }
    row.insert("verb".into(), json!(facts.verb()));
    row.insert("at".into(), json!(facts.now));
    for key in ["detail", "errorDetails"] {
        if let Some(text) = record.get(key).filter(|text| text.as_str().is_some_and(|text| !text.is_empty())) {
            row.insert(key.into(), text.clone());
        }
    }
    // `transcriptMeta` is the session's route, then what the submitted input states over it (`beginTurn`).
    for (key, value) in route {
        row.insert(key.clone(), value.clone());
    }
    if let Some(meta) = facts.raw.as_object() {
        for (key, value) in meta.iter().filter(|(key, _)| !matches!(key.as_str(), "at" | "messageId")) {
            row.insert(key.clone(), value.clone());
        }
    }
    // The turn's identity is in every live row (`beginTurn`); a turn whose input row states none takes the one its
    // completion records.
    row.entry("attemptId").or_insert_with(|| json!(facts.attempt()));
    for key in ["quota", "errorKind", "skippedFallbacks"] {
        if let Some(value) = record.get(key) {
            row.insert(key.into(), value.clone());
        }
    }
    if let Some(changes) = changes.filter(|changes| !changes.files.is_empty())
        && let Ok(value) = serde_json::to_value(changes)
    {
        row.insert("changes".into(), value);
    }
    row
}

#[cfg(test)]
mod tests {

    /// The live form of a shown item (`live_form`): the `edit` scenario's rows of the Node daemon carry `attemptId`, `completionVerb` and
    /// `streaming: false` on an assistant row, no `checkpointId` on the input row, and a tool card that reads as the turn's.
    #[test]
    fn a_shown_item_takes_the_live_form() {
        use mixdog_protocol::{ItemMeta, MaybeBlob, ThreadItem, ToolRun};
        let reply =
            ThreadItem::AgentMessage { id: "a".into(), text: MaybeBlob::Inline("hi".into()), meta: ItemMeta::default(), imported_tool_runs: Vec::new() };
        let ThreadItem::AgentMessage { meta, .. } = live_form(reply, Some("att"), Some("Mapped"), None, None, 0) else { panic!("a reply stays a reply") };
        assert_eq!(
            (meta.ext.get("attemptId"), meta.ext.get("completionVerb"), meta.ext.get("streaming")),
            (Some(&json!("att")), Some(&json!("Mapped")), Some(&json!(false)))
        );
        let call = ThreadItem::ToolCall {
            id: "t".into(),
            name: "read".into(),
            input: json!({}),
            output: None,
            run: Box::new(ToolRun::default()),
            meta: ItemMeta::default(),
        };
        let ThreadItem::ToolCall { run, .. } = live_form(call, None, None, None, None, 0) else { panic!("a call stays a call") };
        assert_eq!(run.live, Some(true));
        assert_eq!(run.started_at, Some(0), "a live card without a stored time starts when it shows");
        let stored = ToolRun { started_at: Some(5), ..ToolRun::default() };
        let call =
            ThreadItem::ToolCall { id: "t".into(), name: "explore".into(), input: json!({}), output: None, run: Box::new(stored), meta: ItemMeta::default() };
        let ThreadItem::ToolCall { run, .. } = live_form(call, None, None, None, None, 9) else { panic!("a call stays a call") };
        assert_eq!(run.started_at, Some(5), "a stored start stays");
        let done = ToolRun { result: Some(MaybeBlob::Inline("ok".into())), ..ToolRun::default() };
        let call =
            ThreadItem::ToolCall { id: "t".into(), name: "explore".into(), input: json!({}), output: None, run: Box::new(done), meta: ItemMeta::default() };
        let ThreadItem::ToolCall { run, .. } = live_form(call, None, None, None, None, 9) else { panic!("a call stays a call") };
        assert_eq!(run.started_at, None, "a result update does not restamp the start");
    }

    /// The partial reply of a cancelled turn is stored as the bare message, so its live row reads the stream's text untrimmed and takes
    /// the turn's route and identity, a `messageId` of its own and the time it showed (the Node daemon's `cancel` scenario).
    #[test]
    fn a_reply_the_history_does_not_stamp_reads_live_under_the_turns_identity() {
        use mixdog_protocol::{ItemMeta, MaybeBlob, ThreadItem};
        let turn = json!({ "attemptId": "att", "agent": "Default", "model": "m", "modelId": "m-id", "provider": "p", "at": 1 });
        let reply =
            ThreadItem::AgentMessage { id: "a".into(), text: MaybeBlob::Inline("once upon".into()), meta: ItemMeta::default(), imported_tool_runs: Vec::new() };
        let ThreadItem::AgentMessage { text, meta, .. } = live_form(reply, None, Some("Mapped"), Some(&turn), Some("once upon "), 7) else {
            panic!("a reply stays a reply")
        };
        assert_eq!(text, MaybeBlob::Inline("once upon ".into()));
        let read = |key: &str| meta.ext.get(key).cloned();
        assert_eq!(
            (read("attemptId"), read("agent"), read("model"), read("modelId"), read("provider"), read("at"), read("completionVerb")),
            (Some(json!("att")), Some(json!("Default")), Some(json!("m")), Some(json!("m-id")), Some(json!("p")), Some(json!(7)), Some(json!("Mapped")))
        );
        assert!(meta.ext.get("messageId").and_then(Value::as_str).is_some_and(|id| !id.is_empty()));
    }

    use super::*;

    struct Names(Option<HashSet<String>>);

    impl BuiltinSkills for Names {
        fn names(&self, _: &std::path::Path) -> Option<HashSet<String>> {
            self.0.clone()
        }

        fn refresh(&self) {}
    }

    fn here() -> &'static std::path::Path {
        std::path::Path::new("/w")
    }

    /// A skill call's card is decided before its result: none for a built-in skill, one for any other the core can name, and
    /// none yet where it cannot tell.
    #[test]
    fn a_skill_calls_card_is_known_as_the_call_is_made() {
        let builtin = Names(Some(["pdf".to_owned()].into()));
        let card = |name: &str, args: Value, skills: &Names| skill_card(name, Some(&args), skills, here());
        assert_eq!(card("Skill", json!({ "name": "pdf" }), &builtin), Some(false));
        assert_eq!(card("Skill", json!({ "name": "mine" }), &builtin), Some(true));
        assert_eq!(card("call_tool", json!({ "name": "Skill", "arguments": { "name": "mine" } }), &builtin), Some(true));
        assert_eq!(card("Skill", json!({}), &builtin), Some(false), "it names no skill");
        assert_eq!(card("Skill", json!({ "name": "mine" }), &Names(None)), Some(false), "the skills could not be read");
        assert_eq!(card("read", json!({ "name": "mine" }), &builtin), None);
    }

    #[test]
    fn a_batch_counts_the_calls_that_get_a_card_as_nodes_visible_tool_calls_do() {
        let builtin = Names(Some(["browser use".to_owned()].into()));
        let mut counts = LiveCounts::default();
        counts.tool_batch(&[json!(null), json!({ "id": "c1", "name": "read", "arguments": { "path": "a" } })], &builtin, here(), 0);
        counts.tool_batch(
            &[json!({ "id": "c2", "name": "functions.Task", "arguments": "{\"action\":\"WAIT\"}" }), json!({ "id": "c3", "name": "todo" })],
            &builtin,
            here(),
            0,
        );
        assert_eq!(counts.tool_cards, 1, "a task wait and a control tool get no card");
        counts.tool_batch(
            &[
                json!({ "id": "c4", "name": "skill", "arguments": { "name": " Browser Use " } }),
                json!({ "id": "c5", "name": "skill", "arguments": { "name": "mine" } }),
            ],
            &builtin,
            here(),
            0,
        );
        assert_eq!(counts.tool_cards, 2, "a built-in skill load gets none, a user skill does");
        counts.tool_batch(&[json!({ "name": "tool_search" }), json!({ "id": "", "name": "todo" })], &builtin, here(), 0);
        assert_eq!(counts.tool_cards, 4, "a call with no id keeps its card");
        counts.tool_batch(&[json!({ "id": "c6", "name": "skill", "arguments": { "name": "browser use" } })], &Names(None), here(), 0);
        assert_eq!(counts.tool_cards, 5, "an unreadable skill source hides nothing");
    }

    #[test]
    fn bridged_call_tool_hidden_calls_count_as_their_target() {
        let builtin = Names(Some(["browser use".to_owned()].into()));
        let mut counts = LiveCounts::default();
        counts.tool_batch(
            &[
                json!({ "id": "b1", "name": "call_tool", "arguments": { "name": "Skill", "arguments": { "name": "Browser Use" } } }),
                json!({ "id": "b2", "name": "call_tool", "arguments": { "name": "todo", "arguments": { "op": "view" } } }),
                json!({ "id": "b3", "name": "call_tool", "arguments": { "name": "task", "arguments": { "action": "wait" } } }),
                json!({ "id": "b4", "name": "call_tool", "arguments": { "name": "Skill", "arguments": { "name": "mine" } } }),
            ],
            &builtin,
            here(),
            0,
        );
        assert_eq!(counts.tool_cards, 1, "only the bridged user skill call counts as a visible card");
    }

    /// The reply's identity time (`claimAssistantIdentity`): its first publication, the unfinished line's (`partialNow`, the
    /// first one 9 ms after the delta) even before a completed line (recorded: `running-with-output`'s stopped reply, no newline,
    /// is `at` 2009 for text at 2000), and a later publication keeps it.
    #[test]
    fn a_replys_row_takes_the_time_of_its_first_publication() {
        let mut counts = LiveCounts::default();
        counts.text("   ", 1000);
        assert_eq!(counts.tail_at(1100), None, "blank text publishes nothing");
        let mut counts = LiveCounts::default();
        counts.text("no line yet", 2000);
        assert_eq!(counts.tail_at(2008), None, "nothing is due before 2009");
        assert_eq!(counts.tail_at(2009), Some(2009), "the unfinished line's first publication claims the row");
        counts.text(" ends\nmore", 2020);
        assert_eq!(counts.tail_at(4000), Some(2009), "a later batch keeps the time");
        counts.tool_batch(&[json!({ "id": "c1", "name": "read" })], &Names(None), here(), 4000);
        assert_eq!(counts.tail_at(4000), None, "a call ends the reply; the next text opens a row of its own");
        counts.text("next", 4010);
        assert_eq!(counts.tail_at(4019), Some(4019), "after a quiet spell the unfinished line publishes on the next frame");
        let mut counts = LiveCounts::default();
        counts.text("a\n", 0);
        counts.text("b", 20);
        counts.flush_until(29);
        counts.text("c", 30);
        assert_eq!(counts.partial_due, Some(69), "1 ms after a publication (the batch at 29) the unfinished line waits 39 ms more");
    }

    #[test]
    fn the_estimate_rounds_half_up_and_a_thinking_segment_counts_only_when_it_closed() {
        let mut counts = LiveCounts::default();
        counts.reasoning("ab", 10);
        counts.text("cdefg", 40);
        counts.close(90);
        // 7 units / 4 = 1.75 rounds to 2; the segment 10..40.
        assert_eq!((counts.final_output_tokens(), counts.thinking_ms), (2, 30));
        counts.usage(5, 90);
        assert_eq!(counts.final_output_tokens(), 5);
    }

    /// A thinking block that shows no text counts, as each thinking message counts from the one before it: from the call's
    /// request, or the output before it, to the output after it; a gap past ten minutes counts ten.
    #[test]
    fn hidden_thinking_counts_from_the_output_before_it_to_the_output_after_it() {
        let mut counts = LiveCounts::requested(1_000);
        counts.thinking(4_000);
        assert_eq!(counts.thinking_patch(), Some([("thinkingSegmentStartedAt", json!(1_000)), ("thinkingAccumulatedMs", json!(0))]));
        assert_eq!(counts.thinking_patch(), None, "unchanged figures are not published again");
        counts.output(9_000);
        assert_eq!(counts.thinking_patch(), Some([("thinkingSegmentStartedAt", json!(null)), ("thinkingAccumulatedMs", json!(8_000))]));
        counts.text("then", 9_500);
        counts.thinking(10_000);
        counts.usage(40, 11_000);
        assert_eq!(counts.thinking_ms, 9_500, "a block after text counts from the text");
        counts.request(20_000);
        counts.thinking(900_000);
        counts.close(1_000_000);
        assert_eq!(counts.thinking_ms, 9_500 + THINKING_SEGMENT_MAX_MS);
        let raw = json!({});
        let facts = Facts {
            raw: &raw,
            started_at: 0,
            paused_ms: 0,
            now: 1_000_000,
            attempt_id: "a".into(),
            route: super::super::failure_record::Route { provider: "p", model: "m" },
        };
        let row = live_end_row(&counts, &facts, &Map::new(), "done", None, &Map::new(), None, "end");
        assert_eq!(row.get("thinkingElapsedMs"), Some(&json!(9_500 + THINKING_SEGMENT_MAX_MS)));
        assert_eq!(row.get("thoughtShown"), None, "no word of it was shown");
        counts.reasoning(" \n", 1_000_000);
        let row = live_end_row(&counts, &facts, &Map::new(), "done", None, &Map::new(), None, "end");
        assert_eq!(row.get("thoughtShown"), None, "white space shows no thought");
        counts.reasoning("why", 1_000_000);
        let row = live_end_row(&counts, &facts, &Map::new(), "done", None, &Map::new(), None, "end");
        assert_eq!(row.get("thoughtShown"), Some(&json!(true)));
    }

    /// A turn that showed a thought did something, whatever else it left; one that thought without a word shown did not.
    #[test]
    fn a_turn_with_a_thought_alone_is_no_no_op() {
        let mut counts = LiveCounts::requested(1_000);
        counts.thinking(2_000);
        counts.reasoning("\n", 2_000);
        assert!(counts.is_no_op(" "));
        counts.reasoning("why", 3_000);
        assert!(!counts.is_no_op(" "));
    }

    /// Thinking shown as progress updates is one segment however many updates stream: their text ends none, and the figures
    /// change once as it opens and once as the reply's text closes it.
    #[test]
    fn progress_updates_keep_one_thinking_segment() {
        let mut counts = LiveCounts::requested(1_000);
        counts.thinking_updates(true, 2_000);
        assert!(counts.thinking_patch().is_some(), "the segment opens");
        for at in 2_000..2_050 {
            counts.text("update ", at);
            assert_eq!(counts.thinking_patch(), None, "an update at {at} changes no figure");
        }
        counts.thinking_updates(false, 3_000);
        counts.text("the reply", 3_000);
        assert_eq!(counts.thinking_patch(), Some([("thinkingSegmentStartedAt", json!(null)), ("thinkingAccumulatedMs", json!(2_000))]));
    }

    /// A failed attempt's thinking ends where it failed; the wait before the next attempt counts as none, and that attempt's
    /// thinking counts from its start.
    #[test]
    fn a_retry_wait_is_no_thinking() {
        let mut counts = LiveCounts::requested(1_000);
        counts.thinking(1_500);
        counts.interrupted(4_000);
        counts.thinking(9_000);
        counts.output(9_000);
        counts.request(30_000);
        counts.thinking(31_000);
        counts.output(32_000);
        assert_eq!(counts.thinking_ms, 3_000 + 2_000);
    }

    #[test]
    fn live_end_row_counts_elapsed_from_turn_start_not_message_send_time() {
        use super::super::failure_record::Route;
        let raw = json!({ "attemptId": "a1", "at": 1_000, "completionVerb": "Thought", "messageId": "m1" });
        let facts =
            Facts { raw: &raw, started_at: 151_000, paused_ms: 0, now: 154_000, attempt_id: "fresh".into(), route: Route { provider: "p", model: "m" } };
        let row = live_end_row(&LiveCounts::default(), &facts, &Map::new(), "done", Some("reply-1"), &Map::new(), None, "end-1");
        assert_eq!(row.get("elapsedMs"), Some(&json!(3_000)));
        assert_eq!(row.get("at"), Some(&json!(154_000)));

        let clamped =
            Facts { raw: &raw, started_at: 155_000, paused_ms: 0, now: 154_000, attempt_id: "fresh".into(), route: Route { provider: "p", model: "m" } };
        let row = live_end_row(&LiveCounts::default(), &clamped, &Map::new(), "done", Some("reply-1"), &Map::new(), None, "end-2");
        assert_eq!(row.get("elapsedMs"), Some(&json!(0)));
    }
}

/// `createTranscriptRouteMetadata(session)` without its time and workflow agent: the non-empty `modelId`, the display
/// `model` (`displayModelName`) and `provider` of the route, in Node's order.
pub(crate) fn route_meta(provider: &str, model: &str) -> Map<String, Value> {
    let (provider, model) = (js_trim(provider), js_trim(model));
    let mut meta = Map::new();
    if !model.is_empty() {
        meta.insert("modelId".into(), json!(model));
        let name = mixdog_core_run::run_host::model_display::display_model_name(model, "");
        if !name.is_empty() {
            meta.insert("model".into(), json!(name));
        }
    }
    if !provider.is_empty() {
        meta.insert("provider".into(), json!(provider));
    }
    meta
}
