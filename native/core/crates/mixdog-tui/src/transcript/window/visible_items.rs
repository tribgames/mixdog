use mixdog_tui_widgets::transcript::tool_failures::should_suppress_fully_failed_tool_item;
use serde_json::Value;

use super::heights::item_kind;
use super::render_window::RenderWindow;
use super::row_index::Items;

/// `visibleTranscriptItems`: the mounted items of the window.
pub fn visible_transcript_items<'a>(items: &Items<'a>, window: &RenderWindow) -> Vec<&'a Value> {
    (window.start_index..window.end_index.min(items.len())).filter_map(|at| items.get(at)).collect()
}

/// Where the overlay hint of the prompt attaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OverlayHint {
    /// The last mounted item that is drawn (a suppressed failed tool batch is skipped), if any.
    pub attach_item_index: Option<usize>,
    /// The view is at the live tail.
    pub tail_pinned: bool,
    /// The hint is drawn on the last item's row.
    pub on_last_item: bool,
    /// The hint has no item to attach to and is drawn in the guard row.
    pub fallback_row: bool,
}

/// `overlayHintPlacement` over the mounted items.
pub fn overlay_hint_placement(
    rendered: &[&Value],
    window: &RenderWindow,
    overlay_hint_requested: bool,
    floating_panel_rows: usize,
    transcript_guard_rows: usize,
) -> OverlayHint {
    let attach_item_index = rendered.iter().rposition(|item| !(item_kind(item) == "tool" && should_suppress_fully_failed_tool_item(item)));
    let tail_pinned = window.effective_scroll_offset == 0;
    let on_last_item = overlay_hint_requested && floating_panel_rows == 0 && window.bottom_spacer_rows == 0 && tail_pinned && attach_item_index.is_some();
    let fallback_row = overlay_hint_requested && floating_panel_rows == 0 && transcript_guard_rows > 0 && !on_last_item;
    OverlayHint { attach_item_index, tail_pinned, on_last_item, fallback_row }
}
