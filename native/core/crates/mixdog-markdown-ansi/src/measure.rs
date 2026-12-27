//! Row-height measurement of rendered markdown (`measure-rendered-rows.mjs`): how many terminal rows a text occupies
//! once rendered, lockstep with what the renderer paints (a table by the table layout of [`crate::table`], every other
//! block word-wrapped greedily, one blank row between blocks).
//!
//! The streaming measurement keeps the latest measurement of each live stream by its key, at most 32 streams
//! ([`STREAMING_ROWS_LRU_MAX`]), so abandoned streams cannot make the cache retain an unbounded response history.

use mixdog_js::is_js_space;
use mixdog_termtext::{display_width, strip_ansi};

use crate::render::{RenderOptions, render_token_ansi_segments};
use crate::table::{assistant_body_width, measure_markdown_table_rows};

/// `wrappedLineRows(line, width)`: how many terminal rows ONE logical line (no `\n`) occupies once word-wrapped. It
/// mirrors the greedy word wrap, so a row estimate is never lower than what is painted; the transcript row estimate
/// shares it.
pub fn wrapped_line_rows(line: &str, width: usize) -> usize {
    let full = display_width(line);
    if full <= width {
        return 1;
    }
    // Only a line wider than the width gets here, so the width is not 0 unless the caller passed none.
    let width = width.max(1);
    let mut rows = 1;
    let mut col = 0;
    for run in runs(line) {
        let run_width = display_width(run);
        if run_width == 0 {
            continue;
        }
        if run_width > width {
            if col > 0 {
                rows += 1;
            }
            rows += run_width.div_ceil(width) - 1;
            col = if run_width % width == 0 { width } else { run_width % width };
            continue;
        }
        if col + run_width > width {
            rows += 1;
            col = run_width;
        } else {
            col += run_width;
        }
    }
    rows.max(1)
}

/// The pieces `text.split(/(\s+)/)` gives, the empty ones left out: alternating runs of whitespace and of the rest.
fn runs(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        let first = rest.chars().next()?;
        let space = is_js_space(first);
        let end = rest.find(|ch: char| is_js_space(ch) != space).unwrap_or(rest.len());
        let (run, tail) = rest.split_at(end);
        rest = tail;
        Some(run)
    })
}

/// The rows of every line of `text` (split at `\n`) at `width`, added.
fn rows_of_lines(text: &str, width: usize) -> usize {
    text.split('\n').map(|line| wrapped_line_rows(line, width)).sum()
}

/// `measureMarkdownRenderedRows(text, columns, { trimPartialFences })`: the rows the markdown `text` occupies at
/// `columns` terminal columns (the body is three columns narrower).
pub fn measure_markdown_rendered_rows(text: &str, columns: usize, trim_partial_fences: bool) -> usize {
    if text.is_empty() {
        return 1;
    }
    let body_width = assistant_body_width(columns);
    let segments = render_token_ansi_segments(text, RenderOptions { width: body_width, trim_partial_fences });
    if segments.is_empty() {
        return 1;
    }
    let mut rows = 0;
    for segment in segments.iter() {
        match segment.ansi() {
            None => rows += measure_markdown_table_rows(segment.token(), body_width).max(1),
            Some(ansi) => rows += rows_of_lines(&strip_ansi(ansi), body_width),
        }
    }
    // One blank row between two blocks.
    rows += segments.len() - 1;
    rows.max(1)
}

/// The split of a streaming text the measurement reads (`resolveStreamingMarkdownParts`' result of
/// `streaming-markdown.mjs`): the settled part, in the chunks it was settled in, and the live tail.
pub trait StreamingSplit {
    /// The text renders flat, with no markdown syntax.
    fn plain(&self) -> bool;
    /// The live tail as it is rendered (a plain text is all of it).
    fn unstable_for_render(&self) -> &str;
    /// The settled part, whole.
    fn stable_prefix(&self) -> &str;
    /// The settled part in the chunks it grew by; empty when it has none.
    fn stable_chunks(&self) -> &[String];
    /// The live tail as written.
    fn unstable_suffix(&self) -> &str;
}

/// `streamingStableChunks(parts)`: the settled chunks of a split; render and row measurement share this split.
pub fn streaming_stable_chunks(parts: &dyn StreamingSplit) -> Vec<String> {
    if !parts.stable_chunks().is_empty() {
        return parts.stable_chunks().to_vec();
    }
    if parts.stable_prefix().is_empty() { Vec::new() } else { vec![parts.stable_prefix().to_owned()] }
}
