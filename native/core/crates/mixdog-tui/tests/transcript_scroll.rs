//! The Rust transcript scroll engine: the `MIXDOG_TUI_SCROLL_*` tuning and the wheel acceleration, the reading anchor
//! arithmetic, the render-time lock and the post-commit reconciliation over seeded states, scripted scroll sequences (manual
//! scroll, glide, history paging, blocked read-back, coalesced wheel), the swap reset and the activity signatures; and the
//! port of `use-transcript-scroll.test.mjs` and `use-transcript-activity.test.mjs` (the selection tests of the first belong to
//! the mouse module).

use mixdog_tui::transcript::scroll::anchor::{Anchor, Geometry};
use mixdog_tui::transcript::scroll::engine::{ScrollHost, TranscriptScroll};
use mixdog_tui::transcript::scroll::lock::{CommitFrame, RowIndex};
use serde_json::json;

/// A host that records the history restores and has no selection.
#[derive(Default)]
struct Host {
    before: bool,
    after: bool,
    restores: bool,
    older: usize,
    newer: usize,
}

impl ScrollHost for Host {
    fn history_before(&self) -> bool {
        self.before
    }
    fn history_after(&self) -> bool {
        self.after
    }
    fn restore_older(&mut self) -> bool {
        self.older += 1;
        self.restores
    }
    fn restore_newer(&mut self) -> bool {
        self.newer += 1;
        self.restores
    }
}

fn host() -> Host {
    Host { restores: true, ..Host::default() }
}

fn geometry_of(heights: &[usize], view: usize) -> Geometry {
    let mut rows = vec![0];
    for height in heights {
        rows.push(rows.last().copied().unwrap_or(0) + height);
    }
    Geometry {
        total_rows: *rows.last().unwrap_or(&0),
        ids: (0..heights.len()).map(|index| json!(format!("i{index}"))).collect(),
        prefix_rows: Some(rows),
        view_rows: view,
        render_offset: 0.0,
    }
}

/// The scroll state of a ten-item, hundred-row transcript in a ten-row viewport, following the tail.
fn transcript(heights: &[usize], view: usize) -> TranscriptScroll {
    let geom = geometry_of(heights, view);
    TranscriptScroll { max_scroll_rows: geom.total_rows.saturating_sub(view), following: true, geom, ..TranscriptScroll::default() }
}

// ── use-transcript-scroll.test.mjs ───────────────────────────────────────────────────────────────────────────────────────

#[test]
fn manual_scroll_captures_the_anchor_and_a_near_bottom_scroll_snaps_back_to_the_tail() {
    let mut scroll = transcript(&[10; 10], 10);
    let mut host = host();
    scroll.scroll_rows(&mut host, 3.0, false);
    assert_eq!((scroll.target, scroll.position, scroll.following), (3.0, 3.0, false));
    assert_eq!(scroll.anchor, Some(Anchor { id: json!("i8"), offset: 7.0 }));
    assert!(!scroll.anchor_dirty);
    assert_eq!(scroll.scroll_offset, 3);

    scroll.scroll_rows(&mut host, -1.0, false);
    assert_eq!(scroll.target, 0.0, "within the snap band the target lands on 0");
    assert!(scroll.following);
    assert_eq!(scroll.anchor, None);
    assert_eq!(scroll.scroll_offset, 0);

    scroll.scroll_rows(&mut host, 4.0, true);
    assert_eq!(scroll.target, 4.0);
    assert_eq!(scroll.scroll_offset, 0, "a smooth scroll publishes through the glide, not synchronously");
    assert!(scroll.glide_running());
    while scroll.glide_tick() {}
    assert_eq!((scroll.position, scroll.scroll_offset), (4.0, 4));
    assert!(!scroll.following, "landing above the tail leaves follow off");

    scroll.reset_transcript_scroll();
    assert_eq!((scroll.target, scroll.scroll_offset), (0.0, 0));
    assert!(scroll.following);
}

#[test]
fn an_upward_intent_blocked_by_a_zero_committed_max_is_replayed_once_the_max_is_available() {
    let mut scroll = transcript(&[10; 10], 10);
    let mut host = host();
    scroll.max_scroll_rows = 0;
    scroll.scroll_rows(&mut host, 5.0, false);
    assert_eq!(scroll.target, 0.0);
    assert!(!scroll.following, "the blocked intent still cancels follow");
    scroll.max_scroll_rows = 90;
    scroll.replay_pending_readback(&mut host);
    assert_eq!(scroll.target, 5.0, "the preserved readback rows are applied");
    assert_eq!(scroll.anchor, Some(Anchor { id: json!("i8"), offset: 5.0 }));
}

