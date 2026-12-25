//! The agent tool family: action and response titles, the parenthesized summary and the bridge-envelope response detection
//! (`shared/tool-card-model/agent-surface.mjs`).

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::js_to_lowercase;
use mixdog_js::js_trim;
use mixdog_js::js_words;
use mixdog_js::number_to_string;
use serde_json::Value;

use crate::errors::err_text::background_task_failure_status_label;
use crate::tool_primitives::field;
use crate::tool_primitives::picked_text;
use crate::tool_primitives::text_or_empty;
use crate::tool_primitives::title_word;
use crate::tool_primitives::truthy;
use crate::tool_status::leading_result_block;
use mixdog_protocol::text_class::parse_task_notification;

static SEPARATORS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[\s_]+", ""));
static NAME_DELIMITERS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[_-]+", ""));
static ENVELOPE_TAG: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"^</?(?:final-answer|task-id|tool-use-id|output-file|result|status|summary|usage|total_tokens|tool_uses|duration_ms|worktree|worktreePath|worktreeBranch)[^>]*>$",
        "i",
    )
});
static ENVELOPE_HEAD_FIELD: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"^(?:agent task|background task|agent message queued\b|agent close:|task_id|surface|operation|label|status|type|target|agent|preset|model|effort|fast|limits|started|finished|error|notification|queueDepth):?\s*",
        "i",
    )
});
static ENVELOPE_START: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^(?:agent task:|background task\b|agent message queued\b|agent close:)", "i"));
static ENVELOPE_COUNTS: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:agents|tasks):\s*\d", "i"));
static ENVELOPE_NONE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\(no agents or tasks\)$", "i"));
static ENVELOPE_TASK_ID: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^task_id:\s*\S+", "im"));
static ENVELOPE_SURFACE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:surface|operation|status):\s*", "im"));
static AGENT_RESULT_LINE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^agent result\b", "i"));
static NULLISH_LINE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:undefined|null)$", "i"));
static COUNTS_HEAD: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^(?:agents|tasks):\s*", "i"));
static LIST_ITEM: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^-\s+\S+", "i"));
static BARE_STATUS_LINE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled)(?:\s*·\s*task_id:\s*\S+)?$", "i"));

/// `isAgentTool`.
pub fn is_agent_tool(normalized_name: &str) -> bool {
    normalized_name == "agent"
}

/// `SKILL_SURFACE_NAMES`.
pub const SKILL_SURFACE_NAMES: [&str; 5] = ["skill", "skill_execute", "skill_view", "skills_list", "use_skill"];

/// `titleizeAgentName`: the display name of an agent id ("heavy-worker" is "Heavy Worker").
pub fn titleize_agent_name(value: &str) -> String {
    let text = js_trim(value);
    if text.is_empty() {
        return String::new();
    }
    let key = SEPARATORS.replace_all_with(&js_to_lowercase(text), |_| "-".to_owned());
    match key.as_str() {
        "maintainer" => return "Maintainer".to_owned(),
        "worker" => return "Worker".to_owned(),
        "heavy-worker" => return "Heavy Worker".to_owned(),
        "reviewer" => return "Reviewer".to_owned(),
        _ => {}
    }
    let spaced = NAME_DELIMITERS.replace_all_with(text, |_| " ".to_owned());
    js_words(&spaced).map(title_word).collect::<Vec<_>>().join(" ")
}

/// `agentCallTag`: the tag of the agent a call names, as its arguments give it, else as its result does; empty when neither
/// tells.
pub fn agent_call_tag(args: &Value, result_text: &str) -> String {
    let own = js_trim(&text_or_empty(field(args, "tag"))).to_owned();
    if !own.is_empty() {
        return own;
    }
    let text = js_trim(result_text);
    let told = leading_result_block(text).lines().find_map(|line| {
        let target = || line.strip_prefix("target: ").map(|target| target.split_once(" sess_").map_or(target, |(tag, _)| tag));
        line.strip_prefix("tag: ").or_else(target).map(|tag| js_trim(tag).to_owned())
    });
    let tag = told.or_else(|| parse_task_notification(text).map(|notification| notification.tag)).unwrap_or_default();
    if tag == "-" { String::new() } else { tag }
}
/// `isAgentResponseResult`: a response is a completion notification (envelope or explicit result type); status and read
/// checks never become one, whatever text their result carries.
pub fn is_agent_response_result(args: &Value, result_text: &str) -> bool {
    if js_to_lowercase(&picked_text(args, &["action", "type"])) == "result" {
        return true;
    }
    parse_task_notification(js_trim(result_text)).is_some()
}

