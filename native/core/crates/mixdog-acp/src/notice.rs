//! The agent's text held back while it may be its own notice of a failure: chat, web search and image generation read
//! the same wire, so they hold, join and settle it alike.

use serde_json::Value;

use crate::preset::Quirks;
use crate::rows;

/// The text held back, with any blank message chunks received after it.
#[derive(Debug)]
pub(crate) struct Held {
    said: String,
    trailing: String,
}

/// What held text is once the agent closes its prompt.
pub(crate) enum HeldEnd {
    /// The agent's notice of its failure: what it tells of.
    Notice(String),
    /// The reply's own text.
    Reply(String),
}

/// The agent's message text `text`: what was held and is now released before it, and whether `text` itself is shown
/// (else it is held). A notice the agent streams in pieces is held as one until it is whole or something else follows.
pub(crate) fn message(held: &mut Option<Held>, quirks: &Quirks, text: &str) -> (Option<String>, bool) {
    if let Some(Held { said, trailing }) = held {
        if text.trim().is_empty() {
            trailing.push_str(text);
            return (None, false);
        }
        let joined = format!("{said}{trailing}{text}");
        if quirks.may_be_quota_notice(&joined) {
            *said = joined;
            trailing.clear();
            return (None, false);
        }
    } else if text.trim().is_empty() {
        return (None, true);
    }
    let released = release(held);
    if quirks.may_be_failure_notice(text) {
        *held = Some(Held { said: text.to_owned(), trailing: String::new() });
        (released, false)
    } else {
        (released, true)
    }
}

/// Any update but a message's text: what was held, released where the update shows the agent went on. A blank thought
/// or content block does not, nor the late update of a call `known` already, which ends earlier work.
pub(crate) fn other(held: &mut Option<Held>, update: &Value, known: impl Fn(&str) -> bool) -> Option<String> {
    held.as_ref()?;
    let goes_on = match update.get("sessionUpdate").and_then(Value::as_str).unwrap_or_default() {
        "agent_message_chunk" => update.get("content").filter(|content| content.get("type").and_then(Value::as_str) != Some("text")).is_some_and(|content| {
            rows::picture(content).is_some()
                || rows::image_fallback_text(content).is_some_and(|text| !text.trim().is_empty())
                || rows::block_text(content).is_some_and(|text| !text.trim().is_empty())
        }),
        "agent_thought_chunk" => thought(update).is_some_and(|text| !text.trim().is_empty()),
        "tool_call" => true,
        "tool_call_update" => !update.get("toolCallId").and_then(Value::as_str).is_some_and(known),
        "plan" => true,
        _ => false,
    };
    if goes_on { release(held) } else { None }
}

/// `update` read into `answer`, a reply gathered as plain text: a message's text as [`message`] tells, anything else
/// releasing what is held as [`other`] tells.
pub(crate) fn gather(held: &mut Option<Held>, quirks: &Quirks, update: &Value, known: impl Fn(&str) -> bool, answer: &mut String) {
    let text = update
        .get("content")
        .filter(|content| {
            update.get("sessionUpdate").and_then(Value::as_str) == Some("agent_message_chunk") && content.get("type").and_then(Value::as_str) == Some("text")
        })
        .and_then(|content| content.get("text").and_then(Value::as_str))
        .filter(|text| !text.is_empty());
    match text {
        Some(text) => {
            let (released, shown) = message(held, quirks, text);
            answer.extend(released);
            if shown {
                answer.push_str(text);
            }
        }
        None => answer.extend(other(held, update, known)),
    }
}

/// What is held, taken as the reply's text.
pub(crate) fn release(held: &mut Option<Held>) -> Option<String> {
    held.take().map(|Held { mut said, trailing }| {
        said.push_str(&trailing);
        said
    })
}

/// What is held, settled once the agent closed its prompt with `answer` (none where it closed with no answer or the
/// prompt was cancelled): its notice where [`Quirks::trailing_failure_notice`] reads one, else the reply's text. The
/// prompt reported its usage where `answer` has a `usage` field (a null one too: only a missing field is none) or the
/// agent streamed it while the prompt ran (`streamed`): a `usage_update` the surface took during the prompt, which an
/// answer that names no usage of its own may follow.
pub(crate) fn end(held: &mut Option<Held>, quirks: &Quirks, answer: Option<&Value>, streamed: bool) -> Option<HeldEnd> {
    if let (Some(Held { said, .. }), Some(answer)) = (held.as_ref(), answer) {
        let usage = streamed || answer.get("usage").is_some();
        let refused = answer.get("stopReason").and_then(Value::as_str) == Some("refusal");
        if let Some(notice) = quirks.trailing_failure_notice(said, usage, refused) {
            *held = None;
            return Some(HeldEnd::Notice(notice));
        }
    }
    release(held).map(HeldEnd::Reply)
}

/// Whether a prompt's stop reason is its cancellation.
pub(crate) fn cancelled(stop_reason: &str) -> bool {
    matches!(stop_reason.trim().to_ascii_lowercase().as_str(), "cancelled" | "canceled" | "aborted")
}

/// The text of a thought update.
pub(crate) fn thought(update: &Value) -> Option<String> {
    update
        .pointer("/content/text")
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
        .or_else(|| update.get("content").and_then(|content| rows::block_text(content).or_else(|| rows::image_fallback_text(content))))
}
