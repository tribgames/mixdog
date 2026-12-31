use mixdog_core_session::session::prompt_notice::Revisions;
use mixdog_core_session::session::reminders;
use mixdog_core_session::session::thread_switches::mode_notice_text;
use mixdog_store::schema::record::Header;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::deferred;
use super::listing;
use super::listing::AgentEntry;

/// The input row is a failed message resent as it is: the actor stamps the completions it recorded.
pub fn is_retained(body: &Value) -> bool {
    body.pointer("/meta/transcript/previousCompletions").is_some()
}

use mixdog_js::truthy;

fn text_block(text: &str) -> Vec<Value> {
    if text.is_empty() { Vec::new() } else { vec![json!({ "type": "text", "text": text })] }
}

/// `stripRuntimeUserContext(message)`: the content without the producer's own prefix and suffix, or `None` when there is
/// no context or its boundaries are stale.
fn stripped(content: &Value, role: Option<&Value>, context: Option<&Value>) -> Option<Value> {
    if role.and_then(Value::as_str) != Some("user") {
        return None;
    }
    let context = context?;
    let (prefix, suffix) = (context.get("prefix")?.as_str()?, context.get("suffix")?.as_str()?);
    match content {
        Value::String(text) => {
            if text.len() < prefix.len() + suffix.len() || !text.starts_with(prefix) || !text.ends_with(suffix) {
                return None;
            }
            Some(Value::String(text[prefix.len()..text.len() - suffix.len()].to_owned()))
        }
        Value::Array(parts) => {
            let block = |part: Option<&Value>, want: &str| {
                part.is_some_and(|part| part.get("type").and_then(Value::as_str) == Some("text") && part.get("text").and_then(Value::as_str) == Some(want))
            };
            if (!prefix.is_empty() && !block(parts.first(), prefix))
                || (!suffix.is_empty() && !block(parts.last(), suffix))
                || parts.len() < usize::from(!prefix.is_empty()) + usize::from(!suffix.is_empty())
            {
                return None;
            }
            Some(Value::Array(parts[usize::from(!prefix.is_empty())..parts.len() - usize::from(!suffix.is_empty())].to_vec()))
        }
        _ => None,
    }
}

/// The staged reminders the message's suffix already says as they stand now: the retry tells them, so it acknowledges
/// them. One staged or reworded since is not in it and stays pending.
fn told_reminders(message: &Value, header: &Header, mode_instructions: Option<&str>) -> Revisions {
    // A bare or trimmed prompt may still record the context it no longer carries.
    let context = message.pointer("/meta/runtimeUserContext");
    if message.get("content").and_then(|content| stripped(content, message.get("role"), context)).is_none() {
        return Revisions::default();
    }
    let suffix = message.pointer("/meta/runtimeUserContext/suffix").and_then(Value::as_str).unwrap_or_default();
    let staged = |notice: Option<reminders::Notice>| notice.filter(|notice| suffix.contains(&notice.content)).and_then(|notice| notice.revision);
    let orchestration = reminders::orchestration_notice(header).and_then(|mode| {
        let content = mode.overlay.or_else(|| mode_instructions.map(|instructions| mode_notice_text(&mode.mode, true, &[], instructions)))?;
        mode.revision.filter(|_| suffix.contains(&content))
    });
    Revisions {
        settings: message.pointer("/meta/promptSettingsNoticeRevision").filter(|revision| truthy(revision)).and_then(Value::as_i64),
        workflow: staged(reminders::workflow_notice(header)),
        orchestration,
        workspace: staged(reminders::workspace_notice(header)),
        setup: staged(reminders::setup_notice(header)),
        deferred: deferred::notice(header).filter(|delta| suffix.contains(&delta.content)).map(|delta| delta.revision),
    }
}

/// `withAgentListingNotice(session, index, message, current)`, and the revisions the retried turn acknowledges (the
/// reminders the message carried). `prior` is the history before the message; `current` the agents enabled now;
/// `mode_instructions` as in [`super::Facts`].
pub fn resubmit(
    message: &Value,
    header: &Header,
    prior: &[Value],
    current: Option<&[AgentEntry]>,
    mode_instructions: Option<&str>,
) -> Result<(Value, Revisions), String> {
    let revisions = told_reminders(message, header, mode_instructions);
    // The conversation as it stands, the message included: what it was told counts.
    let mut held = prior.to_vec();
    held.push(message.clone());
    let Some(notice) = listing::notice(header, &held, current) else { return Ok((message.clone(), revisions)) };
    let net = listing::notice(header, prior, current);

    let mut meta: Map<String, Value> = message.get("meta").and_then(Value::as_object).cloned().unwrap_or_default();
    meta.shift_remove("agentListing");
    let content = message.get("content").ok_or_else(|| "the retained message has no content".to_owned())?;
    // `owned` is read off the stripped message's meta: an intact context comes off it, so the message's own prefix and
    // suffix are put back around the stripped content; a stale one stays in the meta, so nothing is owned.
    let (inner, prefix, owned_suffix) = match stripped(content, message.get("role"), meta.get("runtimeUserContext")) {
        Some(inner) => {
            let own = |key: &str| meta.get("runtimeUserContext").and_then(|context| context.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned();
            let owned = (inner, own("prefix"), own("suffix"));
            meta.shift_remove("runtimeUserContext");
            owned
        }
        None => (content.clone(), String::new(), String::new()),
    };
    let suffix = format!("{owned_suffix}\n\n{}", notice.content);
    let content = match inner {
        Value::String(text) => Value::String(format!("{prefix}{text}{suffix}")),
        Value::Array(parts) => Value::Array(text_block(&prefix).into_iter().chain(parts).chain(text_block(&suffix)).collect()),
        other => Value::String(format!("{prefix}{}{suffix}", mixdog_js::value_to_string(&other))),
    };
    if let Some(net) = net {
        meta.insert("agentListing".into(), net.meta);
    }
    meta.insert("runtimeUserContext".into(), json!({ "prefix": prefix, "suffix": suffix }));
    let mut resent = message.clone();
    resent["content"] = content;
    resent["meta"] = Value::Object(meta);
    Ok((resent, revisions))
}