/// `agentCallTitle`: what a call of the agent tool did, whoever the agent was ([`agent_call_tag`]); empty for an action
/// without a title.
pub fn agent_call_title(args: &Value, result_text: &str, count: f64) -> String {
    if is_agent_response_result(args, result_text) {
        return if count > 1.0 { format!("{} agent replies", number_to_string(count)) } else { "Agent reply".to_owned() };
    }
    match js_to_lowercase(&picked_text(args, &["action", "type"])).as_str() {
        // The runtime treats an omitted action/type as "spawn".
        "" | "spawn" | "send" => "Agent call",
        "cancel" | "close" => "Stop agent",
        "list" => "List agents",
        "status" => "Check agent status",
        "read" => "Check agent result",
        "cleanup" => "Clean up agents",
        "integrate" => "Merge agent changes",
        _ => "",
    }
    .to_owned()
}
fn is_bridge_envelope(text: &str) -> bool {
    ENVELOPE_START.is_match(text)
        || ENVELOPE_COUNTS.is_match(text)
        || ENVELOPE_NONE.is_match(text)
        || (ENVELOPE_TASK_ID.is_match(text) && ENVELOPE_SURFACE.is_match(text))
}

/// True when a bridge envelope carries a line the model actually authored.
fn envelope_has_response_line(text: &str) -> bool {
    let mut saw_blank = false;
    for line in text.split('\n') {
        let trimmed = js_trim(line);
        if trimmed.is_empty() {
            saw_blank = true;
            continue;
        }
        if AGENT_RESULT_LINE.is_match(trimmed) || NULLISH_LINE.is_match(trimmed) || ENVELOPE_TAG.is_match(trimmed) {
            continue;
        }
        if !saw_blank && ENVELOPE_HEAD_FIELD.is_match(trimmed) {
            continue;
        }
        if !saw_blank && COUNTS_HEAD.is_match(trimmed) {
            continue;
        }
        if ENVELOPE_NONE.is_match(trimmed) {
            continue;
        }
        if !saw_blank && LIST_ITEM.is_match(trimmed) {
            continue;
        }
        return true;
    }
    false
}

/// `hasAgentResponseResult`: whether the result carries a response beyond the status envelope.
pub fn has_agent_response_result(value: &str) -> bool {
    let text = js_trim(value);
    if text.is_empty() {
        return false;
    }
    if let Some(notification) = parse_task_notification(text) {
        return !notification.result.is_empty();
    }
    if NULLISH_LINE.is_match(text) || BARE_STATUS_LINE.is_match(text) {
        return false;
    }
    if !is_bridge_envelope(text) {
        return true;
    }
    envelope_has_response_line(text)
}

/// `agentTerminalDetail`: "Finished · 12s", "Cancelled", or the compact failure label.
pub fn agent_terminal_detail(status: Option<&Value>, is_error: bool, elapsed: &str, error: Option<&Value>) -> String {
    let failure = if is_error && truthy(error) { background_task_failure_status_label(status, error, "agent", None) } else { String::new() };
    if !failure.is_empty() {
        return failure;
    }
    let s = js_to_lowercase(&text_or_empty(status));
    let word = if s.contains("cancel") {
        "Cancelled"
    } else if s.contains("error") || s.contains("fail") || s.contains("killed") || s.contains("timeout") || is_error {
        "Failed"
    } else if s.contains("done") || s.contains("success") || s.contains("complete") || s.contains("closed") {
        "Finished"
    } else {
        ""
    };
    // The unified ` · <time>` convention.
    if word.is_empty() {
        String::new()
    } else if elapsed.is_empty() {
        word.to_owned()
    } else {
        format!("{word} \u{b7} {elapsed}")
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn agent_names_are_titleized() {
        assert_eq!(titleize_agent_name("heavy_worker"), "Heavy Worker");
        assert_eq!(titleize_agent_name(" my-custom_agent "), "My Custom Agent");
        assert_eq!(titleize_agent_name(""), "");
    }

    #[test]
    fn a_tag_comes_from_the_arguments_or_the_answer() {
        let told = |result: &str| agent_call_tag(&json!({}), result);
        assert_eq!(agent_call_tag(&json!({ "tag": " t1 " }), "tag: other"), "t1");
        assert_eq!(told("agent task: t9\nstatus: running\ntarget: notes fix 2 sess_1"), "notes fix 2");
        assert_eq!(told("agent close: ok\ntag: rev\nsessionId: sess_1"), "rev");
        assert_eq!(told("agent task: t9\ntarget: - sess_1"), "");
        assert_eq!(told("The answer.\n\ntag: quoted"), "");
    }
    #[test]
    fn responses_are_told_from_status_envelopes() {
        assert!(!has_agent_response_result(""));
        assert!(!has_agent_response_result("null"));
        assert!(!has_agent_response_result("status: running \u{b7} task_id: T1"));
        assert!(has_agent_response_result("The answer."));
        assert!(!has_agent_response_result("agent task: a1\nstatus: done\nmodel: x"));
        assert!(has_agent_response_result("agent task: a1\nstatus: done\n\nWhat went wrong"));
        assert!(is_agent_response_result(&json!({ "type": "Result" }), ""));
        assert!(!is_agent_response_result(&json!({ "type": "status" }), "plain"));
    }

    #[test]
    fn terminal_details() {
        assert_eq!(agent_terminal_detail(Some(&json!("done")), false, "12s", None), "Finished \u{b7} 12s");
        assert_eq!(agent_terminal_detail(Some(&json!("canceled")), false, "", None), "Cancelled");
        assert_eq!(agent_terminal_detail(None, true, "", None), "Failed");
        assert_eq!(agent_terminal_detail(Some(&json!("running")), false, "", None), "");
    }
}
