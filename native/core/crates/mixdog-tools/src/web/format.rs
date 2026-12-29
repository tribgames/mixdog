//! Model-facing text for the web tools. Offsets and lengths are in UTF-16 code
//! units, the unit the tools have always reported.

use std::sync::Arc;

use super::pipeline::Attempt;
use super::pipeline::Failure;
use super::pipeline::Page;
use crate::fs::RESULT_INLINE_MAX;

/// Below the longest answer that reaches the model whole ([`RESULT_INLINE_MAX`]) by the room the URL, title,
/// range and continuation lines take, so a default window is not left as a preview.
pub const DEFAULT_FETCH_MAX_LENGTH: u64 = 48_000;
/// More than a page's range and continuation line take together.
const RANGE_ROOM: usize = 200;

/// A page window.
#[derive(Clone, Debug)]
pub struct Window {
    pub content: String,
    pub total_length: u64,
    pub start: u64,
    pub end: u64,
    pub has_more: bool,
    pub next_start: Option<u64>,
    /// The default length or the page's share of the result (not the length asked for) cut the page.
    pub capped: bool,
}

pub enum FetchItem {
    /// `saved`: what is said of a binary response in place of its text.
    Success {
        requested_url: String,
        page: Arc<Page>,
        saved: Option<String>,
    },
    Error {
        url: String,
        error: String,
        error_code: String,
    },
}

/// `text[start..end]` in UTF-16 units; a window edge inside a surrogate pair
/// becomes U+FFFD.
fn slice_utf16(text: &str, start: usize, end: usize) -> String {
    if text.is_ascii() {
        return text[start..end].to_string();
    }
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[start..end])
}

fn utf16_length(text: &str) -> usize {
    if text.is_ascii() { text.len() } else { text.encode_utf16().count() }
}

fn is_high(unit: u16) -> bool {
    (0xd800..=0xdbff).contains(&unit)
}

fn is_low(unit: u16) -> bool {
    (0xdc00..=0xdfff).contains(&unit)
}

pub fn clip(text: &str, cap: usize) -> String {
    if utf16_length(text) > cap { format!("{}…", slice_utf16(text, 0, cap)) } else { text.to_string() }
}

/// The part each of several pages gets for all to fit in `room`: what the shorter leave goes to the longer.
fn fair_part(mut wanted: Vec<u64>, mut room: u64) -> u64 {
    wanted.sort_unstable();
    let mut left = wanted.len() as u64;
    for length in wanted {
        let part = room / left;
        if length > part {
            return part.max(1);
        }
        room -= length;
        left -= 1;
    }
    u64::MAX
}

/// The windows of `bodies`. Where the call asks for several addresses (`several`) they share what one result holds beside `fixed`,
/// the length of all its other text; an explicit 0 stays unlimited.
pub fn windows(bodies: &[&str], fixed: usize, several: bool, start_index: u64, max_length: Option<u64>) -> Vec<Window> {
    let share = if several && max_length != Some(0) {
        let longest = max_length.unwrap_or(DEFAULT_FETCH_MAX_LENGTH);
        let wanted = bodies.iter().map(|body| (utf16_length(body) as u64).saturating_sub(start_index).min(longest)).collect();
        fair_part(wanted, RESULT_INLINE_MAX.saturating_sub(fixed + bodies.len() * RANGE_ROOM) as u64)
    } else {
        u64::MAX
    };
    bodies.iter().map(|body| paginate(body, start_index, max_length, share)).collect()
}

/// `max_length`: `None` = default window, `Some(0)` = unlimited; no more than `share` either way.
fn paginate(content: &str, start_index: u64, max_length: Option<u64>, share: u64) -> Window {
    let total = utf16_length(content) as u64;
    let start = start_index;
    if start >= total {
        return Window { content: String::new(), total_length: total, start, end: start, has_more: false, next_start: None, capped: false };
    }
    let limit = match max_length {
        None => DEFAULT_FETCH_MAX_LENGTH,
        Some(0) => total - start,
        Some(length) => length,
    };
    let capped = max_length.is_none() || share < limit;
    let limit = limit.min(share);
    let raw_end = total.min(start.saturating_add(limit));
    let end = if raw_end < total && !content.is_ascii() {
        let units: Vec<u16> = content.encode_utf16().collect();
        let (high, low) = (units[raw_end as usize - 1], units[raw_end as usize]);
        if is_high(high) && is_low(low) { if raw_end - 1 > start { raw_end - 1 } else { raw_end + 1 } } else { raw_end }
    } else {
        raw_end
    };
    let slice = slice_utf16(content, start as usize, end as usize);
    let has_more = end < total;
    Window { content: slice, total_length: total, start, end, has_more, next_start: has_more.then_some(end), capped: has_more && capped }
}

