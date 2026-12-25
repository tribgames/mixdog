//! The header label and the parenthesized arg summary of a single tool card (`shared/tool-card-model/card-header.mjs`).

use std::sync::LazyLock;

use mixdog_js::JsRegex;

use super::CardSurface;
use super::agent_surface::agent_action_summary;
use super::agent_surface::agent_action_title;
use super::agent_surface::agent_response_title;
use super::agent_surface::is_agent_tool;
use super::background_task::background_task_action_title;
use super::background_task::background_task_result_title;
use super::background_task::is_background_task_report;
use super::background_task::is_live_task_status;
use super::background_task::task_control_title;
use super::card_detail::CardDetail;
use super::card_input::CardBase;
use super::card_status::CardStatus;
use super::displayed_result::DisplayedResult;
use super::generic_detail::bridge_described_tool_names;
use super::generic_detail::tool_search_loaded_summary;
use super::inline_text::safe_inline_text;
use super::shell_surface::shell_header;
use crate::tool_primitives::display_tool_search_target;
use crate::tool_surface::HeaderOptions;
use crate::tool_surface::format_tool_action_header;
use crate::tool_surface::tool_loading_targets;

static COUNT_SUMMARY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\d+\s+\S+$", ""));

/// What [`derive_card_header`] derives.
pub struct CardHeader {
    pub label_text: String,
    pub summary_text: String,
}

fn header_label(base: &CardBase, surface: &CardSurface, display: &DisplayedResult, status: &CardStatus, detail: &CardDetail) -> String {
    let CardSurface { normalized_name, parsed_args, is_shell_surface, .. } = surface;
    let task_control = task_control_title(normalized_name, parsed_args);
    if !task_control.is_empty() {
        let started = base.started_task.as_ref().map_or("", |task| task.kind.as_str());
        return match (task_control, started) {
            ("Stop background task", "command") => "Stop command",
            ("Stop background task", "agent") => "Stop agent",
            (label, _) => label,
        }
        .to_owned();
    }
    if detail.is_agent_response {
        return agent_response_title(parsed_args, base.group_count, base.rt.as_deref().unwrap_or_default());
    }
    // A call that went on in the background keeps the title it ran under; only a card about a task is titled by the task.
    if let Some(meta) = display.background_meta.as_ref().filter(|_| is_background_task_report(normalized_name, parsed_args)) {
        if display.is_background_response {
            return background_task_result_title(normalized_name, meta);
        }
        if display.is_background_metadata_result {
            return background_task_action_title(normalized_name, meta);
        }
    }
    if *is_shell_surface {
        return shell_header(status.shell_status, base.group_count, parsed_args.get("verifyShell") == Some(&serde_json::Value::Bool(true)));
    }
    // Bridge load_tool describes definitions; it never loads a tool.
    let described = if normalized_name == "load_tool" && !base.header_pending { bridge_described_tool_names(&display.displayed_result_text) } else { None };
    if let Some(names) = described {
        return if names.is_empty() {
            "Described".to_owned()
        } else {
            format!("Described {}", names.iter().map(|name| display_tool_search_target(name)).collect::<Vec<_>>().join(", "))
        };
    }
    if is_agent_tool(normalized_name) {
        let title = agent_action_title(parsed_args, &display.displayed_result_text);
        if !title.is_empty() {
            return title;
        }
    }
    format_tool_action_header(
        &base.name,
        &base.args,
        &HeaderOptions {
            pending: base.header_pending || display.background_meta.as_ref().is_some_and(|meta| is_live_task_status(&meta.status)),
            failed: status.call_failed && base.failed_count > 0.0 && base.failed_count >= base.group_count,
            ..HeaderOptions::default()
        },
    )
}

