//! The prompt a failed turn left unanswered, as a bare retry repeats it (`manager/failed-turn-rewind.mjs`): the row the
//! retry's context drops, and what of that row the retry's own row keeps.

use mixdog_js::js_trim;
use serde_json::Value;

fn is_role(message: &Value, role: &str) -> bool {
    message.get("role").and_then(Value::as_str) == Some(role)
}

fn text_part(part: &Value) -> bool {
    part.is_string() || part.get("type").and_then(Value::as_str) == Some("text")
}

/// `promptContentText` over text-only content.
fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part {
                Value::String(text) => text.clone(),
                part => part.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// `stripRuntimeUserContext(message).content`: the producer's own prefix and suffix come off; a
/// stale boundary leaves the content as stored.
fn stripped_content(message: &Value) -> Value {
    let content = message.get("content").cloned().unwrap_or(Value::Null);
    let context = message.pointer("/meta/runtimeUserContext").filter(|_| is_role(message, "user"));
    let (Some(prefix), Some(suffix)) =
        (context.and_then(|context| context.get("prefix")).and_then(Value::as_str), context.and_then(|context| context.get("suffix")).and_then(Value::as_str))
    else {
        return content;
    };
    match &content {
        Value::String(text) => {
            let (text_len, bounds) = (text.encode_utf16().count(), prefix.encode_utf16().count() + suffix.encode_utf16().count());
            if text_len < bounds || !text.starts_with(prefix) || !text.ends_with(suffix) {
                return content;
            }
            Value::String(text[prefix.len()..text.len() - suffix.len()].to_owned())
        }
        Value::Array(parts) => {
            let block = |part: Option<&Value>, want: &str| {
                part.is_some_and(|part| part.get("type").and_then(Value::as_str) == Some("text") && part.get("text").and_then(Value::as_str) == Some(want))
            };
            if (!prefix.is_empty() && !block(parts.first(), prefix))
                || (!suffix.is_empty() && !block(parts.last(), suffix))
                || parts.len() < usize::from(!prefix.is_empty()) + usize::from(!suffix.is_empty())
            {
                return content;
            }
            Value::Array(parts[usize::from(!prefix.is_empty())..parts.len() - usize::from(!suffix.is_empty())].to_vec())
        }
        _ => content,
    }
}

/// `trailingUnansweredPromptIndex`: the trailing user row `prompt` repeats verbatim; none when
/// the tail was answered, the texts differ, or the stored prompt carries media a text
/// resubmission would lose.
pub fn trailing_unanswered_prompt_index(messages: &[Value], prompt: &str) -> Option<usize> {
    let resubmitted = js_trim(prompt);
    if resubmitted.is_empty() {
        return None;
    }
    let (index, message) = messages.iter().enumerate().rev().find(|(_, message)| !is_role(message, "system"))?;
    if !is_role(message, "user") {
        return None;
    }
    let content = stripped_content(message);
    let text_only = match &content {
        Value::String(_) => true,
        Value::Array(parts) => parts.iter().all(text_part),
        _ => false,
    };
    (text_only && js_trim(&content_text(&content)) == resubmitted).then_some(index)
}

/// The routine fire of the unanswered prompt `content` repeats verbatim: the retry's row is that fire's again, so it is
/// painted as its marker row and not as a message the user typed.
pub(crate) fn repeated_routine_trigger(messages: &[Value], content: &Value) -> Option<Value> {
    let index = trailing_unanswered_prompt_index(messages, &content_text(content))?;
    super::transcript::transcript_rows::normalize_routine_trigger(messages[index].pointer("/meta/transcript/routineTrigger"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_retry_that_repeats_a_routine_fire_keeps_its_trigger() {
        let trigger = json!({ "kind": "schedule", "name": "daily" });
        let fired = json!({ "role": "user", "content": "report the numbers", "meta": { "transcript": { "routineTrigger": trigger } } });
        let history = vec![json!({ "role": "user", "content": "hello" }), json!({ "role": "assistant", "content": "hi" }), fired];
        assert_eq!(repeated_routine_trigger(&history, &json!("report the numbers")), Some(trigger.clone()));
        assert_eq!(repeated_routine_trigger(&history, &json!([{ "type": "text", "text": " report the numbers " }])), Some(trigger));
        // Another text is a new message of the user's, and an answered fire is not retried as itself.
        assert_eq!(repeated_routine_trigger(&history, &json!("Continue from where you left off.")), None);
        let mut answered = history.clone();
        answered.push(json!({ "role": "assistant", "content": "done" }));
        assert_eq!(repeated_routine_trigger(&answered, &json!("report the numbers")), None);
        // A typed prompt carries no trigger to keep.
        assert_eq!(repeated_routine_trigger(&history[..1], &json!("hello")), None);
    }
}