#[test]
fn scrolling_past_either_edge_pages_transcript_history_after_capturing_a_restore_anchor() {
    let mut scroll = transcript(&[10; 10], 10);
    let mut host = host();
    host.before = true;
    scroll.target = 90.0;
    scroll.scroll_rows(&mut host, 1.0, false);
    assert_eq!(host.older, 1);
    assert_eq!(scroll.anchor, Some(Anchor { id: json!("i0"), offset: 0.0 }));
    assert_eq!(scroll.target, 90.0, "paging older does not move the target");
    assert!(!scroll.following);

    host.before = false;
    host.after = true;
    scroll.target = 0.0;
    scroll.scroll_rows(&mut host, -1.0, false);
    assert_eq!(host.newer, 1);
    assert_eq!(scroll.target, 90.0, "paging newer keeps a positive anchored target");
    assert_eq!(scroll.scroll_offset, 90);
}

// ── what the golden does not reach ───────────────────────────────────────────────────────────────────────────────────────

#[test]
fn the_anchor_lock_keeps_the_top_item_still_when_an_item_above_grows() {
    let mut scroll = transcript(&[10; 10], 10);
    let mut host = host();
    scroll.scroll_rows(&mut host, 30.0, false);
    let locked = scroll.anchor.clone().expect("a reading anchor");
    assert_eq!(locked, Anchor { id: json!("i6"), offset: 0.0 });
    // The first item grows by four rows: the anchored item starts four rows lower and the target follows it.
    let grown = geometry_of(&[14, 10, 10, 10, 10, 10, 10, 10, 10, 10], 10);
    let offset = scroll.resolve_render_scroll_offset(&grown.ids, RowIndex { total_rows: grown.total_rows, prefix_rows: grown.prefix_rows.as_deref() }, 10, 0);
    assert_eq!(offset, 30.0, "the item at the top stays at the top: the rows below it did not change");
    let shrunk_below = geometry_of(&[10, 10, 10, 10, 10, 10, 10, 10, 10, 20], 10);
    let offset = scroll.resolve_render_scroll_offset(
        &shrunk_below.ids,
        RowIndex { total_rows: shrunk_below.total_rows, prefix_rows: shrunk_below.prefix_rows.as_deref() },
        10,
        0,
    );
    assert_eq!(offset, 40.0, "rows appended below the anchor raise the bottom-relative offset");
}

fn commit_frame(grown: &Geometry, previous_total_rows: usize) -> CommitFrame<'_> {
    CommitFrame {
        drag_active: false,
        total_rows: grown.total_rows,
        previous_total_rows,
        prefix_rows: grown.prefix_rows.as_deref(),
        ids: &grown.ids,
        view_rows: 10,
        max_rows: grown.total_rows - 10,
    }
}

#[test]
fn a_streaming_tail_is_followed_only_while_armed() {
    let mut scroll = transcript(&[10; 10], 10);
    let mut host = host();
    let grown = geometry_of(&[10, 10, 10, 10, 10, 10, 10, 10, 10, 13], 10);
    scroll.sync_reading_anchor_after_commit(&commit_frame(&grown, 100));
    assert_eq!((scroll.target, scroll.following), (0.0, true), "an armed follow stays on the tail");
    scroll.scroll_rows(&mut host, 20.0, false);
    assert!(!scroll.following);
    scroll.sync_reading_anchor_after_commit(&commit_frame(&grown, 103));
    assert_eq!(scroll.target, 23.0, "a reader keeps the row at the viewport top: the offset rises by the three rows of growth");
}

#[test]
fn bulk_replacement_returns_to_the_live_tail() {
    let mut scroll = TranscriptScroll::default();
    scroll.swap_reset(&[json!("a"), json!("b")]);
    scroll.following = false;
    scroll.target = 7.0;
    scroll.swap_reset(&[json!("a"), json!("b"), json!("c")]);
    assert_eq!(scroll.target, 7.0, "a live append keeps the position");
    scroll.swap_reset(&[json!("z"), json!("b"), json!("c")]);
    assert_eq!((scroll.target, scroll.following), (0.0, true), "a changed head is a bulk swap");
}
