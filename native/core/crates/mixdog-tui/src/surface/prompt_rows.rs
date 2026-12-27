//! The row counts the prompt box and the text-entry panel reserve. The wrap arithmetic itself is the widgets' own
//! (`mixdog_tui_widgets::text_layout`); this module adds the two reservations only the shell layout makes and keeps the row counts in
//! step with the draft.

use mixdog_termtext::wrap::{WrapOptions, wrap_ansi};
use mixdog_tui_widgets::text_layout::wrapped_text_rows;

/// The last answer of [`prompt_content_rows`]: the layout asks for the same draft at the same width on every render.
#[derive(Clone, Debug, Default)]
pub struct PromptRowsCache {
    entry: Option<(String, usize, usize)>,
}

impl PromptRowsCache {
    /// `promptContentRows(value, contentColumns)`: the rows the prompt draft takes at `content_columns` columns. The editor
    /// appends a blank trailing cell when the caret is at the end of the input so the native cursor always has a cell; the
    /// layout does not own the caret offset, so it reserves for the worst common case. That can over-reserve one row at an
    /// exact wrap boundary but never under-reserves, which keeps transcript rows out of the prompt box.
    pub fn content_rows(&mut self, value: &str, content_columns: usize) -> usize {
        let width = content_columns.max(1);
        if let Some((text, cached_width, rows)) = &self.entry {
            if *cached_width == width && text == value {
                return *rows;
            }
        }
        let rows = wrapped_text_rows(&format!("{value} "), width);
        self.entry = Some((value.to_owned(), width, rows));
        rows
    }
}

/// `queuedBandRows(text, width)`: the rows one queued steering band takes when its full text renders wrapped at `width`
/// content columns (the same wrap call the renderer uses, so the reservation matches the rendered height).
pub fn queued_band_rows(text: &str, width: usize) -> usize {
    if text.is_empty() {
        return 1;
    }
    wrap_ansi(text, width.max(1), WrapOptions { hard: true, trim: false, word_wrap: true }).split('\n').count().max(1)
}
