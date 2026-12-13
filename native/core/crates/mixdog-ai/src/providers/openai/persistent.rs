//! Persistent reasoning's deadline on the public Responses API: the renewals a request carries, the refusal that is the
//! API refusing tool results sent after the deadline, and how a turn ends when the deadline has run out.

use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// The deadline persistent reasoning runs to; the API takes no other.
pub(super) const DEADLINE: &str = "24h";
/// A deadline is renewed once half of it has passed: at most this much left.
const RENEW_WITHIN_MS: f64 = 12.0 * 60.0 * 60.0 * 1000.0;
/// The reason an incomplete response names, and the stop of a turn that ended at its deadline.
pub const DEADLINE_REASON: &str = "reasoning_deadline_exceeded";
/// What the turn says where it ended at its deadline.
pub const DEADLINE_REACHED: &str = "Persistent deadline reached: the model stopped at the end of its 24-hour reasoning window.";

fn kind(item: &Value) -> &str {
    item.get("type").and_then(Value::as_str).unwrap_or_default()
}

/// The input item that sets persistent reasoning again, renewing its deadline.
pub(super) fn renewal() -> Value {
    json!({"type": "configuration_update", "reasoning": {"experimental": {"persistent": {"deadline": DEADLINE}}}})
}

pub(super) fn is_renewal(item: &Value) -> bool {
    kind(item) == "configuration_update" && item.pointer("/reasoning/experimental/persistent").is_some()
}

/// Whether a request body asks for persistent reasoning.
pub(super) fn requested(body: &Map<String, Value>) -> bool {
    body.get("reasoning").and_then(|r| r.pointer("/experimental/persistent")).is_some()
}

/// A result this client returns for a call the model made (the hosted clock's output is the server's own).
pub(super) fn is_tool_result(item: &Value) -> bool {
    matches!(kind(item), "function_call_output" | "custom_tool_call_output" | "tool_search_output")
}

/// The runtime's statement that a turn ended at its deadline, as a history replays it after the results of the calls the
/// deadline let finish: the assistant's whole text, written by this client and no item of a response.
fn is_deadline_statement(item: &Value) -> bool {
    item.get("role").and_then(Value::as_str) == Some("assistant")
        && item
            .get("content")
            .and_then(Value::as_array)
            .is_some_and(|parts| matches!(parts.as_slice(), [part] if part.get("text").and_then(Value::as_str) == Some(DEADLINE_REACHED)))
}

/// Input the client adds between two responses: tool results, configuration updates, messages of the user's side
/// (instructions given while the model works, a runtime reminder, a tool result's images) and the deadline statement.
fn is_added_input(item: &Value) -> bool {
    is_tool_result(item)
        || kind(item) == "configuration_update"
        || matches!(item.get("role").and_then(Value::as_str), Some("user" | "developer" | "system"))
        || is_deadline_statement(item)
}

/// Where the input added before `end` begins: after the last item of a response before it.
fn added_from(input: &[Value], end: usize) -> usize {
    input[..end].iter().rposition(|item| !is_added_input(item)).map_or(0, |at| at + 1)
}

/// Where a renewal goes in the input added before `end`: right after its last tool result. `None` when that input has no
/// tool result, so it continues no unfinished turn; anything after the results (a reminder, mid-turn instructions) does
/// not change that.
fn renewal_slot(input: &[Value], end: usize) -> Option<usize> {
    let from = added_from(input, end);
    input[from..end].iter().rposition(is_tool_result).map(|at| from + at + 1)
}

/// Whether the input added before `end` already renews the deadline.
fn renewed(input: &[Value], end: usize) -> bool {
    input[added_from(input, end)..end].iter().any(is_renewal)
}

/// The latest cutoff the server reported (`reasoning_deadline`), in ms since the epoch.
fn latest_deadline_ms(input: &[Value]) -> Option<f64> {
    input.iter().rev().filter(|item| kind(item) == "reasoning_deadline").find_map(|item| {
        let ms = mixdog_js::time::date_parse(item.get("deadline")?.as_str()?);
        ms.is_finite().then_some(ms)
    })
}

/// A renewal the server acknowledged (a replayed `reasoning_deadline` of reason `updated`) is sent again where it went,
/// in the input before that response, so a replayed history is the one the server saw.
fn restore_renewals(input: &mut Vec<Value>) {
    let mut at = 0;
    while at < input.len() {
        if kind(&input[at]) == "reasoning_deadline" && input[at].get("reason").and_then(Value::as_str) == Some("updated") {
            let response = input[..at].iter().rposition(is_added_input).map_or(0, |end| end + 1);
            if !renewed(input, response) {
                input.insert(renewal_slot(input, response).unwrap_or(response), renewal());
                at += 1;
            }
        }
        at += 1;
    }
}

/// The renewals of a persistent request's input: those the server acknowledged earlier, and a new one after the tool
/// results that continue a turn whose last reported deadline is half spent or past.
pub(super) fn renew(input: &mut Vec<Value>, now_ms: u64) {
    restore_renewals(input);
    let end = input.len();
    if let Some(slot) = renewal_slot(input, end)
        && !renewed(input, end)
        && latest_deadline_ms(input).is_some_and(|deadline| deadline - now_ms as f64 <= RENEW_WITHIN_MS)
    {
        input.insert(slot, renewal());
    }
}

/// Whether a refusal of tool results sent after the deadline ([`names_late_results`]) is answered by renewing `body`: a
/// persistent request whose tool results continue an unfinished turn with no renewal after them. A known cutoff never
/// gets here: the request renewed it from half way ([`renew`]).
pub(super) fn renewable(body: &Map<String, Value>) -> bool {
    let Some(input) = body.get("input").and_then(Value::as_array).filter(|_| requested(body)) else {
        return false;
    };
    renewal_slot(input, input.len()).is_some() && !renewed(input, input.len())
}

/// Whether `error` is the API refusing tool results sent after the deadline: an HTTP 400 invalid request that names the
/// deadline and no part of the request but those results (`names_other`). A refusal that does not say so is the error it
/// is.
pub(super) fn names_late_results(error: &ProviderError, names_other: bool) -> bool {
    let named = |text: &str| text.to_ascii_lowercase().contains("deadline");
    error.status == Some(400) && error.kind == ErrorKind::InvalidRequest && !names_other && (named(&error.message) || error.code.as_deref().is_some_and(named))
}

/// Adds a renewal after `body`'s tool results; false when its input continues no turn or already renews the deadline.
pub(super) fn add_renewal(body: &mut Map<String, Value>) -> bool {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else {
        return false;
    };
    let end = input.len();
    match renewal_slot(input, end) {
        Some(slot) if !renewed(input, end) => {
            input.insert(slot, renewal());
            true
        }
        _ => false,
    }
}

/// The server's own word that the deadline ran out: the turn ends there.
pub(super) fn ends_turn(error: &ProviderError) -> bool {
    error.code.as_deref() == Some(DEADLINE_REASON)
}

/// The statement a turn ending at its deadline carries, set apart from text the turn already had.
pub(super) fn statement(after_text: bool) -> StreamEvent {
    StreamEvent::TextDelta(if after_text { format!("\n\n{DEADLINE_REACHED}") } else { DEADLINE_REACHED.to_owned() })
}

/// The stop of a turn that ended at its deadline.
pub(super) fn stop() -> StopReason {
    StopReason::Other(DEADLINE_REASON.to_owned())
}
