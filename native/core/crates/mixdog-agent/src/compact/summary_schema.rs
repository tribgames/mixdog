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

use super::text_utils::extract_text;
use super::text_utils::truncate_middle;
use crate::message::AgentMessage;
use crate::project::is_injected_skill_body;
use crate::project::is_protected_context_user;

struct Layout {
    heading: &'static str,
    anchor: &'static str,
    sub: &'static [&'static str],
    /// A section only earlier summaries have: read where it stands, never asked for.
    earlier: bool,
}

const LAYOUT: [Layout; 8] = [
    Layout { heading: "## Goal", anchor: "## Goal", sub: &[], earlier: false },
    Layout { heading: "## Constraints & Preferences", anchor: "## Constraints", sub: &[], earlier: false },
    Layout { heading: "## User Messages", anchor: "## User Messages", sub: &[], earlier: true },
    Layout { heading: "## Progress", anchor: "## Progress", sub: &["### Done", "### In Progress", "### Blocked"], earlier: false },
    Layout { heading: "## Key Decisions", anchor: "## Key Decisions", sub: &[], earlier: false },
    Layout { heading: "## Next Steps", anchor: "## Next Steps", sub: &[], earlier: false },
    Layout { heading: "## Critical Context", anchor: "## Critical Context", sub: &[], earlier: false },
    Layout { heading: "## Relevant Files", anchor: "## Relevant Files", sub: &[], earlier: false },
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
    required().filter(|section| headings.iter().any(|h| heading_matches_anchor(h, section.anchor))).count()
}

fn required() -> impl Iterator<Item = &'static Layout> {
    LAYOUT.iter().filter(|section| !section.earlier)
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
    schema_score(summary) == required().count()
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

/// The entries of one section of an earlier summary, without its `- (none)` placeholder.
fn carried_entries(previous: &str, anchor: &str) -> Vec<String> {
    section_lines(&parse_sections(js_trim(previous)), anchor).into_iter().filter(|l| js_trim(l) != "- (none)").collect()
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

/// The non-blank body lines, right-trimmed, of the sections whose heading matches `anchor`.
fn section_lines(sections: &Sections, anchor: &str) -> Vec<String> {
    section_body_for(sections, anchor).unwrap_or_default().iter().map(|l| js_trim_end(l).to_owned()).filter(|l| !js_trim(l).is_empty()).collect()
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
/// before the first known section into Critical Context, and backfill Goal
/// and Relevant Files from the transcript. A missing Constraints, User Messages
/// or Key Decisions section keeps what `previous`, the summary this one rewrites,
/// already carried: what the user allowed or forbade is never lost to a
/// malformed answer.
pub fn repair_compact_summary(summary: &str, previous: Option<&str>, head: &[AgentMessage], tail: &[AgentMessage]) -> String {
    let raw = js_trim(summary);
    let present = parse_sections(raw);
    let preamble = js_trim(first_heading_offset(raw).map_or(raw, |at| &raw[..at])).to_owned();
    let goal = {
        let from_tail = current_request(tail);
        if from_tail.is_empty() { current_request(head) } else { from_tail }
    };
    let files = relevant_files_bullets(head);
    let mut out: Vec<String> = Vec::new();
    for section in &LAYOUT {
        let body = Some(section_lines(&present, section.anchor)).filter(|lines| !lines.is_empty());
        let carried = || previous.map(|previous| carried_entries(previous, section.anchor)).filter(|lines| !lines.is_empty());
        let body = if section.earlier { body.or_else(carried) } else { body };
        if section.earlier && body.is_none() {
            continue;
        }
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(section.heading.to_owned());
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
                out.extend(lines.into_iter().filter(|l| js_trim(l) != "- (none)"));
            } else if lines.is_empty() {
                out.push("- (none)".to_owned());
            } else {
                out.extend(lines);
            }
            continue;
        }
        if let Some(body) = body {
            out.extend(body);
            continue;
        }
        match section.anchor {
            "## Goal" => out.push(if goal.is_empty() { "- (none)".to_owned() } else { format!("- {goal}") }),
            "## Constraints" | "## Key Decisions" => {
                out.extend(carried().unwrap_or_else(|| vec!["- (none)".to_owned()]));
            }
            "## Relevant Files" => out.extend(if files.is_empty() { vec!["- (none)".to_owned()] } else { files.clone() }),
            _ => out.push("- (none)".to_owned()),
        }
    }
    out.join("\n")
}

/// Required anchor headings only: the shortest text [`summary_is_schema_valid`] accepts.
pub fn minimum_valid_schema_summary() -> String {
    required().map(|section| section.anchor).collect::<Vec<_>>().join("\n")
}