/// Footer for a page cut short, naming the `startIndex` that continues; one of `several` continues in a call of its own, since a
/// `startIndex` is for every address of a call.
pub fn continuation(window: &Window, several: bool) -> String {
    let (Some(next), true) = (window.next_start, window.has_more) else {
        return String::new();
    };
    let (start, end, total) = (window.start, window.end, window.total_length);
    let how = if several { "fetch this URL alone with " } else { "" };
    if window.capped {
        format!("\n\n[output capped at {} chars; chars {start}-{end} of {total}; {how}startIndex:{next} for more]", end - start)
    } else {
        format!("\n\n[chars {start}-{end} of {total}; {how}startIndex:{next} for more]")
    }
}

fn diagnostics(error_code: Option<&str>, is_error: bool, failures: &[Failure], attempts: &[Attempt]) -> Vec<String> {
    let mut lines = Vec::new();
    if let Some(code) = error_code {
        lines.push(format!("errorCode: {code}"));
    }
    let noteworthy = error_code.is_some() || is_error || !failures.is_empty() || attempts.iter().any(|attempt| !attempt.ok);
    if !attempts.is_empty() && noteworthy {
        let rendered: Vec<String> =
            attempts.iter().map(|attempt| format!("{}={} ({}ms)", attempt.stage, attempt.code.as_deref().unwrap_or("success"), attempt.elapsed_ms)).collect();
        lines.push(format!("attempts: {}", rendered.join(" -> ")));
    }
    for failure in failures {
        let status = failure.status.map(|s| format!(" HTTP {s}")).unwrap_or_default();
        let code = if failure.code.is_empty() { String::new() } else { format!(" [{}]", failure.code) };
        lines.push(format!("failure: {}{code}{status}: {}", failure.extractor, failure.error));
    }
    lines
}

fn page_text(requested_url: &str, page: &Page, saved: Option<&str>, window: &Window, several: bool) -> String {
    let meta = format!("range={}..{}/{}", window.start, window.end, window.total_length);
    let url = &page.url;
    let label = if requested_url.is_empty() || requested_url == url { url.clone() } else { format!("{requested_url} → {url}") };
    let title = if saved.is_some() { String::new() } else { mixdog_js::js_words(&page.title).collect::<Vec<_>>().join(" ") };
    let mut head = vec![format!("{label} ({meta})")];
    if !title.is_empty() {
        head.push(format!("title: {title}"));
    }
    if page.truncated {
        head.push("[response truncated at 10 MB]".to_string());
    }
    head.extend(diagnostics(None, false, &page.failures, &page.attempts));
    format!("{}\n\n{}{}", head.join("\n"), window.content, continuation(window, several))
}

/// The answer of a call, `lead` first. `start_index` and `max_length` are the call's own.
pub fn format_fetch(items: &[&FetchItem], lead: &str, urls_truncated: usize, start_index: u64, max_length: Option<u64>) -> String {
    const BETWEEN: &str = "\n\n---\n\n";
    if items.is_empty() {
        return "(no fetch results)".to_string();
    }
    let note = if urls_truncated > 0 {
        format!("[fetched first {} of {urls_truncated} URLs; call web_fetch again for the rest]\n\n", items.len())
    } else {
        String::new()
    };
    let several = items.len() > 1;
    let whole = |text: &str| paginate(text, 0, Some(0), u64::MAX);
    let mut fixed = utf16_length(lead) + utf16_length(&note) + BETWEEN.len() * (items.len() - 1);
    let mut bodies = Vec::new();
    let mut rendered: Vec<Option<String>> = Vec::new();
    for item in items {
        let (length, text) = match item {
            FetchItem::Error { url, error, error_code } => {
                let summary = mixdog_js::js_words(error).collect::<Vec<_>>().join(" ");
                let text = format!("[{url}] {error_code}: {summary}");
                (utf16_length(&text), Some(text))
            }
            FetchItem::Success { requested_url, page, saved: Some(saved) } => {
                let text = page_text(requested_url, page, Some(saved), &whole(saved), several);
                (utf16_length(&text), Some(text))
            }
            FetchItem::Success { requested_url, page, saved: None } => {
                bodies.push(page.content.as_str());
                (utf16_length(&page_text(requested_url, page, None, &whole(""), several)), None)
            }
        };
        fixed += length;
        rendered.push(text);
    }
    let mut windows = windows(&bodies, fixed, several, start_index, max_length).into_iter();
    let rendered: Vec<String> = items
        .iter()
        .zip(rendered)
        .filter_map(|(item, text)| match item {
            FetchItem::Success { requested_url, page, saved: None } => Some(page_text(requested_url, page, None, &windows.next()?, several)),
            _ => text,
        })
        .collect();
    format!("{lead}{note}{}", rendered.join(BETWEEN))
}
