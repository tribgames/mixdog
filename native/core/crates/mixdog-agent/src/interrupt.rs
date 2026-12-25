//! The transcript an aborted or failed turn leaves behind: what the
//! interrupted response produced but the transcript does not hold yet, every
//! unanswered tool call closed, and the interruption marker.

use crate::message::AgentMessage;
use crate::message::ToolKind;
use crate::native_search::NativeDefinitions;
use crate::repair::sanitize_tool_pairs;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;

const INTERRUPT_MESSAGE: &str = "[Request interrupted by user]";
const INTERRUPT_MESSAGE_FOR_TOOL_USE: &str = "[Request interrupted by user for tool use]";
pub const PROCESS_RESTART_INTERRUPT_MESSAGE: &str = "[Request interrupted by process restart]";
const SESSION_INTERRUPT_MESSAGE: &str = "[Request interrupted]";
const INTERRUPTED_TOOL_RESULT: &str = "Cancelled";
// A tool can change the workspace before its result reaches the crash checkpoint.
const RESTART_TOOL_RESULT: &str = "[status: outcome-unknown]\nNo result was saved before the restart. Changes may already have taken effect.";

/// Why the turn stopped. Only explicit user cancellations rewind a
/// not-yet-answered user turn out of history: nothing restores the prompt
/// after any other stop, so rewinding would erase the user's message.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AbortReason {
    CliAbort,
    UserCancel,
    TurnAbort,
    /// A user cancel the host will not answer with the prompt back in the
    /// input box: the unanswered prompt stays in the stored transcript.
    UserCancelKeepPrompt,
    /// The user's stop while a submission waited in the queue: the turn was redirected.
    Interrupt,
    /// A queued message was sent now and took the turn over: a generation the turn runs goes on in the background.
    TakenOver,
    ProviderError,
    ProcessCrash,
    /// Engine shutdown, idle sweep, runner crash: not a user cancel.
    Other,
    /// Node's null `closeReason` (a wrapped abort that names none): the legacy user-cancel treatment.
    Unnamed,
}

impl AbortReason {
    /// The close/abort reason name Node passes (`abortRuntime(reason)`, `closeSession(id, reason)`) as
    /// `finalizeInterruptedTurn` reads it: the user's stops are `USER_CANCEL_ABORT_REASONS`, `interrupt`,
    /// `provider-error` and `process-crash` are named, and any other reason (`cli-agent-close`, a delete, a
    /// shutdown) is a non-user stop.
    pub fn from_name(name: &str) -> Self {
        match name {
            "cli-abort" => Self::CliAbort,
            "user-cancel" => Self::UserCancel,
            "turn-abort" => Self::TurnAbort,
            "user-cancel-keep-prompt" => Self::UserCancelKeepPrompt,
            "interrupt" => Self::Interrupt,
            "provider-error" => Self::ProviderError,
            "process-crash" => Self::ProcessCrash,
            _ => Self::Other,
        }
    }

