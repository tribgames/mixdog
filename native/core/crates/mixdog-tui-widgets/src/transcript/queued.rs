//! `components/QueuedCommands.jsx`: the lines typed while a turn is busy wait as dim bands just above the input box, and
//! become transcript rows only when they start executing.
//!
//! Each queued line reads as a band like a user message (the same background, the two-cell gutter, one cell short of the
//! right edge). The default shows the whole wrapped text at the width the promoted user row will use, so promotion does
//! not change its height; `compact` (the queue does not fit the frame) cuts each entry to one row.

use mixdog_js::{slice_utf16, utf16_len, value_to_string};
use mixdog_term::frame::Style;
use mixdog_term::paint::{Painter, TextWrap};
use mixdog_tui_style::{Key, theme_color};
use serde_json::Value;

use super::layout::{Block, TextBox, rect};
use crate::grid_color;

/// The gutter at the left of a band.
const GUTTER: usize = 2;

/// `String(value || '')`.
fn text_of(value: Option<&Value>) -> Option<String> {
    value
        .filter(|value| match value {
            Value::Null => false,
            Value::Bool(flag) => *flag,
            Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
            Value::String(text) => !text.is_empty(),
            _ => true,
        })
        .map(value_to_string)
}

/// What a waiting entry is shown as. A routine is named, with its event, as its marker row is; one from a core that
/// publishes no marker shows its instructions without the header line.
pub fn queued_text(entry: &Value) -> String {
    if let Some(name) = text_of(entry.pointer("/routineTrigger/name")) {
        return text_of(entry.pointer("/routineTrigger/event")).map_or_else(|| name.clone(), |event| format!("{name} \u{b7} {event}"));
    }
    let source = text_of(entry.get("displayText")).or_else(|| text_of(entry.get("text"))).unwrap_or_default();
    if entry.get("typed") != Some(&Value::Bool(true)) && source.starts_with("[Routine trigger]") {
        return source.split_once('\n').map_or_else(String::new, |(_, rest)| rest.trim_start_matches('\n').to_owned());
    }
    source
}

/// The compact form of an entry: its line breaks are spaces, and it is cut with an ellipsis when it is longer than
/// `content_width` UTF-16 units.
fn compact_text(source: &str, content_width: usize) -> String {
    let one_line = source.replace("\r\n", " ").replace('\n', " ");
    if utf16_len(&one_line) <= content_width {
        return one_line;
    }
    if content_width <= 1 {
        return "\u{2026}".repeat(content_width);
    }
    format!("{}\u{2026}", slice_utf16(&one_line, (content_width - 1).max(1)))
}

/// `QueuedCommands`.
pub(crate) struct QueuedCommands {
    band: usize,
    band_style: Style,
    entries: Vec<TextBox>,
}

impl QueuedCommands {
    /// The queue (`{ id, text, displayText }` entries), in a terminal of `columns` columns. An empty queue has no rows.
    pub(crate) fn new(queued: &[Value], columns: usize, compact: bool) -> Self {
        let band = columns.saturating_sub(1).max(1);
        let content = band.saturating_sub(GUTTER + 1);
        let compact_width = columns.saturating_sub(GUTTER + 2).max(1);
        let band_style = Style { bg: grid_color(theme_color(Key::UserMessageBackground)), ..Style::default() };
        let text_style = Style { fg: grid_color(theme_color(Key::MixdogIvory)), ..band_style };
        let entries = queued
            .iter()
            .map(|item| {
                let source = queued_text(item);
                let shown = if compact { compact_text(&source, compact_width) } else { source };
                TextBox::new(shown, text_style, TextWrap::Wrap, content)
            })
            .collect();
        Self { band, band_style, entries }
    }
}

impl Block for QueuedCommands {
    fn rows(&self) -> u16 {
        self.entries.iter().map(TextBox::rows).fold(0u16, u16::saturating_add)
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        let mut at = y;
        for entry in &self.entries {
            painter.fill(rect(x, at, self.band, entry.rows()), self.band_style);
            entry.paint(painter, x + GUTTER as i32, at);
            at += i32::from(entry.rows());
        }
    }
}
