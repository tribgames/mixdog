//! The header label and the parenthesized arg summary of a single tool card (`shared/tool-card-model/card-header.mjs`).

use std::sync::LazyLock;

use mixdog_js::JsRegex;

use super::CardSurface;
use super::agent_surface::agent_call_title;
use super::agent_surface::is_agent_tool;
use super::background_task::background_task_action_title;
use super::background_task::background_task_result_title;
use super::background_task::is_background_task_report;
use super::background_task::is_live_task_status;
use super::background_task::named_task;
use super::background_task::task_control_title;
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

fn header_label(base: &CardBase, surface: &CardSurface, display: &DisplayedResult, status: &CardStatus) -> String {
    let CardSurface { normalized_name, parsed_args, is_shell_surface, .. } = surface;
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
        let title = agent_call_title(parsed_args, base.rt.as_deref().unwrap_or_default(), base.group_count);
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
pub fn derive_card_header(base: &CardBase, surface: &CardSurface, display: &DisplayedResult, status: &CardStatus) -> CardHeader {
    let CardSurface { normalized_name, parsed_args, summary, .. } = surface;
    let task = (!task_control_title(normalized_name, parsed_args, "").is_empty())
        .then(|| named_task(base.started_task.as_ref(), base.rt.as_deref().unwrap_or_default()));
    let label_text = safe_inline_text(&match &task {
        Some(task) => task_control_title(normalized_name, parsed_args, &task.kind).to_owned(),
        None => header_label(base, surface, display, status),
    });
    let tool_search_summary = if !base.pending && normalized_name == "load_tool" && base.has_result {
        tool_search_loaded_summary(&display.displayed_result_text)
    } else {
        String::new()
    };
    let task_response = display.is_background_response && is_background_task_report(normalized_name, parsed_args);
    let raw_summary = if let Some(task) = task {
        task.label
    } else if task_response || is_agent_tool(normalized_name) {
        String::new()
    } else if !tool_search_summary.is_empty() {
        tool_search_summary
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
