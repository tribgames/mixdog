/// A selection rect on the screen grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelectionRect {
    pub mode: Option<String>,
    pub x1: i64,
    pub y1: i64,
    pub x2: i64,
    pub y2: i64,
    pub clip_y1: Option<i64>,
    pub clip_y2: Option<i64>,
    pub capture_text: Option<bool>,
}

/// `selectionRectIsDegenerate`: a rect whose two ends sit on the same cell selects nothing.
pub fn selection_rect_is_degenerate(rect: &SelectionRect) -> bool {
    rect.x1 == rect.x2 && rect.y1 == rect.y2
}

/// A viewport's row range, top and bottom inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RowRange {
    pub top: i64,
    pub bottom: i64,
}

/// `Number(value) || 0`.
fn number_or_zero(value: f64) -> f64 {
    if value.is_nan() { 0.0 } else { value }
}

/// `transcriptViewportRowRange`: the viewport's rows normalised, the bottom never above the top (a missing one is the top).
pub fn transcript_viewport_row_range(top: Option<f64>, bottom: Option<f64>) -> RowRange {
    let top = number_or_zero(top.unwrap_or(0.0)).max(0.0);
    let bottom = number_or_zero(bottom.unwrap_or(top));
    RowRange { top: top as i64, bottom: bottom.max(top) as i64 }
}

/// `statusBandRowRange`: the bottom statusline band, the last `statusline_band_rows` rows of the frame (a missing frame
/// height means 24 rows).
pub fn status_band_row_range(frame_rows: f64, statusline_band_rows: usize) -> RowRange {
    let wanted = if number_or_zero(frame_rows) == 0.0 { 24.0 } else { frame_rows };
    let rows = wanted.max(1.0) as i64;
    let top = (rows - statusline_band_rows as i64).max(0);
    RowRange { top, bottom: top.max(rows - 1) }
}

/// A grid cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Cell {
    pub x: i64,
    pub y: i64,
}

/// `compareCellOrder`: reading order over grid cells, the row deciding and the column breaking ties; the sign of the
/// difference.
pub fn compare_cell_order(a: Cell, b: Cell) -> i32 {
    if a.y == b.y { (a.x - b.x).signum() as i32 } else { (a.y - b.y).signum() as i32 }
}
