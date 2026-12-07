//! Compact-summary schema machinery: required-section anchors, heading
//! matching, validation, deterministic repair, the minimal scaffold and
//! section-aware truncation.

use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Role;
use mixdog_js::JsRegex;
use mixdog_js::is_js_space;
use mixdog_js::js_trim;
use mixdog_js::js_trim_end;
use mixdog_js::utf16_len;

use super::messages::is_compact_conversation_row;
use super::text_utils::extract_text;
use super::text_utils::truncate_middle;
use crate::message::AgentMessage;
use crate::project::is_actual_user_instruction;
use crate::project::is_injected_skill_body;
use crate::project::is_protected_context_user;
use crate::project::strip_runtime_user_context;

const REQUIRED_SECTIONS: [&str; 8] =
    ["## Goal", "## Constraints", "## User Messages", "## Progress", "## Key Decisions", "## Next Steps", "## Critical Context", "## Relevant Files"];

struct Layout {
    heading: &'static str,
    anchor: &'static str,
    sub: &'static [&'static str],
}

const LAYOUT: [Layout; 8] = [
    Layout { heading: "## Goal", anchor: "## Goal", sub: &[] },
    Layout { heading: "## Constraints & Preferences", anchor: "## Constraints", sub: &[] },
    Layout { heading: "## User Messages", anchor: "## User Messages", sub: &[] },
    Layout { heading: "## Progress", anchor: "## Progress", sub: &["### Done", "### In Progress", "### Blocked"] },
    Layout { heading: "## Key Decisions", anchor: "## Key Decisions", sub: &[] },
    Layout { heading: "## Next Steps", anchor: "## Next Steps", sub: &[] },
    Layout { heading: "## Critical Context", anchor: "## Critical Context", sub: &[] },
    Layout { heading: "## Relevant Files", anchor: "## Relevant Files", sub: &[] },
];

static FILE_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"(?:[A-Za-z]:[\\/]|\.{1,2}[\\/]|[A-Za-z0-9_$.-]+[\\/])?[A-Za-z0-9_$.-]+\.(?:mjs|cjs|js|jsx|ts|tsx|json|md|rs|go|py|java|kt|cs|cpp|c|h|hpp|css|html|yml|yaml|toml|lock|sh|ps1)\b",
        "i",
    )
});

fn is_fence(line: &str) -> bool {
    line.starts_with("```") || line.starts_with("~~~")
}

/// `^#{n}\s+` on a trimmed line.
fn heading_prefix(line: &str, hashes: &str) -> bool {
    line.strip_prefix(hashes).and_then(|rest| rest.chars().next()).is_some_and(is_js_space)
}

fn is_h2(trimmed: &str) -> bool {
    heading_prefix(trimmed, "##") && !heading_prefix(trimmed, "###")
}

/// Only an unindented line that is exactly one of the known section headings
/// starts a section.
fn is_known_section_heading(raw: &str) -> bool {
    if raw.chars().next().is_some_and(is_js_space) {
        return false;
    }
    let line = js_trim_end(raw);
    if !is_h2(line) {
        return false;
    }
    LAYOUT.iter().any(|s| heading_matches_anchor(line, s.anchor))
}