/// Headings only, with `- (none)` bodies: the smallest schema-valid summary.
pub fn minimal_schema_summary() -> String {
    let mut out: Vec<String> = Vec::new();
    for section in required() {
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
    if matches!(tail, "earlier entry left out]" | "earlier entries left out]" | "earlier user message condensed]" | "earlier user messages condensed]") {
        num.parse().ok()
    } else {
        None
    }
}

fn condensed_notice(count: usize) -> String {
    if count == 1 { "- [1 earlier entry left out]".to_owned() } else { format!("- [{count} earlier entries left out]") }
}

fn group_entries(lines: &[String]) -> Vec<String> {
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

/// Bounds a section's entries oldest-first so none is cut in its middle,
/// leaving a notice line reporting how many earlier ones were left out.
fn truncate_oldest_first(lines: &[String], per_section_chars: usize) -> String {
    let lines: Vec<String> = lines.iter().filter(|l| js_trim(l) != "- (none)").cloned().collect();
    if lines.is_empty() {
        return String::new();
    }
    let full = lines.join("\n");
    if utf16_len(&full) <= per_section_chars {
        return full;
    }
    let mut entries = group_entries(&lines);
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
    for section in LAYOUT.iter().filter(|section| !section.earlier || section_body_for(&sections, section.anchor).is_some()) {
        if !out.is_empty() {
            out.push(String::new());
        }
        out.push(section.heading.to_owned());
        let body_lines = section_lines(&sections, section.anchor);
        let trimmed = if section.anchor == "## User Messages" {
            truncate_oldest_first(&body_lines, per_section_chars)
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

/// What of a summary is history, in the order it gives way: the file index beside the summary names the files, then what is
/// finished, then what was found.
const HISTORY: [(&str, Option<&str>); 3] = [("## Relevant Files", None), ("## Progress", Some("### Done")), ("## Critical Context", None)];

/// `summary` with its history cut oldest-first until `fits`; constraints, permissions, decisions, open work and next steps
/// stay as written, whatever they take.
pub(super) fn shorten_history(summary: &str, fits: impl Fn(&str) -> bool) -> String {
    // A model that copied the header of the summary it rewrites leaves it before the first section.
    let mut text = js_trim(&summary[first_heading_offset(summary).unwrap_or(0)..]).to_owned();
    for (anchor, sub) in HISTORY {
        if fits(&text) {
            break;
        }
        let Some((start, end)) = body_range(&text, anchor, sub) else { continue };
        let lines: Vec<String> = text[start..end].split('\n').map(js_trim_end).filter(|l| !js_trim(l).is_empty()).map(str::to_owned).collect();
        let with = |chars: usize| {
            let kept = truncate_oldest_first(&lines, chars);
            let kept = if kept.is_empty() { "- (none)".to_owned() } else { kept };
            let blank = if end < text.len() { "\n\n" } else { "" };
            format!("{}{kept}{blank}{}", &text[..start], &text[end..])
        };
        let shorter = super::summary::largest_fitting(0, utf16_len(&text[start..end]), with, |text| fits(text)).unwrap_or_else(|| with(0));
        text = shorter;
    }
    text
}

/// The byte range of the body under a section heading, or under `sub` in it, outside code fences.
fn body_range(text: &str, anchor: &str, sub: Option<&str>) -> Option<(usize, usize)> {
    let (mut offset, mut in_fence, mut in_section, mut start) = (0, false, false, None);
    for raw in text.split('\n') {
        let next = (offset + raw.len() + 1).min(text.len());
        if is_fence(js_trim(raw)) {
            in_fence = !in_fence;
        } else if !in_fence {
            let section = is_known_section_heading(raw);
            if start.is_some() && (section || (sub.is_some() && heading_prefix(raw, "###"))) {
                return start.map(|start| (start, offset));
            }
            if section {
                in_section = heading_matches_anchor(js_trim_end(raw), anchor);
            }
            if in_section && start.is_none() && sub.map_or(section, |sub| js_trim_end(raw) == sub) {
                start = Some(next);
            }
        }
        offset = next;
    }
    start.map(|start| (start, text.len()))
}

/// An answer the output limit cut off, without the line it stopped in; `None` unless every section is there and it stopped in
/// the last of them, past its first line, so that nothing but the end of the least important section is missing.
pub(super) fn complete_when_cut(summary: &str) -> Option<String> {
    let (whole, stopped) = js_trim(summary).rsplit_once('\n')?;
    let whole = js_trim_end(whole);
    let last = LAYOUT.last()?;
    let (mut fence, mut section) = (None, "");
    for raw in whole.split('\n') {
        let line = js_trim(raw);
        let mark = line.get(..3).filter(|_| is_fence(line));
        match fence {
            None if mark.is_some() => fence = mark,
            Some(_) if mark == fence => fence = None,
            None if heading_prefix(line, "#") || heading_prefix(line, "##") => section = line,
            _ => {}
        }
    }
    let in_last = fence.is_none() && !stopped.starts_with('#') && heading_matches_anchor(section, last.anchor);
    (in_last && summary_is_schema_valid(whole) && !section_lines(&parse_sections(whole), last.anchor).is_empty()).then(|| whole.to_owned())
}
