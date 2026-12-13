//! The application's side of the mouse ([`MouseHost`], [`RenderStore`], [`SelectionIo`]).

use mixdog_term::selection::{CellSpan, SelectionRect as TermRect, read_selection};

use super::super::AppState;
use super::Render;
use super::editor_tone;
use crate::handlers::host::GlobalKeyHost;
use crate::mouse::follow::{DrawnItem, RowText};
use crate::mouse::host::{PromptSelection, RenderStore, SelectionIo};
use crate::mouse::{HintTone as MouseHint, Mouse, MouseHost, SlashPalette as MousePalette};
use crate::slash::commands::OverlayOwner;

impl AppState {
    fn render_view(&mut self) -> Render<'_> {
        Render { grid: &self.rendered_grid, selection: &mut self.render_selection, frame: &mut self.frame_requested, repaint: &mut self.repaint_requested }
    }
}

impl RenderStore for AppState {
    fn word_rect_at(&mut self, x: i32, y: i32) -> Option<CellSpan> {
        self.render_view().word_rect_at(x, y)
    }

    fn line_rect_at(&mut self, y: i32) -> Option<CellSpan> {
        self.render_view().line_rect_at(y)
    }

    fn set_render_selection(&mut self, rect: Option<&TermRect>) {
        self.render_view().set_render_selection(rect);
    }

    fn force_render_repaint(&mut self) {
        self.render_view().force_render_repaint();
    }

    fn frame_session(&self) -> Option<&str> {
        self.rendered_grid.as_ref().map(|_| self.window_session.as_str())
    }

    fn frame_columns(&self) -> usize {
        self.view_columns
    }

    fn content_row_at(&mut self, y: i32) -> Option<(usize, usize)> {
        self.shown_row(y)
    }

    fn item_id_at(&mut self, index: usize) -> Option<String> {
        self.shown_id(index)
    }

    fn find_item(&mut self, item: &str, index: usize) -> Option<usize> {
        self.shown_index(item, index)
    }

    fn drawn_items(&mut self) -> Option<(usize, usize)> {
        self.shown_run()
    }

    fn drawn_item(&mut self, index: usize) -> Option<DrawnItem> {
        self.shown_item(index)
    }

    fn content_row_text(&mut self, index: usize, row: usize) -> Option<RowText> {
        self.shown_row_text(index, row)
    }

    fn item_rows_text(&mut self, index: usize, lo: usize, hi: usize) -> Option<Vec<RowText>> {
        self.shown_item_text(index, lo, hi)
    }

    fn still_rows(&mut self, index: usize, lo: usize, hi: usize) -> Option<Vec<RowText>> {
        self.shown_still_rows(index, lo, hi)
    }

    fn frame_selection_text(&mut self, rect: &TermRect) -> Option<String> {
        let grid = self.rendered_grid.as_ref()?;
        read_selection(grid, &grid.soft_wrap, rect).text
    }
}

impl SelectionIo for AppState {
    fn scroll_target(&self) -> f64 {
        self.scroll.target
    }
}

impl MouseHost for AppState {
    fn prompt(&mut self) -> Option<&mut dyn PromptSelection> {
        self.editor.as_mut().map(|editor| editor as &mut dyn PromptSelection)
    }

    fn stop_smooth_scroll(&mut self) {
        self.scroll.stop_smooth_scroll();
    }

    fn queue_scroll_coalesced(&mut self, mouse: &mut Mouse, rows: f64) {
        let now = self.clock.now();
        let coalesce_ms = mouse.config().tuning.coalesce_ms;
        if let Some(rows) = self.scroll_coalescer.queue(rows, now, coalesce_ms) {
            self.scroll_rows_with(mouse, rows);
        }
    }

    fn scroll_transcript_rows(&mut self, mouse: &mut Mouse, rows: f64) {
        self.scroll_rows_with(mouse, rows);
    }

    fn bottom_slack_rows(&self) -> f64 {
        self.scroll.bottom_slack_rows as f64
    }

    fn slash_palette(&self) -> MousePalette {
        let palette = self.palette();
        MousePalette { open: palette.slash_palette_open, count: palette.slash_commands.len() }
    }

    fn overlay_owner(&self) -> OverlayOwner {
        self.overlay_owner_now()
    }

    fn step_slash_index(&mut self, wheel_dir: i32, count: usize) {
        let next = self.slash_index as i64 - i64::from(wheel_dir);
        self.slash_index = next.clamp(0, count.saturating_sub(1) as i64) as usize;
    }

    fn passthrough_ctrl_wheel_zoom(&mut self) {
        self.zoom_passthrough();
    }

    fn write_clipboard(&mut self, text: &str) -> Result<(), String> {
        GlobalKeyHost::copy_to_clipboard(self, text)
    }

    fn show_selection_copy_hint(&mut self, message: &str, tone: MouseHint) {
        let now = self.clock.now();
        self.prompt.hint.show(message, editor_tone(tone), None, now);
    }
}