    fn user_cancel(self) -> bool {
        matches!(self, Self::CliAbort | Self::UserCancel | Self::TurnAbort | Self::UserCancelKeepPrompt | Self::Unnamed)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Phase {
    Streaming,
    Tools,
}

pub struct Interrupted {
    /// The transcript at the stop.
    pub transcript: Vec<AgentMessage>,
    /// Text of the user turn this ask started with.
    pub current_user_text: String,
    pub response_started: bool,
    pub partial_assistant: String,
    pub partial_reasoning: String,
    pub observed_tool_calls: Vec<ToolCall>,
    pub observed_tool_results: Vec<AgentMessage>,
    pub phase: Phase,
    pub reason: AbortReason,
}

#[derive(Debug, PartialEq)]
pub struct Finalized {
    pub transcript: Vec<AgentMessage>,
    pub response_preserved: bool,
    pub user_turn_preserved: bool,
    /// The message `finalizeInterruptedTurn` stamps `meta.sentRequestTail` on: killed with a request on the
    /// wire, the provider received the transcript up to it. Its index in `transcript`.
    pub sent_request_tail: Option<usize>,
}

fn provisional_user_turn(messages: &[AgentMessage], current_text: &str) -> Option<usize> {
    messages.iter().rposition(|m| m.role() == Role::User && m.text() == current_text)
}

fn interruption_marker(reason: AbortReason, phase: Phase) -> Option<&'static str> {
    match reason {
        AbortReason::Interrupt | AbortReason::TakenOver | AbortReason::ProviderError => None,
        AbortReason::ProcessCrash => Some(PROCESS_RESTART_INTERRUPT_MESSAGE),
        _ if reason.user_cancel() => Some(if phase == Phase::Tools { INTERRUPT_MESSAGE_FOR_TOOL_USE } else { INTERRUPT_MESSAGE }),
        _ => Some(SESSION_INTERRUPT_MESSAGE),
    }
}

pub fn finalize_interrupted_turn(input: Interrupted) -> Finalized {
    let Interrupted {
        transcript,
        current_user_text,
        response_started,
        partial_assistant,
        partial_reasoning,
        observed_tool_calls,
        observed_tool_results,
        phase,
        reason,
    } = input;
    let mut messages = transcript;
    let user_cancelled = reason.user_cancel();
    let provisional = provisional_user_turn(&messages, &current_user_text);
    // A turn cancelled while the model was only thinking produced no
    // model-visible message. Anything the model said or did keeps the turn;
    // what the run wrote after the prompt before sending it (a skill
    // selection with its call turn, a skill-update notice, a hook) is none of it.
    let produced_output = !mixdog_js::js_trim(&partial_assistant).is_empty()
        || !observed_tool_calls.is_empty()
        || !observed_tool_results.is_empty()
        || provisional
            .is_some_and(|index| messages[index + 1..].iter().any(|m| m.role() == Role::Assistant && m.source != Some(crate::message::Source::SkillSelection)));
    let preserve_response = response_started && (produced_output || !user_cancelled);
    if !preserve_response {
        if !user_cancelled || reason == AbortReason::UserCancelKeepPrompt {
            if reason == AbortReason::UserCancelKeepPrompt && provisional.is_some() {
                messages.push(AgentMessage::user(SESSION_INTERRUPT_MESSAGE));
            }
            return Finalized { transcript: messages, response_preserved: false, user_turn_preserved: true, sent_request_tail: None };
        }
        // The prompt goes back to the input box: remove the provisional user
        // turn plus pre-send hooks appended after it, keeping any compaction
        // rewrite before it.
        if let Some(index) = provisional {
            messages.truncate(index);
        }
        return Finalized { transcript: messages, response_preserved: false, user_turn_preserved: false, sent_request_tail: None };
    }
    let sent_tail = messages.last().filter(|last| phase == Phase::Streaming && matches!(last.role(), Role::Tool | Role::User)).cloned();
    let unanswered = if reason == AbortReason::ProcessCrash { RESTART_TOOL_RESULT } else { INTERRUPTED_TOOL_RESULT };
    append_observed_output(&mut messages, &partial_assistant, &partial_reasoning, observed_tool_calls, &observed_tool_results, unanswered);
    let mut paired = sanitize_tool_pairs(&messages);
    // The marker is omitted when a queued user submission interrupted the
    // request: that message is the boundary.
    if let Some(content) = interruption_marker(reason, phase) {
        paired.push(AgentMessage::user(content));
    }
    let sent_request_tail = sent_tail.and_then(|tail| paired.iter().rposition(|m| *m == tail));
    Finalized { transcript: paired, response_preserved: true, user_turn_preserved: true, sent_request_tail }
}

/// The stored mark of a row `recover_after_restart` wrote (`meta.restartRecovery`, FORMAT.md §5.2). Only the recovery writes it;
/// a run's rows, Node's rows and the other interruption path never carry it, so it is the one fact recovery reads of a row.
const RECOVERY_MARK: &str = "restartRecovery";

fn written_by_recovery(row: &serde_json::Value) -> bool {
    row.pointer(&format!("/meta/{RECOVERY_MARK}")) == Some(&serde_json::Value::Bool(true))
}

/// The row as a client or a hook sees it: the stored recovery mark is the core's own provenance and no field of Node's row.
pub fn without_recovery_mark(row: &mut serde_json::Value) {
    let Some(object) = row.as_object_mut() else { return };
    if let Some(meta) = object.get_mut("meta").and_then(serde_json::Value::as_object_mut) {
        meta.shift_remove(RECOVERY_MARK);
        if meta.is_empty() {
            object.shift_remove("meta");
        }
    }
}

/// A row whose `meta` is a bare source name (a skill body, a hook row) keeps that source in the object the mark needs.
fn set_meta_mark(body: &mut serde_json::Value, key: &str) {
    if let Some(object) = body.as_object_mut() {
        let meta = object.entry("meta").or_insert_with(|| serde_json::json!({}));
        if let serde_json::Value::String(source) = meta {
            *meta = serde_json::json!({ "source": source.clone() });
        }
        if let Some(meta) = meta.as_object_mut() {
            meta.insert(key.into(), serde_json::Value::Bool(true));
        }
    }
}

/// Stamps `meta.sentRequestTail` on the stored row a cut request ended with ([`Finalized::sent_request_tail`]).
pub fn mark_sent_request_tail(body: &mut serde_json::Value) {
    set_meta_mark(body, "sentRequestTail");
}

/// One row of a turn recovered after the process died in it.
#[derive(Debug, PartialEq)]
pub enum RecoveredRow {
    /// The stored row at `index`, as stored (with `meta.sentRequestTail` when the request ended with it).
    Kept { index: usize, body: serde_json::Value },
    /// A row the recovery adds: an unconfirmed tool result, or the restart line.
    New { role: &'static str, body: serde_json::Value },
}

/// Node's restart recovery of a turn the process died in (`recoverTurnCheckpoint`, `finalizeInterruptedTurn` with
/// `process-crash`): an unconfirmed result for each unanswered call, the restart line, and `sentRequestTail` on the row
/// the request ended with. `rows` are the stored model rows of the context. The core keeps no partial stream, so the
/// cut turn is what its committed rows show: it had started a response when a row follows its prompt, and was in its
/// tool phase when the last row is a call batch.
pub fn recover_after_restart(rows: &[serde_json::Value]) -> Result<Vec<RecoveredRow>, String> {
    let known = rows.iter().map(crate::message_row::message_of).collect::<Result<Vec<_>, _>>()?;
    let recovery_start = rows.iter().rposition(|row| !written_by_recovery(row)).map_or(0, |last| last + 1);
    let last = known[..recovery_start].last();
    let finalized = finalize_interrupted_turn(Interrupted {
        transcript: known[..recovery_start].to_vec(),
        current_user_text: String::new(),
        response_started: last.is_some_and(|message| message.role() != Role::User),
        partial_assistant: String::new(),
        partial_reasoning: String::new(),
        observed_tool_calls: Vec::new(),
        observed_tool_results: Vec::new(),
        phase: if last.is_some_and(|message| !message.assistant_call_ids().is_empty()) { Phase::Tools } else { Phase::Streaming },
        reason: AbortReason::ProcessCrash,
    });
    let mut out = Vec::with_capacity(finalized.transcript.len());
    for (index, message) in finalized.transcript.iter().enumerate() {
        let tail = finalized.sent_request_tail == Some(index);
        let stamp = |mut body: serde_json::Value| {
            if tail {
                mark_sent_request_tail(&mut body);
            }
            body
        };
        let saved = |was: &AgentMessage| {
            index >= recovery_start
                && was.role() == message.role()
                && if was.role() == Role::Tool { was.tool_call_id() == message.tool_call_id() } else { was.text() == message.text() }
        };
        if known.get(index).is_some_and(|was| was == message || saved(was)) {
            out.push(RecoveredRow::Kept { index, body: stamp(rows[index].clone()) });
        } else {
            let role = match message.role() {
                Role::Assistant => "assistant",
                Role::Tool => "tool",
                _ => "user",
            };
            let mut body = stamp(crate::message_row::row_of(message));
            set_meta_mark(&mut body, RECOVERY_MARK);
            out.push(RecoveredRow::New { role, body });
        }
    }
    Ok(out)
}

fn append_observed_output(
    messages: &mut Vec<AgentMessage>,
    partial_assistant: &str,
    partial_reasoning: &str,
    observed_calls: Vec<ToolCall>,
    observed_results: &[AgentMessage],
    unanswered: &str,
) {
    let represented: Vec<String> = messages.iter().flat_map(AgentMessage::assistant_call_ids).collect();
    let unrepresented: Vec<ToolCall> = observed_calls.into_iter().filter(|call| !call.id.is_empty() && !represented.contains(&call.id)).collect();
    if !partial_assistant.is_empty() || !partial_reasoning.is_empty() || !unrepresented.is_empty() {
        let mut assistant = AgentMessage::assistant(partial_assistant, unrepresented);
        if !partial_reasoning.is_empty() {
            assistant.reasoning = Some(partial_reasoning.to_owned());
        }
        messages.push(assistant);
    }
    let mut answered: Vec<String> = messages.iter().filter(|m| m.role() == Role::Tool).filter_map(|m| m.tool_call_id().map(str::to_owned)).collect();
    for result in observed_results {
        let Some(id) = result.tool_call_id() else {
            continue;
        };
        if answered.iter().any(|a| a == id) {
            continue;
        }
        answered.push(id.to_owned());
        // `recordToolResult` keeps of an early notice its role, content, call id and kind (an error flag stands for the kind it
        // lacks), nothing more (`turn-interruption.mjs:291`); here also the background task a call handed on names, and the
        // tool definitions a loading call brought, which its text tells the model it has: those the transcript does not hold
        // already, as a finished batch keeps them.
        let kind = result.tool_kind.or(result.message.is_error.then_some(ToolKind::Error));
        let mut kept = AgentMessage::tool_result(id, result.message.content.clone(), kind.unwrap_or(ToolKind::Normal));
        kept.tool_kind = kind;
        kept.message.native_tool_search = result.message.native_tool_search.clone().and_then(|native| NativeDefinitions::held(&*messages).take_new(native));
        kept.tool_meta.clone_from(&result.tool_meta);
        messages.push(kept);
    }
    let all_calls: Vec<String> = messages.iter().flat_map(AgentMessage::assistant_call_ids).collect();
    for id in all_calls {
        if answered.contains(&id) {
            continue;
        }
        messages.push(AgentMessage::tool_text(id.clone(), unanswered, ToolKind::Error));
        answered.push(id);
    }
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::JsonValue;

    use super::*;

    fn input(transcript: Vec<AgentMessage>) -> Interrupted {
        Interrupted {
            transcript,
            current_user_text: "go".into(),
            response_started: true,
            partial_assistant: String::new(),
            partial_reasoning: String::new(),
            observed_tool_calls: Vec::new(),
            observed_tool_results: Vec::new(),
            phase: Phase::Streaming,
            reason: AbortReason::UserCancel,
        }
    }

    /// A call that went on in the background as a message took the turn over stays answered by its task, never as cancelled.
    #[test]
    fn a_handed_on_call_keeps_the_task_it_names() {
        let generate = ToolCall { id: "c1".into(), name: "media".into(), arguments: JsonValue::Null, native_type: None };
        let mut answer = AgentMessage::tool_text("c1", "background task\ntask_id: task_call_1", ToolKind::Normal);
        answer.tool_meta = Some(serde_json::json!({ "code": "shell-report", "executionId": "task_call_1" }));
        let mut turn = input(vec![AgentMessage::user("go"), AgentMessage::assistant("", vec![generate])]);
        turn.phase = Phase::Tools;
        turn.reason = AbortReason::Interrupt;
        turn.observed_tool_results = vec![answer.clone()];
        let done = finalize_interrupted_turn(turn);
        let kept = done.transcript.last().unwrap();
        assert_eq!((kept.text(), &kept.tool_meta), (answer.text(), &answer.tool_meta));
    }

    /// A tool loaded again, settled as the turn is stopped, brings no definition the transcript or an earlier result of the same
    /// batch holds: as in a finished batch, the next request would name it twice.
    #[test]
    fn a_repeated_load_cut_with_its_turn_brings_no_definition_twice() {
        let load = |id: &str| ToolCall { id: id.into(), name: "load_tool".into(), arguments: JsonValue::Null, native_type: None };
        let loaded = |id: &str, tools: &[&str]| {
            let mut result = AgentMessage::tool_text(id, "Loaded deferred tools", ToolKind::Normal);
            let definitions: Vec<_> = tools.iter().map(|name| serde_json::json!({ "type": "function", "name": name })).collect();
            result.message.native_tool_search = Some(serde_json::json!({ "provider": "openai", "toolReferences": tools, "openaiTools": definitions }));
            result
        };
        let mut turn = input(vec![
            AgentMessage::user("go"),
            AgentMessage::assistant("", vec![load("c1")]),
            loaded("c1", &["office"]),
            AgentMessage::assistant("", vec![load("c2"), load("c3"), load("c4")]),
        ]);
        turn.phase = Phase::Tools;
        turn.observed_tool_results = vec![loaded("c2", &["office"]), loaded("c3", &["office", "media"]), loaded("c4", &["media"])];
        let done = finalize_interrupted_turn(turn);
        let brought: Vec<_> = done.transcript.iter().filter_map(|m| m.message.native_tool_search.as_ref()).map(|n| n["toolReferences"].clone()).collect();
        assert_eq!(brought, [serde_json::json!(["office"]), serde_json::json!(["media"])]);
    }

    #[test]
    fn thinking_only_cancel_rewinds_the_prompt() {
        let mut turn = input(vec![AgentMessage::user("earlier"), AgentMessage::user("go")]);
        turn.partial_reasoning = "hmm".into();
        let done = finalize_interrupted_turn(turn);
        assert_eq!(done.transcript.len(), 1);
        assert!(!done.user_turn_preserved && !done.response_preserved);
    }

    /// The rows the run commits after the prompt before its first send are no answer: a stop while the model only thought still
    /// hands the prompt back, and those rows leave with it.
    #[test]
    fn thinking_only_cancel_after_the_runs_own_rows_rewinds_the_prompt() {
        let selected = ToolCall { id: "skill-selection-1".into(), name: "Skill".into(), arguments: JsonValue::Null, native_type: None };
        let mut selection = AgentMessage::assistant("", vec![selected]);
        selection.source = Some(crate::message::Source::SkillSelection);
        let mut turn = input(vec![
            AgentMessage::user("earlier"),
            AgentMessage::user("go"),
            AgentMessage::sourced(
                crate::message::Source::SkillContext,
                "<system-reminder>\nExplicit skill selection result:\nLoaded skill: a\n</system-reminder>",
            ),
            selection,
            AgentMessage::tool_text("skill-selection-1", "Loaded skill: b", ToolKind::Normal),
            AgentMessage::sourced(crate::message::Source::SkillUpdateNotice, "<system-reminder>skill c changed</system-reminder>"),
        ]);
        turn.partial_reasoning = "hmm".into();
        let done = finalize_interrupted_turn(turn);
        assert_eq!(done.transcript.iter().map(AgentMessage::text).collect::<Vec<_>>(), ["earlier"]);
        assert!(!done.user_turn_preserved && !done.response_preserved);
    }

    #[test]
    fn partial_text_is_kept_with_the_interruption_marker() {
        let mut turn = input(vec![AgentMessage::user("go")]);
        turn.partial_assistant = "half an ans".into();
        let done = finalize_interrupted_turn(turn);
        let texts: Vec<String> = done.transcript.iter().map(AgentMessage::text).collect();
        assert_eq!(texts, ["go", "half an ans", INTERRUPT_MESSAGE]);
        assert_eq!(done.sent_request_tail, Some(0), "killed with the request on the wire: the prompt is the sent tail");
    }

    #[test]
    fn the_marker_follows_the_reason_and_phase() {
        let marker = |reason, phase| interruption_marker(reason, phase);
        assert_eq!(marker(AbortReason::Interrupt, Phase::Streaming), None);
        assert_eq!(marker(AbortReason::ProviderError, Phase::Tools), None);
        assert_eq!(marker(AbortReason::ProcessCrash, Phase::Tools), Some(PROCESS_RESTART_INTERRUPT_MESSAGE));
        assert_eq!(marker(AbortReason::UserCancel, Phase::Streaming), Some(INTERRUPT_MESSAGE));
        assert_eq!(marker(AbortReason::TurnAbort, Phase::Tools), Some(INTERRUPT_MESSAGE_FOR_TOOL_USE));
        assert_eq!(marker(AbortReason::Other, Phase::Tools), Some(SESSION_INTERRUPT_MESSAGE));
    }

    #[test]
    fn an_abort_carries_its_typed_reason_from_the_name_node_gives_it() {
        use crate::cancel::{Abort, CLI_ABORT, Cancel};
        assert_eq!(Abort::runtime_abort("s", CLI_ABORT).reason, AbortReason::CliAbort);
        assert_eq!(Abort::close_session("s", "cli-agent-close").reason, AbortReason::Other);
        assert_eq!(Abort::runtime_abort("s", "user-cancel-keep-prompt").reason, AbortReason::UserCancelKeepPrompt);
        assert_eq!(Abort::runtime_abort("s", "interrupt").reason, AbortReason::Interrupt);
        assert_eq!(Abort::runtime_close("s", "cli-exit").reason, AbortReason::Other);
        let signal = Cancel::new();
        signal.abort_with(&Abort::abort_session_turn("s", "user-cancel"));
        signal.abort_with(&Abort::close_session("s", "cli-agent-close"));
        assert_eq!(
            (signal.close_reason(), Abort::of_signal(&signal).reason),
            (AbortReason::UserCancel, AbortReason::UserCancel),
            "the first abort keeps its reason"
        );
        let bare = Cancel::new();
        bare.abort("parent aborted");
        assert_eq!(bare.close_reason(), AbortReason::Unnamed, "a source with no close reason is Node's null reason");
    }
    #[test]
    fn a_stop_in_the_tool_phase_stamps_no_sent_tail() {
        let mut turn = input(vec![AgentMessage::user("go")]);
        turn.partial_assistant = "x".into();
        turn.phase = Phase::Tools;
        assert_eq!(finalize_interrupted_turn(turn).sent_request_tail, None);
    }

    #[test]
    fn unanswered_calls_are_closed_as_cancelled() {
        let call = ToolCall { id: "c1".into(), name: "shell".into(), arguments: JsonValue::Null, native_type: None };
        let mut turn = input(vec![AgentMessage::user("go"), AgentMessage::assistant("", vec![call])]);
        turn.phase = Phase::Tools;
        let done = finalize_interrupted_turn(turn);
        let last_two: Vec<String> = done.transcript[2..].iter().map(AgentMessage::text).collect();
        assert_eq!(last_two, [INTERRUPTED_TOOL_RESULT, INTERRUPT_MESSAGE_FOR_TOOL_USE]);
        assert_eq!(done.transcript[2].tool_kind, Some(ToolKind::Error));
    }

    fn recovered(result: serde_json::Value) -> Vec<RecoveredRow> {
        let rows = [
            serde_json::json!({ "role": "user", "content": "go" }),
            serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c1", "name": "read", "arguments": {} }] }),
            result,
        ];
        recover_after_restart(&rows).unwrap()
    }

    /// A tool that really returned the text `Cancelled`, the process killed with the next request on the wire: Node's checkpoint
    /// holds the real result, which the request ended with, so it is kept and stamped `sentRequestTail`.
    #[test]
    fn a_real_cancelled_result_is_the_sent_tail_not_a_recovery_row() {
        let timing = serde_json::json!({ "dispatchStartedAt": 1, "executionStartedAt": 2, "executionCompletedAt": 3, "postprocessStartedAt": 4, "resultCompletedAt": 5 });
        let rows = recovered(serde_json::json!({ "role": "tool", "content": "Cancelled", "toolCallId": "c1", "toolTiming": timing }));
        let [_, _, RecoveredRow::Kept { index: 2, body }, RecoveredRow::New { role: "user", .. }] = &rows[..] else { panic!("{rows:?}") };
        assert_eq!(body["meta"]["sentRequestTail"], true);
        assert_eq!(body["content"], "Cancelled");
    }

    /// A result an earlier, cut recovery saved (it carries the recovery's mark) is derived again, whole, and is no sent tail: the
    /// request ended with the call, not with it.
    #[test]
    fn a_cancelled_result_a_cut_recovery_saved_is_derived_again() {
        let rows = recovered(
            serde_json::json!({ "role": "tool", "content": "Cancelled", "toolCallId": "c1", "toolKind": "error", "meta": { "restartRecovery": true } }),
        );
        let [_, _, RecoveredRow::Kept { index: 2, body }, RecoveredRow::New { role: "user", .. }] = &rows[..] else { panic!("{rows:?}") };
        assert!(body.pointer("/meta/sentRequestTail").is_none(), "{body}");
    }

    fn bodies(rows: &[RecoveredRow]) -> Vec<serde_json::Value> {
        rows.iter()
            .map(|row| match row {
                RecoveredRow::Kept { body, .. } | RecoveredRow::New { body, .. } => body.clone(),
            })
            .collect()
    }

    #[test]
    fn recovery_never_touches_a_row_it_did_not_write() {
        let timing = serde_json::json!({ "dispatchStartedAt": 1, "executionStartedAt": 2, "executionCompletedAt": 3, "postprocessStartedAt": 4, "resultCompletedAt": 5 });
        let mut shapes = 0;
        for text in ["Cancelled", "ok", "", "Denied by the user", "[Request interrupted by process restart]"] {
            for with_timing in [false, true] {
                for kind in [None, Some("normal"), Some("cache-hit"), Some("error"), Some("skipped")] {
                    for flagged in [false, true] {
                        let mut result = serde_json::json!({ "role": "tool", "content": text, "toolCallId": "c1" });
                        if with_timing {
                            result["toolTiming"] = timing.clone();
                        }
                        if let Some(kind) = kind {
                            result["toolKind"] = kind.into();
                        }
                        if flagged {
                            result["isError"] = true.into();
                        }
                        shapes += 1;
                        let stored = vec![
                            serde_json::json!({ "role": "user", "content": "go" }),
                            serde_json::json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c1", "name": "read", "arguments": {} }] }),
                            result.clone(),
                        ];
                        let first = recover_after_restart(&stored).unwrap();
                        let [_, _, RecoveredRow::Kept { index: 2, body }, RecoveredRow::New { role: "user", .. }] = &first[..] else {
                            panic!("{result}: {first:?}")
                        };
                        let mut want = result.clone();
                        want["meta"] = serde_json::json!({ "sentRequestTail": true });
                        assert_eq!(body, &want, "{result}");
                        let done = bodies(&first);
                        // Killed after the restart line alone, or with it and the stamped row replaced.
                        let mut states = vec![stored.clone(), [stored.clone(), vec![done[3].clone()]].concat(), done.clone()];
                        states.push([vec![done[0].clone(), done[1].clone()], vec![done[2].clone()], vec![done[3].clone()]].concat());
                        for state in states {
                            assert_eq!(bodies(&recover_after_restart(&state).unwrap()), done, "{result}: from {state:?}");
                        }
                    }
                }
            }
        }
        assert_eq!(shapes, 5 * 2 * 5 * 2);
    }

    /// The same for a call batch the kill left unanswered: the recovery's own results are
    /// derived again, and a real result of another call in the batch is kept.
    #[test]
    fn a_batch_cut_in_the_tool_phase_recovers_to_the_same_rows_from_every_cut() {
        let calls = serde_json::json!([{ "id": "c1", "name": "read", "arguments": {} }, { "id": "c2", "name": "read", "arguments": {} }]);
        let stored = vec![
            serde_json::json!({ "role": "user", "content": "go" }),
            serde_json::json!({ "role": "assistant", "content": "", "toolCalls": calls }),
            serde_json::json!({ "role": "tool", "content": "Cancelled", "toolCallId": "c1" }),
        ];
        let first = recover_after_restart(&stored).unwrap();
        let done = bodies(&first);
        assert_eq!(done[2]["content"], "Cancelled", "the first tool returned a real result");
        assert_eq!(done[3]["toolCallId"], "c2");
        assert_eq!(done[3]["content"], RESTART_TOOL_RESULT);
        let added: Vec<serde_json::Value> =
            first.iter().filter_map(|row| if let RecoveredRow::New { body, .. } = row { Some(body.clone()) } else { None }).collect();
        assert!(added.len() >= 2, "{first:?}");
        for cut in 0..=added.len() {
            let state = [stored.clone(), added[..cut].to_vec()].concat();
            assert_eq!(bodies(&recover_after_restart(&state).unwrap()), done, "cut after {cut} rows");
        }
    }

    #[test]
    fn a_non_user_stop_keeps_the_prompt() {
        let mut turn = input(vec![AgentMessage::user("go")]);
        turn.response_started = false;
        turn.reason = AbortReason::Other;
        let done = finalize_interrupted_turn(turn);
        assert_eq!(done.transcript.len(), 1);
        assert!(done.user_turn_preserved);
    }
}
