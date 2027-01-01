//! The transcript components (`Message.jsx`, `TranscriptItem.jsx`, `TurnDone.jsx`, `QueuedCommands.jsx`, `Markdown.jsx`,
//! `MarkdownTable.jsx`, `AnsiText.jsx`, `user-message-skills.mjs`, `transcript-tool-failures.mjs`).
//!
//! Every component renders to lines (text carrying SGR and OSC 8 escapes, no line break) and the number of lines is its
//! exact height: the transcript window sizes its rows from it instead of an estimate. A component lays itself out
//! first (it knows its rows before it paints), paints onto a grid of the terminal's width with the painter the other widgets
//! use, and the grid is written back as lines. The live theme is read while a component lays out, so a theme switch needs
//! no epoch.
//!
//! * [`render_item`]: one store item by its kind (`user`, `assistant`, `tool` hook denials and failed batches, `notice`,
//!   `turndone`, `statusdone`), with the right hint the transcript overprints; a tool card is laid out by
//!   [`crate::tool_cards`], which gets the item with `expanded` already resolved (the transcript-wide switch or the
//!   item's own).
//! * [`render_assistant_message`], [`render_user_message`], [`render_notice`], [`render_turn_done`], [`render_status_done`],
//!   [`render_tool_hook_denial`], [`render_queued_commands`]: the components on their own.
//! * [`render_markdown`], [`render_streaming_markdown`], [`render_markdown_table`], [`render_ansi_text`]: the markdown
//!   renderer, whose stable blocks come from the streaming split and whose tail is lexed again as it grows.
//! * [`skills`] and [`tool_failures`]: the pure rules the rows use.

use mixdog_term::frame::{Grid, Style};
use mixdog_term::paint::Painter;
use serde_json::Value;

use crate::Line;

mod ansi_text;
mod item;
mod layout;
mod lines;
mod markdown;
mod message;
mod queued;
pub use queued::queued_text;
pub mod skills;
pub mod tool_failures;
mod turn_done;

use item::{Drawn, HookDenialCard, carries_hint, draw_item};
use layout::Block;
use turn_done::RightHint;

/// What an item needs to render: the columns it is laid out in and what the transcript knows around it.
#[derive(Clone, Debug)]
pub struct ItemCtx {
    pub columns: usize,
    /// The kind of the row above it (a user message after a user message stacks flush).
    pub prev_kind: Option<String>,
    /// The transcript-wide switch that expands every tool card.
    pub tool_output_expanded: bool,
    /// The hint overprinted on the item's last row (a completion row draws it in its own line), and its tone.
    pub right_message: String,
    pub right_tone: String,
    /// The width of the hint cell (`Number(width) || 24`).
    pub right_message_width: f64,
    /// The rows a plain streaming assistant text is cut to (0: not cut).
    pub streaming_window_rows: usize,
    /// The current time in epoch milliseconds: a tool card derives its blink and elapsed time from it.
    pub now_ms: f64,
}

impl ItemCtx {
    /// A context with no neighbour, no hint and no expansion.
    pub fn new(columns: usize) -> Self {
        Self {
            columns,
            prev_kind: None,
            tool_output_expanded: false,
            right_message: String::new(),
            right_tone: "info".to_owned(),
            right_message_width: 24.0,
            streaming_window_rows: 0,
            now_ms: 0.0,
        }
    }
}

/// The lines of a tool card, as a component: the transcript overprints a hint on them like on any row.
struct CardLines(Vec<Line>);

impl Block for CardLines {
    fn rows(&self) -> u16 {
        u16::try_from(self.0.len()).unwrap_or(u16::MAX)
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        for (offset, line) in self.0.iter().enumerate() {
            painter.line(x, y + offset as i32, &line.0, Style::default());
        }
    }
}

/// A component painted onto a grid `columns` wide, with the hint overprinted on its last row, as lines.
fn render_block(block: &dyn Block, columns: usize, hint: Option<&RightHint>) -> Vec<Line> {
    render_block_flagged(block, columns, hint).0
}

/// [`render_block`] with the rows that continue the row above because a text wrapped there.
fn render_block_flagged(block: &dyn Block, columns: usize, hint: Option<&RightHint>) -> (Vec<Line>, Vec<bool>) {
    let rows = block.rows();
    let width = u16::try_from(columns).unwrap_or(u16::MAX);
    let mut grid = Grid::new(width, rows);
    let mut painter = Painter::new(&mut grid);
    block.paint(&mut painter, 0, 0);
    if let Some(hint) = hint {
        if rows > 0 {
            hint.paint(&mut painter, 0, i32::from(rows) - 1, columns);
        }
    }
    (lines::grid_lines(&grid), lines::grid_soft_wrap(&grid))
}

/// One transcript item (a store item object) as lines; the number of lines is its exact height.
pub fn render_item(item: &Value, ctx: &ItemCtx) -> Vec<Line> {
    render_item_flagged(item, ctx).0
}

