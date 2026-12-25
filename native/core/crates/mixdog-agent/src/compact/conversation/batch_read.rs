//! A result of several parts trimmed for the summary: a batch `read`'s entries, or the `# …` sections of a search. The
//! excerpt budget is spread over the parts that succeeded while every header, range marker and failed part is kept.

use std::borrow::Cow;

use mixdog_js::utf16_len;

use super::head_tail_bounded;
use super::is_error_or_absent_result_body;

/// UTF-16 units reserved for the `\n… [N chars omitted]\n` separator inside a trimmed batch entry.
const BATCH_OMISSION_MARKER_RESERVE: usize = 32;
/// Minimum UTF-16 excerpt required for each nonempty `[ok]` batch entry; if protected material leaves
/// less room than this, the batch is kept verbatim rather than reduced to headers with empty excerpts.
const MIN_BATCH_ENTRY_EXCERPT_CHARS: usize = 400;

#[derive(Clone, Copy, PartialEq, Eq)]
enum BatchEntryStatus {
    Ok,
    Preserved,
}

struct BatchEntry<'a> {
    header: &'a str,
    body: &'a str,
    status: BatchEntryStatus,
}

pub(super) fn parse_batch_read_header(first_line: &str) -> Option<usize> {
    let rest = first_line.strip_prefix("read ")?;
    let digits_end = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_end == 0 {
        return None;
    }
    let count: usize = rest[..digits_end].parse().ok()?;
    if count < 2 {
        return None;
    }
    let after = &rest[digits_end..];
    if !after.is_empty() && !after.starts_with(' ') {
        return None;
    }
    Some(count)
}