/// Top-level known section heading lines outside code fences.
fn heading_lines(summary: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_fence = false;
    for raw in summary.split('\n') {
        let trimmed = js_trim(raw);
        if is_fence(trimmed) {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if is_known_section_heading(raw) {
            out.push(js_trim_end(raw).to_owned());
        }
    }
    out
}

fn title_of(heading: &str) -> String {
    let rest = heading.strip_prefix("##").map_or(heading, |r| r.trim_start_matches(is_js_space));
    js_trim(rest).to_lowercase()
}

/// A heading title equals the anchor title or extends it at a boundary, so
/// `## Constraints & Preferences` satisfies `## Constraints` but
/// `## Goalkeeper` does not satisfy `## Goal`.
fn heading_matches_anchor(heading: &str, anchor: &str) -> bool {
    let anchor_title = title_of(anchor);
    let heading_title = title_of(heading);
    if heading_title == anchor_title {
        return true;
    }
    let Some(rest) = heading_title.strip_prefix(&anchor_title) else {
        return false;
    };
    rest.chars().next().is_some_and(|c| is_js_space(c) || matches!(c, '&' | ':' | '(' | '-'))
}

fn schema_score(summary: &str) -> usize {
    let headings = heading_lines(summary);
    REQUIRED_SECTIONS.iter().filter(|anchor| headings.iter().any(|h| heading_matches_anchor(h, anchor))).count()
}

type Sections = Vec<(String, Vec<String>)>;

/// Known `## ` section heading → body lines, in first-seen order.
fn parse_sections(text: &str) -> Sections {
    let mut map: Sections = Vec::new();
    let mut current: Option<usize> = None;
    let mut in_fence = false;
    for raw in text.split('\n') {
        let trimmed = js_trim(raw);
        let line = js_trim_end(raw);
        if is_fence(trimmed) {
            in_fence = !in_fence;
            if let Some(i) = current {
                map[i].1.push(line.to_owned());
            }
            continue;
        }
        if !in_fence && is_known_section_heading(raw) {
            let at = map.iter().position(|(h, _)| h == line).unwrap_or_else(|| {
                map.push((line.to_owned(), Vec::new()));
                map.len() - 1
            });
            current = Some(at);
            continue;
        }
        if let Some(i) = current {
            map[i].1.push(line.to_owned());
        }
    }
    map
}

/// Valid only when every required section appears as an unindented known
/// heading outside code fences.
pub fn summary_is_schema_valid(summary: &str) -> bool {
    schema_score(summary) == REQUIRED_SECTIONS.len()
}

fn relevant_files_bullets(head: &[AgentMessage]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    let mut out = Vec::new();
    for m in head {
        let text = extract_text(m);
        if text.is_empty() {
            continue;
        }
        for found in FILE_RE.find_iter(&text) {
            if out.len() >= 8 {
                break;
            }
            let file = &text[found];
            let key = file.to_lowercase();
            if seen.contains(&key) {
                continue;
            }
            seen.push(key);
            out.push(format!("- {file}"));
        }
        if out.len() >= 8 {
            break;
        }
    }
    out
}

fn current_request(messages: &[AgentMessage]) -> String {
    for m in messages.iter().rev() {
        if m.role() == Role::User && !is_protected_context_user(m) && !is_injected_skill_body(m) {
            let text = truncate_middle(js_trim(&extract_text(m)), 400);
            if !text.is_empty() {
                return text;
            }
        }
    }
    String::new()
}

fn user_messages_bullets(head: &[AgentMessage]) -> Vec<String> {
    let mut out = Vec::new();
    for m in head {
        if !is_actual_user_instruction(m) || is_compact_conversation_row(m) {
            continue;
        }
        let stripped = strip_runtime_user_context(m);
        let raw = extract_text(&stripped);
        let text = js_trim(&raw);
        if text.is_empty() {
            continue;
        }
        // One line per message: a quoted fence or heading line of its own would re-shape the summary's sections.
        let flat = text.split(is_js_space).filter(|word| !word.is_empty()).collect::<Vec<_>>().join(" ");
        out.push(if flat.starts_with("- ") { flat } else { format!("- {flat}") });
    }
    out
}

/// The `## User Messages` entries an earlier summary carries, without its `- (none)` placeholder.
fn carried_user_messages(previous: &str) -> Vec<String> {
    section_body_for(&parse_sections(js_trim(previous)), "## User Messages")
        .unwrap_or_default()
        .iter()
        .map(|l| js_trim_end(l).to_owned())
        .filter(|l| !js_trim(l).is_empty() && js_trim(l) != "- (none)")
        .collect()
}

fn lines_to_bullets(text: &str) -> Vec<String> {
    text.split('\n').map(js_trim).filter(|l| !l.is_empty()).map(|l| if l.starts_with('-') { l.to_owned() } else { format!("- {l}") }).collect()
}

/// Every body line of the sections whose heading matches `anchor`.
fn section_body_for(sections: &Sections, anchor: &str) -> Option<Vec<String>> {
    let mut found: Option<Vec<String>> = None;
    for (heading, body) in sections {
        if heading_matches_anchor(heading, anchor) {
            found.get_or_insert_with(Vec::new).extend(body.iter().cloned());
        }
    }
    found
}

fn placeholder_body(section: &Layout) -> Vec<String> {
    if section.sub.is_empty() { vec!["- (none)".to_owned()] } else { section.sub.iter().flat_map(|s| [(*s).to_owned(), "- (none)".to_owned()]).collect() }
}

/// The byte offset where the first unindented known section heading starts
/// outside code fences.
fn first_heading_offset(raw: &str) -> Option<usize> {
    let mut in_fence = false;
    let mut offset = 0;
    for line in raw.split('\n') {
        if is_fence(js_trim(line)) {
            in_fence = !in_fence;
        } else if !in_fence && is_known_section_heading(line) {
            return Some(if offset == 0 { 0 } else { offset - 1 });
        }
        offset += line.len() + 1;
    }
    None
}

/// Deterministic schema repair for a non-empty but malformed summary: keep
/// every section the model supplied, scaffold the missing ones, route text
/// before the first known section into Critical Context, and backfill Goal,
/// User Messages and Relevant Files from the transcript. A missing User
/// Messages section keeps what `previous`, the summary this one rewrites,
/// already carried, ahead of the user turns of `head`.
pub fn repair_compact_summary(summary: &str, previous: Option<&str>, head: &[AgentMessage], tail: &[AgentMessage]) -> String {
    let raw = js_trim(summary);
    let present = parse_sections(raw);
    let preamble = if raw.is_empty() {
        String::new()
    } else {
        match first_heading_offset(raw) {
            None => js_trim(raw).to_owned(),
            Some(at) => js_trim(&raw[..at]).to_owned(),
        }
    };
    let clean_body = |lines: Option<Vec<String>>| {
        let cleaned: Vec<String> = lines.unwrap_or_default().iter().map(|l| js_trim_end(l).to_owned()).filter(|l| !js_trim(l).is_empty()).collect();
        (!cleaned.is_empty()).then_some(cleaned)
    };
    let goal = {
        let from_tail = current_request(tail);
        if from_tail.is_empty() { current_request(head) } else { from_tail }
    };
    let mut user_messages = previous.map(carried_user_messages).unwrap_or_default();
    user_messages.extend(user_messages_bullets(head));
    let files = relevant_files_bullets(head);
    let mut out: Vec<String> = Vec::new();
    for section in &LAYOUT {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(section.heading.to_owned());
        let body = clean_body(section_body_for(&present, section.anchor));
        if !section.sub.is_empty() {
            out.extend(body.unwrap_or_else(|| placeholder_body(section)));
            continue;
        }
        if section.anchor == "## Critical Context" {
            let mut lines: Vec<String> = body.unwrap_or_default();
            for line in lines_to_bullets(&preamble) {
                if !lines.iter().any(|e| js_trim(e) == js_trim(&line)) {
                    lines.push(line);
                }
            }
            if lines.iter().any(|l| js_trim(l) != "- (none)") {
                let without: Vec<String> = lines.iter().filter(|l| js_trim(l) != "- (none)").cloned().collect();
                out.extend(if without.is_empty() { lines } else { without });
            } else {
                out.extend(if lines.is_empty() { vec!["- (none)".to_owned()] } else { lines });
            }
            continue;
        }
        if let Some(body) = body {
            out.extend(body);
            continue;
        }
        match section.anchor {
            "## Goal" => out.push(if goal.is_empty() { "- (none)".to_owned() } else { format!("- {goal}") }),
            "## User Messages" => out.extend(if user_messages.is_empty() { vec!["- (none)".to_owned()] } else { user_messages.clone() }),
            "## Relevant Files" => out.extend(if files.is_empty() { vec!["- (none)".to_owned()] } else { files.clone() }),
            _ => out.push("- (none)".to_owned()),
        }
    }
    out.join("\n")
}

/// Headings only, with `- (none)` bodies: the smallest schema-valid summary.
pub fn minimal_schema_summary() -> String {
    let mut out: Vec<String> = Vec::new();
    for section in &LAYOUT {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(section.heading.to_owned());
        out.extend(placeholder_body(section));
    }
    out.join("\n")
}

fn parse_condensed_notice(entry: &str) -> Option<usize> {
    let rest = entry.strip_prefix("- [")?;
    let (num, tail) = rest.split_once(' ')?;
    if matches!(tail, "earlier user message condensed]" | "earlier user messages condensed]") { num.parse().ok() } else { None }
}

fn condensed_notice(count: usize) -> String {
    if count == 1 { "- [1 earlier user message condensed]".to_owned() } else { format!("- [{count} earlier user messages condensed]") }
}

fn group_user_message_entries(lines: &[String]) -> Vec<String> {
    let mut entries: Vec<String> = Vec::new();
    for line in lines {
        let is_new_bullet = !line.chars().next().is_some_and(is_js_space) && (line.starts_with("- ") || line.starts_with("* "));
        if is_new_bullet || entries.is_empty() {
            entries.push(line.clone());
        } else if let Some(last) = entries.last_mut() {
            last.push('\n');
            last.push_str(line);
        }
    }
    entries
}

/// Bounds `## User Messages` oldest-first so it is never cut in its middle,
/// leaving a notice line reporting how many earlier messages were condensed.
fn truncate_user_messages_oldest_first(lines: &[String], per_section_chars: usize) -> String {
    let lines: Vec<String> = lines.iter().filter(|l| js_trim(l) != "- (none)").cloned().collect();
    if lines.is_empty() {
        return String::new();
    }
    let full = lines.join("\n");
    if utf16_len(&full) <= per_section_chars {
        return full;
    }
    let mut entries = group_user_message_entries(&lines);
    let prior_condensed = entries.first().and_then(|e| parse_condensed_notice(e)).unwrap_or(0);
    if prior_condensed > 0 {
        entries.remove(0);
    }
    let total = entries.len();
    for dropped in 1..total {
        let notice = condensed_notice(prior_condensed + dropped);
        let candidate = format!("{notice}\n{}", entries[dropped..].join("\n"));
        if utf16_len(&candidate) <= per_section_chars {
            return candidate;
        }
    }
    // Kept even over the bound: without it, messages that did not fit would read as none having existed.
    condensed_notice(prior_condensed + total)
}

/// Keeps every heading intact and trims only section bodies to
/// `per_section_chars`, so the result stays schema-valid at any budget.
/// `## User Messages` is bounded oldest-first instead of cut in its middle.
pub fn truncate_summary_by_sections(summary: &str, per_section_chars: usize) -> String {
    let sections = parse_sections(summary);
    let mut out: Vec<String> = Vec::new();
    for section in &LAYOUT {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(section.heading.to_owned());
        let body_lines: Vec<String> = section_body_for(&sections, section.anchor)
            .unwrap_or_default()
            .iter()
            .map(|l| js_trim_end(l).to_owned())
            .filter(|l| !js_trim(l).is_empty())
            .collect();
        let trimmed = if section.anchor == "## User Messages" {
            truncate_user_messages_oldest_first(&body_lines, per_section_chars)
        } else {
            let body = body_lines.join("\n");
            if body.is_empty() || per_section_chars == 0 { String::new() } else { truncate_middle(&body, per_section_chars) }
        };
        if trimmed.is_empty() {
            out.extend(placeholder_body(section));
        } else {
            out.push(trimmed);
        }
    }
    out.join("\n")
}
