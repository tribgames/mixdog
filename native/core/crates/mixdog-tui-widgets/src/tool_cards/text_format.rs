//! The width and theme bound text helpers of the tool card (`tool-execution/text-format.mjs`): the visible budget of one
//! collapsed result line, the `+N` / `-N` line counts coloured, and the fitting of a line to a width.

use mixdog_termtext::display_width;
use mixdog_tui_style::Key;
use mixdog_view_model::card_model::{MIN_RESULT_LINE_CHARS, RESULT_LINE_HARD_MAX, safe_inline_text, split_line_delta_tokens};

use crate::{Run, themed};

/// The visible width budget of one collapsed result line at `columns` (0 is the default 80).
pub fn result_line_max_chars(columns: usize) -> usize {
    let columns = if columns == 0 { 80 } else { columns };
    RESULT_LINE_HARD_MAX.min(MIN_RESULT_LINE_CHARS.max(columns.saturating_sub(7)))
}

/// `text` as runs of `color`, the signed line counts ("+12 Lines") in the success and error colours.
pub fn delta_text_runs(text: &str, color: Key) -> Vec<Run> {
    split_line_delta_tokens(text)
        .into_iter()
        .map(|part| {
            let key = match part.delta {
                Some('+') => Key::Success,
                Some(_) => Key::Error,
                None => color,
            };
            (part.text, themed(key))
        })
        .collect()
}

/// Trims `text` from the end (by display width) so it fits `max_width`, appending an ellipsis. The text is made one row first.
pub fn truncate_to_width(text: &str, max_width: usize) -> String {
    let text = safe_inline_text(text);
    if max_width < 1 {
        return String::new();
    }
    if display_width(&text) <= max_width {
        return text;
    }
    let mut out = String::new();
    for ch in text.chars() {
        let mut probe = out.clone();
        probe.push(ch);
        probe.push('\u{2026}');
        if display_width(&probe) > max_width {
            break;
        }
        out.push(ch);
    }
    out.push('\u{2026}');
    out
}

/// One result line made a row that fits the collapsed budget of `columns`.
pub fn fit_result_line(line: &str, columns: usize) -> String {
    let max = result_line_max_chars(columns);
    let text = safe_inline_text(line);
    if display_width(&text) > max { truncate_to_width(&text, max) } else { text }
}