fn is_valid_batch_entry_suffix(suffix: &str) -> bool {
    if suffix.is_empty() {
        return true;
    }
    if let Some(rest) = suffix.strip_prefix(" (truncated ") {
        return rest.ends_with(')');
    }
    if let Some(rest) = suffix.strip_prefix(" [= entry #") {
        let Some(rest) = rest.strip_suffix(", identical result omitted]") else {
            return false;
        };
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn parse_batch_entry_header(line: &str) -> Option<BatchEntryStatus> {
    if mixdog_tools::fs::is_view_header(line) {
        return Some(BatchEntryStatus::Ok);
    }
    if line.is_empty() || line.starts_with(char::is_whitespace) || line.starts_with('[') || line.starts_with("//") {
        return None;
    }
    for (tag, status) in [(" [ok]", BatchEntryStatus::Ok), (" [error]", BatchEntryStatus::Preserved), (" [absent]", BatchEntryStatus::Preserved)] {
        let Some(pos) = line.rfind(tag) else {
            continue;
        };
        if pos == 0 {
            continue;
        }
        let suffix = &line[pos + tag.len()..];
        if !is_valid_batch_entry_suffix(suffix) {
            continue;
        }
        let status = if suffix.starts_with(" [= entry #") { BatchEntryStatus::Preserved } else { status };
        return Some(status);
    }
    None
}

pub(super) fn is_batch_entry_header(line: &str) -> bool {
    parse_batch_entry_header(line).is_some()
}

/// Parses a `read_batch::render_text` body only when the number of parsed entries matches the batch
/// header's count exactly; returns `None` when entry boundaries are ambiguous so callers keep the original.
fn parse_batch_read_body(body: &str) -> Option<(&str, Vec<BatchEntry<'_>>)> {
    let (batch_header, rest) = body.split_once("\n\n")?;
    let expected_count = parse_batch_read_header(batch_header)?;
    let mut entry_starts: Vec<(usize, BatchEntryStatus)> = Vec::new();
    let first_line_end = rest.find('\n').unwrap_or(rest.len());
    let first_status = parse_batch_entry_header(&rest[..first_line_end])?;
    entry_starts.push((0, first_status));

    let mut search_from = 0;
    while let Some(rel) = rest[search_from..].find("\n\n") {
        let sep = search_from + rel;
        let next = sep + 2;
        if next >= rest.len() {
            break;
        }
        let line_end = rest[next..].find('\n').map_or(rest.len(), |i| next + i);
        if let Some(status) = parse_batch_entry_header(&rest[next..line_end]) {
            entry_starts.push((next, status));
        }
        search_from = sep + 1;
    }

    if entry_starts.len() != expected_count {
        return None;
    }

    let mut entries = Vec::with_capacity(expected_count);
    for (idx, &(start, status)) in entry_starts.iter().enumerate() {
        let end = if idx + 1 < entry_starts.len() { entry_starts[idx + 1].0 - 2 } else { rest.len() };
        let block = &rest[start..end];
        let (header, entry_body) = match block.split_once('\n') {
            Some((h, b)) => (h, b),
            None => (block, ""),
        };
        entries.push(BatchEntry { header, body: entry_body, status });
    }
    Some((batch_header, entries))
}

fn is_read_range_opening_line(line: &str) -> bool {
    (line.starts_with("[lines ") && line.ends_with(']'))
        || (line.starts_with("[window lines ") && line.ends_with(']'))
        || (line.starts_with("... [tail of ") && line.ends_with(']'))
}

fn is_read_range_footer_line(line: &str) -> bool {
    line.ends_with(']')
        && (line.starts_with("[lines ")
            || line.starts_with("[window lines ")
            || line.starts_with("[output capped at ")
            || line.starts_with("[tail incomplete: "))
}

fn split_read_entry_markers(body: &str) -> (Option<&str>, &str, Option<&str>) {
    if body.is_empty() {
        return (None, "", None);
    }
    let (opening, mut middle) = match body.split_once('\n') {
        Some((first, rest)) if is_read_range_opening_line(first) => (Some(first), rest),
        None if is_read_range_opening_line(body) => return (Some(body), "", None),
        _ => (None, body),
    };
    let closing = match middle.rsplit_once('\n') {
        Some((rest, last)) if is_read_range_footer_line(last) => {
            middle = rest;
            Some(last)
        }
        None if !middle.is_empty() && is_read_range_footer_line(middle) => {
            let last = middle;
            middle = "";
            Some(last)
        }
        _ => None,
    };
    (opening, middle, closing)
}

fn has_embedded_range_marker(middle: &str) -> bool {
    middle.lines().any(is_read_range_opening_line)
}

fn head_tail_within_budget(text: &str, budget_units: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= budget_units {
        return text.to_owned();
    }
    if budget_units <= BATCH_OMISSION_MARKER_RESERVE {
        let marker = format!("… [{} chars omitted]", units.len());
        return if utf16_len(&marker) < units.len() { marker } else { text.to_owned() };
    }
    let content_budget = budget_units - BATCH_OMISSION_MARKER_RESERVE;
    let head = (content_budget * 2) / 3;
    let tail = content_budget - head;
    head_tail_bounded(text, budget_units, head, tail)
}

/// Distributes `max_chars` across every `[ok]` entry in a batch `read` while preserving the batch header,
/// every entry's path/status/line-range markers, any `[error]`/`[absent]` entries verbatim, and any
/// multi-range entry verbatim. Returns `None` (keep batch verbatim) when protected entries leave less
/// than `MIN_BATCH_ENTRY_EXCERPT_CHARS` for any trimmed `[ok]` entry.
pub(super) fn trim_batch_read_body(body: &str, max_chars: usize) -> Option<String> {
    let original_units = utf16_len(body);
    if original_units <= max_chars {
        return None;
    }
    let (batch_header, entries) = parse_batch_read_body(body)?;
    trim_entries(&body[..batch_header.len() + 2], &entries, original_units, max_chars)
}

/// Whether a line of a search result reports what failed inside it: a failed section's body, or a warning naming the
/// folders or files that could not be read. The rows of a result open with their path, line number or symbol.
pub(super) fn reports_failure(line: &str) -> bool {
    is_error_or_absent_result_body(line) || line.starts_with("[warning]") || line.starts_with("... [warning]")
}

/// The parts of a search result, each opened by a `# …` line after a blank one (`fanout_sections` of grep, `fanout` and
/// `merge` of code_graph); a result without them is one part.
fn parse_sections(body: &str) -> Vec<BatchEntry<'_>> {
    const BOUNDARY: &str = "\n\n# ";
    let mut starts = vec![0];
    starts.extend(body.match_indices(BOUNDARY).map(|(at, _)| at + 2));
    let ends = starts.iter().skip(1).map(|start| start - 2).chain([body.len()]);
    starts
        .iter()
        .zip(ends)
        .map(|(&start, end)| {
            let block = &body[start..end];
            let (header, body) = block.split_once('\n').unwrap_or((block, ""));
            let status = if block.lines().any(reports_failure) { BatchEntryStatus::Preserved } else { BatchEntryStatus::Ok };
            BatchEntry { header, body, status }
        })
        .collect()
}

/// A search result cut to about `max_chars`: each section its share, one that reports a failure whole, or `head` and `tail`
/// units of the whole where it has no sections or too many to share. `None` keeps it verbatim.
pub(super) fn trim_search_body(body: &str, max_chars: usize, head: usize, tail: usize) -> Option<String> {
    let original_units = utf16_len(body);
    let sections = parse_sections(body);
    let failed = sections.iter().any(|section| section.status == BatchEntryStatus::Preserved);
    if (failed || sections.len() > 1)
        && let Some(trimmed) = trim_entries("", &sections, original_units, max_chars)
    {
        return Some(trimmed);
    }
    if failed {
        return None;
    }
    let shrunk = head_tail_bounded(body, max_chars, head, tail);
    (utf16_len(&shrunk) < original_units).then_some(shrunk)
}

/// `entries` after `lead`, cut to about `max_chars` in all.
fn trim_entries(lead: &str, entries: &[BatchEntry<'_>], original_units: usize, max_chars: usize) -> Option<String> {
    struct Prepared<'a> {
        header: &'a str,
        opening: Option<&'a str>,
        middle: &'a str,
        closing: Option<&'a str>,
        preserved_raw: Option<&'a str>,
        middle_units: usize,
    }

    let mut prepared = Vec::with_capacity(entries.len());
    // Account for the lead + "\n\n" separators between blocks.
    let mut fixed_units = utf16_len(lead) + entries.len().saturating_sub(1) * 2;
    let mut ok_indices: Vec<usize> = Vec::new();

    for (idx, entry) in entries.iter().enumerate() {
        // Multiple disjoint `[lines ...]` ranges inside one entry are kept verbatim so no inner range marker is lost.
        let markers =
            (entry.status == BatchEntryStatus::Ok).then(|| split_read_entry_markers(entry.body)).filter(|(_, middle, _)| !has_embedded_range_marker(middle));
        let Some((opening, middle, closing)) = markers else {
            fixed_units += utf16_len(entry.header);
            if !entry.body.is_empty() {
                fixed_units += 1 + utf16_len(entry.body);
            }
            prepared.push(Prepared { header: entry.header, opening: None, middle: "", closing: None, preserved_raw: Some(entry.body), middle_units: 0 });
            continue;
        };
        fixed_units += utf16_len(entry.header);
        if let Some(o) = opening {
            fixed_units += 1 + utf16_len(o);
        }
        if let Some(c) = closing {
            fixed_units += 1 + utf16_len(c);
        }
        let middle_units = utf16_len(middle);
        if !middle.is_empty() {
            fixed_units += 1;
            ok_indices.push(idx);
        }
        prepared.push(Prepared { header: entry.header, opening, middle, closing, preserved_raw: None, middle_units });
    }

    if ok_indices.is_empty() {
        return None;
    }

    // Water-filling allocation: short entries keep their full body; remaining budget is split evenly among long ones.
    let mut remaining_budget = max_chars.saturating_sub(fixed_units);
    let mut sorted_ok = ok_indices.clone();
    sorted_ok.sort_by_key(|&idx| prepared[idx].middle_units);
    let mut budgets = vec![0usize; prepared.len()];
    let mut remaining_count = sorted_ok.len();
    for idx in sorted_ok {
        let share = remaining_budget / remaining_count;
        let need = prepared[idx].middle_units;
        if need <= share {
            budgets[idx] = need;
            remaining_budget = remaining_budget.saturating_sub(need);
        } else {
            // Do not starve a nonempty `[ok]` entry down to an empty omission placeholder.
            if share < MIN_BATCH_ENTRY_EXCERPT_CHARS {
                return None;
            }
            budgets[idx] = share;
            remaining_budget = remaining_budget.saturating_sub(share);
        }
        remaining_count -= 1;
    }

    let mut rendered_blocks = Vec::with_capacity(prepared.len());
    for (idx, item) in prepared.iter().enumerate() {
        if let Some(raw_body) = item.preserved_raw {
            if raw_body.is_empty() {
                rendered_blocks.push(item.header.to_owned());
            } else {
                rendered_blocks.push(format!("{}\n{raw_body}", item.header));
            }
            continue;
        }
        let mut parts: Vec<Cow<'_, str>> = Vec::with_capacity(4);
        parts.push(Cow::Borrowed(item.header));
        if let Some(o) = item.opening {
            parts.push(Cow::Borrowed(o));
        }
        if !item.middle.is_empty() {
            let trimmed_mid = head_tail_within_budget(item.middle, budgets[idx]);
            parts.push(Cow::Owned(trimmed_mid));
        }
        if let Some(c) = item.closing {
            parts.push(Cow::Borrowed(c));
        }
        rendered_blocks.push(parts.join("\n"));
    }

    let rebuilt = format!("{lead}{}", rendered_blocks.join("\n\n"));
    (utf16_len(&rebuilt) < original_units).then_some(rebuilt)
}
