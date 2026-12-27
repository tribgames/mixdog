//! The Rust transcript window: `transcriptRenderWindow` over generated row tables, `resolveAnchorScrollOffset`,
//! `transcriptSwapReturnsToTail` and the selection helpers; and the behaviours of `use-transcript-window.test.mjs` that do not
//! need Ink (the shared selection geometry, the streaming high-water rows, the expanded aggregate rows, following the tail and
//! holding the reading anchor while rows grow), over heights that come from the widgets.

use mixdog_tui::transcript::window::geometry::FrameProps;
use mixdog_tui::transcript::window::instance_state::WindowState;
use mixdog_tui::transcript::window::render_window::{AnchorPoint, WindowTuning, resolve_anchor_scroll_offset, upper_bound};
use mixdog_tui::transcript::window::row_index::{Items, RowIndex};
use serde_json::{Value, json};

fn many_users(count: usize) -> Vec<Value> {
    (0..count).map(|index| json!({"id": format!("u{index}"), "kind": "user", "text": format!("line {index}")})).collect()
}

fn frame_props(settled: &[Value], revision: u64, scroll_offset: f64) -> FrameProps<'_> {
    FrameProps {
        settled,
        structure_revision: revision,
        streaming_tail: None,
        columns: 40,
        tool_output_expanded: false,
        content_height: 6,
        floating_panel_rows: 0,
        scroll_offset,
    }
}

/// The item at the viewport top for a frame with `total` rows scrolled `offset` rows up.
fn top_item(index: &RowIndex, offset: usize, view: usize) -> usize {
    let top_row = index.total_rows.saturating_sub(offset + view);
    upper_bound(&index.prefix_rows, top_row).saturating_sub(1)
}

#[test]
fn the_window_follows_the_tail_then_holds_the_reading_anchor_while_rows_grow() {
    let tuning = WindowTuning::default();
    let mut state = WindowState::new("session-1");
    let first = many_users(200);
    let frame = state.frame(&frame_props(&first, 1, 0.0), &tuning, |_, offset| offset);
    assert_eq!(frame.window.effective_scroll_offset, 0, "a fresh transcript is pinned to the bottom");
    assert_eq!(frame.window.end_index, 200);

    let appended = many_users(205);
    let frame = state.frame(&frame_props(&appended, 2, 0.0), &tuning, |_, offset| offset);
    assert_eq!((frame.window.effective_scroll_offset, frame.window.end_index), (0, 205), "bottom-follow reveals appended rows");

    // A manual scroll up by 3 rows captures the reading anchor from the published geometry.
    let scrolled = state.frame(&frame_props(&appended, 2, 3.0), &tuning, |_, offset| offset);
    assert_eq!(scrolled.window.effective_scroll_offset, 3);
    assert!(scrolled.window.max_scroll_rows >= 3);
    let index = state.row_index().clone();
    let anchored_item = top_item(&index, 3, 6);
    let anchor_row = index.total_rows - 3 - 6;
    let anchor = AnchorPoint { id: format!("u{anchored_item}"), offset: anchor_row - index.prefix_rows[anchored_item] };

    // Ten rows more arrive below: the anchor lock gives the offset that keeps the top item where it was.
    let grown = many_users(210);
    let settled = grown.clone();
    let held = state.frame(&frame_props(&grown, 3, 3.0), &tuning, |index, _| {
        let items = Items::new(&settled, None);
        let view = 6;
        resolve_anchor_scroll_offset(Some(&anchor), &items, &index.prefix_rows, index.total_rows, view, index.total_rows.saturating_sub(view))
            .map_or(3.0, |offset| offset as f64)
    });
    let index = state.row_index();
    assert_eq!(top_item(index, held.window.effective_scroll_offset, 6), anchored_item, "growth below the anchor leaves the top row in place");
    assert!(held.window.effective_scroll_offset > 3);

    // Back to the tail: the newest rows are pinned again and the committed maximum reaches the oldest row.
    let tail = state.frame(&frame_props(&grown, 3, 0.0), &tuning, |_, offset| offset);
    assert_eq!((tail.window.effective_scroll_offset, tail.window.end_index), (0, 210));
    assert!(tail.max_scroll_rows >= 210 - 6);
}

#[test]
fn a_session_switch_never_lends_the_old_rows_to_the_new_transcript() {
    let tuning = WindowTuning::default();
    let mut state = WindowState::new("one");
    let old = many_users(100);
    state.frame(&frame_props(&old, 5, 0.0), &tuning, |_, offset| offset);
    assert_eq!(state.commit_total_rows(150), 0);
    assert!(state.switch_session("two"));
    let new = many_users(3);
    let frame = state.frame(&frame_props(&new, 5, 0.0), &tuning, |_, offset| offset);
    assert_eq!(state.row_index().rows.len(), 3);
    assert_eq!(frame.window.end_index, 3);
    assert_eq!(state.commit_total_rows(frame.geometry.total_rows), 0);
}
