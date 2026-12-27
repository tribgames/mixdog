//! `components/TurnDone.jsx`: the line pinned after a turn's output (`turndone`) and the one a status item ends with
//! (`statusdone`):
//!
//! ```text
//! ◈ Thought for 12s        (or: Response complete / Work complete in 12s / Cancelled after 12s)
//! ◈ Done · 2 tasks
//! ```
//!
//! Each may carry the right hint of the prompt (`renderRightHint`): a truncated, right-aligned cell of its own width with a
//! cell of margin on both sides, which takes its width from the line and leaves the rest to the text.

use mixdog_js::js_trim;
use mixdog_term::frame::Style;
use mixdog_term::paint::{Painter, TextWrap};
use mixdog_termtext::display_width;
use mixdog_termtext::wrap::wrap_text;
use mixdog_tui_style::Key;
use mixdog_tui_style::figures::TURN_DONE_MARKER;
use mixdog_tui_style::time_format::{DurationOptions, format_duration};

use super::layout::{Block, TextBox, rect};
use crate::hint_overprint::{DEFAULT_RIGHT_MESSAGE_WIDTH, clean_right_message, prompt_status_key};
use crate::{Run, runs_to_ansi, themed};

/// `renderRightHint(rightText, rightMessageWidth, rightTone)`: the cleaned message, its style and the width of its cell.
#[derive(Clone, Debug)]
pub(crate) struct RightHint {
    text: String,
    style: Style,
    width: usize,
}

impl RightHint {
    /// The hint of `message` (cleaned to one line) in the colour of `tone`, in a cell `width` wide (`Number(width) || 24`, at
    /// least 1); none for a blank message.
    pub(crate) fn new(message: &str, tone: &str, width: f64) -> Option<Self> {
        let text = clean_right_message(message);
        if text.is_empty() {
            return None;
        }
        let width = if width.is_nan() || width == 0.0 { f64::from(DEFAULT_RIGHT_MESSAGE_WIDTH) } else { width };
        Some(Self { text, style: themed(prompt_status_key(tone)), width: width.max(1.0).min(f64::from(u16::MAX)) as usize })
    }

    /// The columns the hint takes from a line: its cell and a cell of margin on each side.
    fn taken(&self) -> usize {
        self.width + 2
    }

    /// Paints the hint on row `y` of a line `columns` wide whose first cell is at `x`: the cell sits after the text's box
    /// (which is what the cell leaves of the line, none when the cell is wider than the line, so the cell then runs past
    /// the edge), the text truncated at its end and right-aligned in the cell, and nothing is drawn outside the cell.
    pub(crate) fn paint(&self, painter: &mut Painter, x: i32, y: i32, columns: usize) {
        let cell = x + columns.saturating_sub(self.taken()) as i32 + 1;
        let fitted = wrap_text(&self.text, self.width, TextWrap::TruncateEnd);
        let fitted = fitted.lines().next().unwrap_or("");
        let shown = display_width(fitted).min(self.width);
        let previous = painter.push_clip(rect(cell, y, self.width, 1));
        painter.line(cell + (self.width - shown) as i32, y, fitted, self.style);
        painter.pop_clip(previous);
    }
}

/// A line of runs truncated at its end, and the hint at its right.
pub(crate) struct DoneLine {
    margin_top: u16,
    columns: usize,
    left: TextBox,
    hint: Option<RightHint>,
}

impl DoneLine {
    fn new(margin_top: u16, runs: &[Run], hint: Option<RightHint>, columns: usize) -> Self {
        let left_width = columns.saturating_sub(hint.as_ref().map_or(0, RightHint::taken));
        Self { margin_top, columns, left: TextBox::new(runs_to_ansi(runs), Style::default(), TextWrap::TruncateEnd, left_width), hint }
    }
}

impl Block for DoneLine {
    fn rows(&self) -> u16 {
        self.margin_top + 1
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        let row = y + i32::from(self.margin_top);
        self.left.paint(painter, x, row);
        if let Some(hint) = &self.hint {
            hint.paint(painter, x, row, self.columns);
        }
    }
}

/// `String(value || fallback).trim() || fallback`.
fn trimmed_or(value: &str, fallback: &str) -> String {
    let value = js_trim(if value.is_empty() { fallback } else { value });
    if value.is_empty() { fallback.to_owned() } else { value.to_owned() }
}

/// What a turn's line says: how it ended and how long it took (`elapsed_ms` is a JavaScript number, so a NaN is no time,
/// and so is anything under a second).
pub(crate) fn turn_done_copy(elapsed_ms: f64, status: &str, tool_count: f64, verb: &str) -> String {
    let elapsed = format_duration(elapsed_ms, DurationOptions::default());
    let done_verb = trimmed_or(verb, "Thought");
    let elapsed_number = if elapsed_ms.is_nan() { 0.0 } else { elapsed_ms.max(0.0) };
    if status == "cancelled" {
        return if elapsed.is_empty() { "Cancelled".to_owned() } else { format!("Cancelled after {elapsed}") };
    }
    if tool_count > 0.0 {
        return if elapsed.is_empty() { "Work complete".to_owned() } else { format!("Work complete in {elapsed}") };
    }
    if elapsed_number > 0.0 && elapsed_number < 10_000.0 {
        return "Response complete".to_owned();
    }
    if elapsed.is_empty() { done_verb } else { format!("{done_verb} for {elapsed}") }
}

fn marker_run() -> Run {
    (format!("{TURN_DONE_MARKER} "), themed(Key::SpinnerGlyph))
}

/// `TurnDone`, `margin_top` rows below the row before it, in a terminal of `columns` columns.
pub(crate) fn turn_done(elapsed_ms: f64, status: &str, tool_count: f64, verb: &str, margin_top: u16, hint: Option<RightHint>, columns: usize) -> DoneLine {
    let copy = turn_done_copy(elapsed_ms, status, tool_count, verb);
    DoneLine::new(margin_top, &[marker_run(), (copy, themed(Key::ThinkingAccent))], hint, columns)
}

/// `StatusDone`.
pub(crate) fn status_done(label: &str, detail: &str, margin_top: u16, hint: Option<RightHint>, columns: usize) -> DoneLine {
    let mut runs = vec![marker_run(), (trimmed_or(label, "Complete"), themed(Key::ThinkingAccent))];
    let suffix = js_trim(detail);
    if !suffix.is_empty() {
        runs.push((format!(" \u{b7} {suffix}"), themed(Key::Subtle)));
    }
    DoneLine::new(margin_top, &runs, hint, columns)
}