/// [`render_item`] and, per line, whether it continues the line above because the text wrapped there (Ink marks these rows
/// in `output.js`, and a selection copies them without a line break). The lines of a card are drawn already.
pub fn render_item_flagged(item: &Value, ctx: &ItemCtx) -> (Vec<Line>, Vec<bool>) {
    let hint = if carries_hint(item) { None } else { RightHint::new(&ctx.right_message, &ctx.right_tone, ctx.right_message_width) };
    match draw_item(item, ctx) {
        Drawn::Nothing => (Vec::new(), Vec::new()),
        Drawn::Lines(lines) if hint.is_none() => {
            let flags = vec![false; lines.len()];
            (lines, flags)
        }
        Drawn::Lines(lines) => render_block_flagged(&CardLines(lines), ctx.columns, hint.as_ref()),
        Drawn::Block(block) => render_block_flagged(block.as_ref(), ctx.columns, hint.as_ref()),
    }
}

/// `UserMessage`: `attached` when the row above is a user message too.
pub fn render_user_message(text: Option<&str>, attached: bool, columns: usize, applied_skills: Option<&Value>) -> Vec<Line> {
    render_block(&message::UserMessage::new(text, attached, columns, applied_skills), columns, None)
}

/// `NoticeMessage` of a `tone` (`error`, `warn`, `info`, `plain`).
pub fn render_notice(text: &str, tone: Option<&str>, columns: usize) -> Vec<Line> {
    render_block(&message::Notice::new(text, tone, columns), columns, None)
}

/// The right hint of a completion line: its message, its tone and the width of its cell.
pub type Hint<'a> = (&'a str, &'a str, f64);

/// `ToolHookDenialCard`: a tool call a hook or a person denied.
pub fn render_tool_hook_denial(item: &Value, columns: usize) -> Vec<Line> {
    render_block(&HookDenialCard::new(item, columns), if columns == 0 { 80 } else { columns }, None)
}

/// `QueuedCommands`: the lines typed while a turn is busy (`{ id, text, displayText }` entries); `compact` cuts each to
/// one row.
pub fn render_queued_commands(queued: &[Value], columns: usize, compact: bool) -> Vec<Line> {
    render_block(&queued::QueuedCommands::new(queued, columns, compact), columns, None)
}

/// `Markdown`: `text` as blocks laid out at `columns` (a table, the length of a rule; without it a rule spans 80
/// columns), in a box `width` wide.
pub fn render_markdown(text: &str, trim_partial_fences: bool, columns: Option<usize>, width: usize) -> Vec<Line> {
    render_block(&markdown::markdown(text, trim_partial_fences, columns, width), width, None)
}

/// `StreamingMarkdown`: a settled text, or a growing one split into its settled blocks and its live tail by `stream_key`.
pub fn render_streaming_markdown(text: &str, columns: Option<usize>, stream_key: Option<&str>, streaming: bool, width: usize) -> Vec<Line> {
    render_block(&markdown::streaming_markdown(text, columns, stream_key, streaming, width), width, None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(lines: &[Line]) -> Vec<String> {
        lines.iter().map(|line| mixdog_termtext::strip_ansi(&line.0).into_owned()).collect()
    }

    #[test]
    fn a_tool_denial_is_a_card_and_stays_visible() {
        let running = json!({ "kind": "tool", "name": "read", "args": { "file_path": "a.txt" } });
        let title = "Reading 1 file (a.txt)";
        assert!(text(&render_item(&running, &ItemCtx::new(60)))[1].ends_with(title));
        let item =
            json!({ "kind": "tool", "name": "read", "args": { "file_path": "a.txt" }, "isError": true, "result": "Error: tool \"read\" denied by hook: nope" });
        let lines = text(&render_item(&item, &ItemCtx::new(60)));
        assert_eq!(lines.len(), 3);
        assert!(lines[1].ends_with(&format!("{title} \u{b7} Denied")) && lines[2].ends_with("denied by hook: nope"));
        assert_eq!(text(&render_tool_hook_denial(&item, 60)), lines);
    }

    #[test]
    fn a_streaming_text_keeps_every_visible_word_as_it_grows() {
        let key = Some("transcript-grow");
        let prefix = "**stable**\n\n```txt\nlive";
        let first = text(&render_streaming_markdown(prefix, Some(37), key, true, 40)).join("\n");
        assert_eq!(first.matches("stable").count(), 1);
        let grown = text(&render_streaming_markdown(&format!("{prefix}\nmore"), Some(37), key, true, 40)).join("\n");
        assert_eq!(grown.matches("stable").count(), 1);
        assert!(grown.contains("live") && grown.contains("more"));
        assert!(text(&render_streaming_markdown("**tail**", Some(37), key, true, 40)).join("\n").contains("tail"));
    }
}
