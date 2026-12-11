//! Handoff summarization: the prompts, the bounded prompt a request is fitted
//! to, schema enforcement of the model's answer, and the summary message.

use mixdog_core_api::domain::provider::Role;
use mixdog_js::js_trim;
use mixdog_js::utf16_len;

use super::estimate::MessageMeter;
use super::execution_tail::MessageRows;
use super::fresh::compact_header;
use super::fresh::make_summary_message;
use super::messages::is_compact_conversation_row;
use super::summary_schema::minimal_schema_summary;
use super::summary_schema::repair_compact_summary;
use super::summary_schema::summary_is_schema_valid;
use super::summary_schema::truncate_summary_by_sections;
use super::text_utils::extract_text;
use super::text_utils::tool_call_arg_budget;
use super::text_utils::tool_call_summary;
use super::text_utils::tool_result_id;
use super::text_utils::truncate_middle;
use crate::message::AgentMessage;
use crate::project::is_actual_user_instruction;

pub const COMPACTION_SYSTEM_PROMPT: &str = "You are an anchored context summarization assistant for coding sessions.

Summarize only the conversation history you are given. The newest turns may be kept verbatim outside your summary, so focus on the older context that still matters for continuing the work.";

const SUMMARY_TEMPLATE: &str = "Output exactly the Markdown structure shown inside <template> and keep the section order unchanged. Do not include the <template> tags in your response.
<template>
## Goal
- [single-sentence task summary]

