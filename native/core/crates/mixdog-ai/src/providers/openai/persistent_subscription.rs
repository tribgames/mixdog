use std::borrow::Cow;

use chrono::{DateTime, SecondsFormat};
use mixdog_core_api::domain::provider::ModelRequest;
use serde_json::{Map, Value};

use super::config::{CodexPersistent, OpenAiConfig, Route};
use super::effort::EffortProjection;
use super::profile::developer_item;
use crate::effort::PERSISTENT_EFFORT;

const GUIDANCE: &str = "Persistent mode is active for this task. Continue through implementation and verification without waiting for a prompt to resume. When an approach fails, try another viable approach within the user's scope and permissions. Respect stops, approvals and runtime limits. Finish once the requested result is verified or a real blocker requires the user's input. A deadline is an upper bound, not a reason to wait.";
const DISABLED: &str = "disabled";
const CURRENT_TIME: &str = "<current_time>";

pub(super) fn project<'a>(
    config: &OpenAiConfig,
    request: &ModelRequest,
    effort: Option<&'a EffortProjection>,
) -> (Option<Cow<'a, EffortProjection>>, Option<CodexPersistent>) {
    if config.route() != Route::Codex {
        return (effort.map(Cow::Borrowed), None);
    }
    let selected = request.options.effort.as_deref().is_some_and(|level| level.trim().eq_ignore_ascii_case(PERSISTENT_EFFORT));
    let in_history = effort.is_some_and(|p| p.initial_effort == PERSISTENT_EFFORT || p.updates.values().any(|level| level == PERSISTENT_EFFORT));
    if !in_history && (effort.is_some() || !selected) {
        return (effort.map(Cow::Borrowed), None);
    }
    let Some(budget) = config.facts.codex_persistent(&request.model) else {
        // A saved history can outlive the account or model that offered the level.
        return (effort.filter(|_| !in_history).map(Cow::Borrowed), None);
    };
    let projected = match effort {
        Some(projection) => {
            let mut projection = projection.clone();
            for level in std::iter::once(&mut projection.initial_effort).chain(projection.updates.values_mut()) {
                if level == PERSISTENT_EFFORT {
                    DISABLED.clone_into(level);
                }
            }
            projection
        }
        None => EffortProjection { initial_effort: DISABLED.into(), updates: Default::default() },
    };
    let active = projected.updates.last_key_value().map_or(&projected.initial_effort, |(_, effort)| effort) == DISABLED;
    (Some(Cow::Owned(projected)), active.then_some(budget))
}

fn utc(ms: u64) -> Option<String> {
    Some(DateTime::from_timestamp_millis(i64::try_from(ms).ok()?)?.to_rfc3339_opts(SecondsFormat::Secs, true))
}

pub(super) fn add_context(config: &OpenAiConfig, request: &ModelRequest, budget: CodexPersistent, now: u64, body: &mut Map<String, Value>) {
    if !body.get("input").is_some_and(Value::is_array) {
        return;
    }
    let start = request.options.parent_session_id.is_none().then(|| config.context.persistent_start(request, budget, now));
    add_context_with_start(budget, start, now, body);
}

pub(super) fn add_context_with_start(budget: CodexPersistent, start: Option<u64>, now: u64, body: &mut Map<String, Value>) {
    let Some(input) = body.get_mut("input").and_then(Value::as_array_mut) else { return };
    let mut guidance = format!("<persistent_mode>\n{GUIDANCE}");
    if let Some(start) = start
        && let Some(deadline) = start.checked_add(u64::from(budget.budget_seconds) * 1000).and_then(utc)
    {
        guidance.push_str(&format!("\nTask deadline: {deadline}."));
    }
    guidance.push_str("\n</persistent_mode>");
    let after_system = input.iter().take_while(|item| item["role"] == "developer").count();
    input.insert(after_system, developer_item(guidance, true));
    if let Some(time) = utc(now) {
        input.push(developer_item(format!("{CURRENT_TIME}{time}</current_time>"), true));
    }
}

// A socket has already seen this clock reading. It is not a stored transcript row.
pub(super) fn replay_prefix(items: &[Value]) -> &[Value] {
    match items.split_last() {
        Some((last, rest)) if last["role"] == "developer" && last["content"][0]["text"].as_str().is_some_and(|s| s.starts_with(CURRENT_TIME)) => rest,
        _ => items,
    }
}