/// `deriveCardHeader`.
pub fn derive_card_header(base: &CardBase, surface: &CardSurface, display: &DisplayedResult, status: &CardStatus, detail: &CardDetail) -> CardHeader {
    let CardSurface { normalized_name, parsed_args, summary, .. } = surface;
    let label_text = safe_inline_text(&header_label(base, surface, display, status, detail));
    let tool_search_summary = if !base.pending && normalized_name == "load_tool" && base.has_result {
        tool_search_loaded_summary(&display.displayed_result_text)
    } else {
        String::new()
    };
    let task_response = display.is_background_response && is_background_task_report(normalized_name, parsed_args);
    let task_control = !task_control_title(normalized_name, parsed_args).is_empty();
    let raw_summary = if task_control {
        base.started_task.as_ref().map(|task| &task.label).filter(|label| !label.is_empty()).unwrap_or(summary).clone()
    } else if detail.is_agent_response || task_response {
        String::new()
    } else if !tool_search_summary.is_empty() {
        tool_search_summary
    } else if is_agent_tool(normalized_name) {
        agent_action_summary(parsed_args, summary)
    } else {
        summary.clone()
    };
    let raw_summary_text = safe_inline_text(&raw_summary);
    // Drop the parenthesized arg summary when it is a bare "<n> <unit>" count that the header verb already spells out.
    let summary_is_header_count = !raw_summary_text.is_empty() && COUNT_SUMMARY.is_match(&raw_summary_text) && label_text.ends_with(&raw_summary_text);
    let loading_targets = tool_loading_targets(normalized_name, parsed_args);
    let summary_is_loading_targets = !loading_targets.is_empty() && raw_summary_text == loading_targets.join(", ");
    CardHeader { label_text, summary_text: if summary_is_header_count || summary_is_loading_targets { String::new() } else { raw_summary_text } }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;
    use serde_json::json;

    use super::*;
    use crate::card_model::card_detail::derive_card_detail;
    use crate::card_model::card_input::CardOptions;
    use crate::card_model::card_input::read_card_input;
    use crate::card_model::card_status::derive_card_status;
    use crate::card_model::displayed_result::resolve_displayed_result;
    use crate::card_model::shell_surface::is_shell_tool;
    use crate::tool_surface::format_tool_surface_default;

    fn header_of(name: &str, args: Value, input: Value) -> CardHeader {
        let base = read_card_input(&input, name, args.clone(), &CardOptions::default());
        let shown = format_tool_surface_default(&base.name, &base.args);
        let surface = CardSurface {
            is_shell_surface: is_shell_tool(&shown.normalized_name, &shown.label),
            label: shown.label,
            summary: shown.summary,
            normalized_name: shown.normalized_name,
            parsed_args: shown.args,
            is_skill_surface: false,
        };
        let display = resolve_displayed_result(&base, &surface, None);
        let status = derive_card_status(&base, &surface, &display);
        let detail = derive_card_detail(&base, &surface, &display, &status);
        derive_card_header(&base, &surface, &display, &status, &detail)
    }

    #[test]
    fn a_shell_header_counts_commands() {
        let header = header_of("bash", json!({ "command": "ls" }), json!({ "result": "x" }));
        assert_eq!(header.label_text, "Ran 1 command");
        let running = header_of("bash", json!({ "command": "ls" }), json!({ "completedCount": 0 }));
        assert_eq!(running.label_text, "Running 1 command");
    }

    #[test]
    fn an_agent_header_names_the_action_and_the_agent() {
        let header = header_of("agent", json!({ "agent": "worker", "tag": "t1", "prompt": "go" }), json!({ "result": "agent task: a" }));
        assert_eq!(header.label_text, "Spawn Worker (t1)");
        let response = header_of("agent", json!({ "agent": "worker", "type": "result" }), json!({ "result": "the answer" }));
        assert_eq!(response.label_text, "Response Worker");
        assert_eq!(response.summary_text, "");
    }

    #[test]
    fn a_task_control_keeps_its_verb() {
        let header = header_of("task", json!({ "action": "read", "task_id": "T1" }), json!({ "result": "background task\nstatus: running\ntask_id: T1" }));
        assert_eq!(header.label_text, "Check result");
        let named = |action: &str, kind: &str, label: &str| {
            let input = json!({ "result": "x", "startedTask": { "kind": kind, "label": label } });
            let header = header_of("task", json!({ "action": action, "task_id": "bvonu4i" }), input);
            (header.label_text, header.summary_text)
        };
        assert_eq!(named("read", "command", "npm test"), ("Check result".into(), "npm test".into()));
        assert_eq!(named("cancel", "command", "npm test"), ("Stop command".into(), "npm test".into()));
        assert_eq!(named("cancel", "agent", "rev"), ("Stop agent".into(), "rev".into()));
        let unknown = header_of("task", json!({ "action": "cancel", "task_id": "bvonu4i" }), json!({ "result": "x" }));
        assert_eq!((unknown.label_text.as_str(), unknown.summary_text.as_str()), ("Stop background task", ""));
    }

    #[test]
    fn a_call_keeps_its_title_when_it_goes_on_in_the_background() {
        let envelope = |status: &str, body: &str| json!({ "result": format!("background task\ntask_id: T1\nsurface: tool\nstatus: {status}\n\n{body}") });
        for (name, args, running, ended) in [
            ("bash", json!({ "command": "ls" }), "Running 1 command", "Ran 1 command"),
            ("web_fetch", json!({ "url": "https://a.example" }), "Fetching 1 URL", "Fetched 1 URL"),
            ("explore", json!({ "query": "where" }), "Exploring 1 query", "Explored 1 query"),
            ("web_search", json!({ "query": "what" }), "Researching 1 query", "Researched 1 query"),
            ("media", json!({ "action": "generate", "kind": "video" }), "Generating 1 video", "Generated 1 video"),
        ] {
            let live = header_of(name, args.clone(), json!({ "completedCount": 0 }));
            assert_eq!(live.label_text, running);
            for status in ["running", "queued"] {
                let moved = header_of(name, args.clone(), envelope(status, ""));
                assert_eq!((moved.label_text.as_str(), &moved.summary_text), (running, &live.summary_text), "{name} {status}");
            }
            let done = header_of(name, args, envelope("completed", "the answer"));
            assert_eq!((done.label_text.as_str(), &done.summary_text), (ended, &live.summary_text), "{name}");
        }
    }

    #[test]
    fn a_card_about_a_task_is_titled_by_the_task() {
        let output = header_of("bash", json!({ "type": "result", "task_id": "T1", "surface": "shell" }), json!({ "result": "done" }));
        assert_eq!((output.label_text.as_str(), output.summary_text.as_str()), ("Shell output", ""));
        let progress =
            header_of("web_search", json!({ "type": "progress", "task_id": "T1", "surface": "web_search", "status": "running" }), json!({ "result": "" }));
        assert_eq!(progress.label_text, "Web Search progress");
    }

    #[test]
    fn a_bridge_describe_result_is_not_a_load() {
        let header = header_of("load_tool", json!({ "names": ["x"] }), json!({ "result": r#"{"entries":[{"name":"x"}]}"# }));
        assert_eq!(header.label_text, "Described x");
    }
}