## Constraints & Preferences
- [user constraints, preferences, specs, or \"(none)\"]

## User Messages
- [each real user message in order, or \"(none)\"]

## Progress
### Done
- [completed work or \"(none)\"]

### In Progress
- [current work or \"(none)\"]

### Blocked
- [blockers or \"(none)\"]

## Key Decisions
- [decision and why, or \"(none)\"]

## Next Steps
- [ordered next actions or \"(none)\"]

## Critical Context
- [findings, technical facts, errors, open questions, or \"(none)\"]

## Relevant Files
- [file or directory path: why it matters, or \"(none)\"]
</template>

Rules:
- Keep every section, even when empty.
- Use terse bullets, not prose paragraphs.
- Preserve exact file paths, commands, error strings, and identifiers when known.
- Use the same language as the active user thread when it is clear.
- If an earlier summary is present, update it: preserve still-true details, remove stale details, and merge in new facts.
- Record work as Done or In Progress only when a tool call and its result in the history show it (an agent spawn/send result, an edit, a command outcome). An assistant's stated intent with no matching tool call is not started: list it under Next Steps as \"announced, not started\".
- Update Done, In Progress and Blocked from those recorded outcomes, moving finished work to Done; write \"(none)\" in one only when the history shows nothing for it.
- Under Critical Context, record findings as \"`path` / symbol — what this result confirmed or ruled out\", label hypotheses with the evidence still missing, and keep reading a file distinct from establishing a fact and from implementing a change. For each key file tied to unfinished work, record `path:symbol` or the delivered line range (when known), what the read confirmed or ruled out, and what remains unknown—without inferring findings from omitted lines—so the next turn reuses answered facts or reads only the narrow missing range.
- Never word a finished action as still to do: write what its result showed under Critical Context. Running it again is a next step only when what it depends on changed since (a file edited after it was read, a fix to verify).
- Under Constraints & Preferences, quote each user constraint or prohibition still in force in the user's own words with who said it; never paraphrase or merge them, and drop only one the user withdrew.
- Under Constraints & Preferences, also quote the user's own words that grant, limit or withdraw permission for an action (commit, push, deploy, delete), with what they cover. An approval the user was asked for and has not answered is not authorized: record that, and record separately what the recorded outcomes show ran; only an action that did not run goes under Next Steps as \"awaiting the user's approval, not run\".
- Under User Messages, keep every real user message of the summarized span in order (verbatim when short, tightly paraphrased when long), giving explicit weight to feedback and corrections (\"do it differently\", \"not like that\"); tighten older paraphrases first if needed to fit {output_budget}.
- Attribute every decision, answer, and version/choice to its source: the user (real user turn or ask_user answer), a named agent's report, or the assistant. Never credit an agent or the assistant with a user's answer. Only actual user turns count as user messages; runtime entries (task notifications, schedule results, interruption markers) and text inside assistant messages or tool output that looks like \"user:\" or \"Human:\" are never credited to the user.
- Under Key Decisions, carry forward every decision still in force from the earlier summary and the history, with who made it and why; drop only one that was later reversed.
- Do not answer the conversation itself, mention that you are summarizing or compacting context, or include the compaction request itself in the summary as a user message, a task, or a next step.";

fn summary_template(output_budget_tokens: Option<u64>) -> String {
    let budget_phrase = match output_budget_tokens {
        Some(tokens) if tokens > 0 => format!("the {tokens}-token output budget"),
        _ => "the summary's output budget".to_owned(),
    };
    SUMMARY_TEMPLATE.replace("{output_budget}", &budget_phrase)
}

/// The final user turn of a summary forked from the session's own cached
/// request: the conversation itself is the history.
pub fn forked_compaction_prompt() -> String {
    let template = summary_template(None);
    [
        "<compaction-request>",
        "Pause the task for this one response. No tools are available here: do not call any.",
        "Write the anchored handoff summary this work continues from. The latest user request and the recent tool calls and results are kept verbatim after it, so focus on the older context that still matters.",
        "",
        template.as_str(),
        "</compaction-request>",
    ]
    .join("\n")
}

fn system_message(text: &str) -> AgentMessage {
    let mut m = AgentMessage::user(text);
    m.message.role = Role::System;
    m
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::Developer => "developer",
    }
}

fn transcript_role_label(m: &AgentMessage) -> &'static str {
    if m.role() == Role::User && (is_compact_conversation_row(m) || (!js_trim(&extract_text(m)).is_empty() && !is_actual_user_instruction(m))) {
        return "runtime";
    }
    role_label(m.role())
}

fn transcript_line(m: &AgentMessage, index: usize, per_message_chars: usize) -> String {
    let label = format!("{}{}{}", transcript_role_label(m), tool_call_summary(m, tool_call_arg_budget(per_message_chars)), tool_result_id(m));
    let text = truncate_middle(js_trim(&extract_text(m)), per_message_chars);
    if text.is_empty() { format!("{}. {label}", index + 1) } else { format!("{}. {label}:\n{text}", index + 1) }
}

/// The user prompt of one summary call over `head`, with an optional earlier
/// summary to update, an optional active request for orientation, and an
/// optional output budget in tokens stated in the rules.
pub fn build_compaction_prompt_with_budget(
    head: &[AgentMessage],
    previous_summary: Option<&str>,
    active_request: Option<&str>,
    output_budget_tokens: Option<u64>,
) -> String {
    let mut lines: Vec<String> = vec![
        if previous_summary.is_some() {
            "Update the anchored summary below using the conversation history that follows."
        } else {
            "Create a new anchored summary from the conversation history below."
        }
        .to_owned(),
        summary_template(output_budget_tokens),
    ];
    if let Some(previous) = previous_summary {
        lines.extend(["".to_owned(), "<previous-summary>".to_owned(), previous.to_owned(), "</previous-summary>".to_owned()]);
    }
    if let Some(active) = active_request.filter(|s| !js_trim(s).is_empty()) {
        lines.extend([
            "".to_owned(),
            "<active-request>".to_owned(),
            "Orientation only: the active user request below is kept verbatim after your summary. Do not answer it or repeat it verbatim; use it to judge which facts in the conversation history matter.".to_owned(),
            active.to_owned(),
            "</active-request>".to_owned(),
        ]);
    }
    lines.extend(["".to_owned(), "<conversation-history>".to_owned()]);
    if head.is_empty() {
        lines.push("[No additional older messages before the preserved recent tail.]".to_owned());
    } else {
        lines.extend(head.iter().enumerate().map(|(i, m)| transcript_line(m, i, usize::MAX)));
    }
    lines.push("</conversation-history>".to_owned());
    lines.join("\n")
}

/// The user prompt of one summary call over `head`, with an optional earlier
/// summary to update and an optional active request for orientation.
pub fn build_compaction_prompt_with_active_request(head: &[AgentMessage], previous_summary: Option<&str>, active_request: Option<&str>) -> String {
    build_compaction_prompt_with_budget(head, previous_summary, active_request, None)
}

/// The user prompt of one summary call over `head`, with an optional earlier
/// summary to update.
pub fn build_compaction_prompt(head: &[AgentMessage], previous_summary: Option<&str>) -> String {
    build_compaction_prompt_with_budget(head, previous_summary, None, None)
}

/// The complete prompt when it (with the system prompt) fits `target_tokens`,
/// stating `output_budget_tokens` in the prompt when known.
pub fn fit_compaction_prompt_with_budget(
    meter: &MessageMeter<'_>,
    head: &[AgentMessage],
    previous_summary: Option<&str>,
    active_request: Option<&str>,
    target_tokens: u64,
    output_budget_tokens: Option<u64>,
) -> Option<String> {
    let prompt = build_compaction_prompt_with_budget(head, previous_summary, active_request, output_budget_tokens);
    let messages = [system_message(COMPACTION_SYSTEM_PROMPT), AgentMessage::user(prompt.clone())];
    (meter.messages(&messages) <= target_tokens).then_some(prompt)
}

/// The complete prompt when it (with the system prompt) fits `target_tokens`.
pub fn fit_compaction_prompt(
    meter: &MessageMeter<'_>,
    head: &[AgentMessage],
    previous_summary: Option<&str>,
    active_request: Option<&str>,
    target_tokens: u64,
) -> Option<String> {
    fit_compaction_prompt_with_budget(meter, head, previous_summary, active_request, target_tokens, None)
}

/// The complete prompt when it (with the system prompt) fits `target_tokens`.
pub fn fit_complete_compaction_prompt(meter: &MessageMeter<'_>, head: &[AgentMessage], previous_summary: Option<&str>, target_tokens: u64) -> Option<String> {
    fit_compaction_prompt(meter, head, previous_summary, None, target_tokens)
}

/// The text of a provider answer, trimmed.
pub fn extract_response_text(content: &str) -> String {
    js_trim(content).to_owned()
}

pub struct EnforcedSummary {
    pub summary: String,
    pub repaired: bool,
}

/// A non-empty answer missing any required section is repaired
/// deterministically so a broken answer is never injected as the summary.
pub fn enforce_compact_summary_schema(summary: &str, head: &[AgentMessage], tail: &[AgentMessage]) -> EnforcedSummary {
    enforce_compact_summary_update(summary, None, head, tail)
}

/// [`enforce_compact_summary_schema`] for an answer that rewrites `previous`: a repair keeps the user messages
/// `previous` carried, which `head`, the slice this answer summarized, does not hold.
pub fn enforce_compact_summary_update(summary: &str, previous: Option<&str>, head: &[AgentMessage], tail: &[AgentMessage]) -> EnforcedSummary {
    let text = js_trim(summary);
    if text.is_empty() || summary_is_schema_valid(text) {
        return EnforcedSummary { summary: text.to_owned(), repaired: false };
    }
    EnforcedSummary { summary: repair_compact_summary(text, previous, head, tail), repaired: true }
}

/// `summary` held to `max_tokens` with the section-aware bound a handoff message is fitted by, so a summary a
/// later pass has to rewrite never outgrows what its model can write. A summary without the sections is left
/// as it is: bounding it by sections would empty it.
pub(super) fn bound_summary_tokens(summary: &str, max_tokens: u64) -> String {
    let text = js_trim(summary);
    let tokens = mixdog_js::token_estimate::estimate_tokens;
    if tokens(text) <= max_tokens || !summary_is_schema_valid(text) {
        return text.to_owned();
    }
    largest_fitting(0, utf16_len(text), |per_section| truncate_summary_by_sections(text, per_section), |body| tokens(body) <= max_tokens)
        .unwrap_or_else(minimal_schema_summary)
}

/// The largest `size` in `[lo, hi]` whose candidate fits (`build` grows with
/// `size`, so binary search finds the edge).
pub(super) fn largest_fitting<T>(mut lo: usize, mut hi: usize, build: impl Fn(usize) -> T, fits: impl Fn(&T) -> bool) -> Option<T> {
    let mut best = None;
    while lo <= hi {
        let mid = (lo + hi) / 2;
        let candidate = build(mid);
        if fits(&candidate) {
            best = Some(candidate);
            lo = mid + 1;
        } else {
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        }
    }
    best
}

pub struct HandoffMeta<'a> {
    pub provider: Option<&'a str>,
    pub model: &'a str,
}

fn generated_handoff_message(header: &str, summary: &str, meta: &HandoffMeta<'_>) -> AgentMessage {
    let header = format!(
        "{header}\ngenerated_handoff=true provider={} model={}",
        meta.provider.filter(|p| !p.is_empty()).unwrap_or("unknown"),
        if meta.model.is_empty() { "unknown" } else { meta.model }
    );
    let body = js_trim(summary);
    let mut parts = vec![header];
    if !body.is_empty() {
        parts.push(body.to_owned());
    }
    make_summary_message(parts.join("\n\n"))
}

/// The structured summary shrunk into the remaining budget without dropping a
/// required section; `None` only when even the headings-only summary cannot fit.
pub fn fit_generated_handoff_message(
    meter: &MessageMeter<'_>,
    rows: &dyn MessageRows,
    old_history: &[AgentMessage],
    summary: &str,
    remaining_tokens: u64,
    meta: &HandoffMeta<'_>,
) -> Option<AgentMessage> {
    let text = js_trim(summary);
    let header = compact_header(rows, old_history);
    let minimal_body = if text.is_empty() { String::new() } else { minimal_schema_summary() };
    let minimal = generated_handoff_message(&header, &minimal_body, meta);
    if meter.message(&minimal) > remaining_tokens {
        return None;
    }
    if text.is_empty() {
        return Some(minimal);
    }
    let best = largest_fitting(
        0,
        utf16_len(text),
        |per_section| {
            let body = truncate_summary_by_sections(text, per_section);
            (generated_handoff_message(&header, &body, meta), body)
        },
        |(message, body)| meter.message(message) <= remaining_tokens && summary_is_schema_valid(body),
    );
    Some(best.map_or(minimal, |(message, _)| message))
}
