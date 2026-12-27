//! `components/Message.jsx`: the rows of the transcript that carry words.
//!
//! * An assistant message is `●` in a two-wide gutter and, beside it, the markdown in a column of an explicit width (three
//!   columns less than the terminal's: the gutter and a safety cell at the right edge, where an auto-wrap would drift
//!   the next redraw).
//! * A user message is a band of the user-message background one cell short of the right edge, the text indented under the
//!   gutter; consecutive prompts stack flush, any other user message has a row above it.
//! * A notice is dim text, with a `·` before it unless it is plain or an error.

use mixdog_markdown_ansi::stream::{reset_streaming_markdown_stable_prefix, window_plain_streaming_text};
use mixdog_markdown_ansi::table::assistant_body_width;
use mixdog_term::frame::Style;
use mixdog_term::paint::{Painter, TextWrap};
use mixdog_termtext::display_width;
use mixdog_tui_style::theme::TURN_MARKER;
use mixdog_tui_style::{Key, theme_color};
use serde_json::Value;

use super::layout::{Block, Stack, TextBox, rect};
use super::markdown::streaming_markdown;
use super::skills::{applied_skills_line, user_text_segments};
use crate::{Run, grid_color, runs_to_ansi, themed};

/// The gutter of a transcript row: two cells.
const GUTTER: usize = 2;

/// `AssistantMessage`.
pub(crate) struct AssistantMessage {
    body_x: usize,
    body: Stack,
}

impl AssistantMessage {
    /// `text` streaming or settled, in a terminal of `columns` columns; `assistant_id` keys the streaming caches, and
    /// `streaming_window_rows` is the number of rows a plain streaming text is cut to (0: no cut).
    pub(crate) fn new(text: &str, streaming: bool, columns: usize, assistant_id: Option<&str>, streaming_window_rows: usize) -> Self {
        let id = assistant_id.filter(|id| !id.is_empty());
        let body_width = assistant_body_width(columns);
        let windowed;
        let render_text = if streaming && streaming_window_rows > 0 {
            windowed = window_plain_streaming_text(text, body_width, streaming_window_rows, id);
            windowed.as_str()
        } else {
            text
        };
        let body = streaming_markdown(render_text, Some(body_width), id, streaming, body_width);
        if !streaming && let Some(id) = id {
            reset_streaming_markdown_stable_prefix(id);
        }
        Self { body_x: GUTTER.max(display_width(TURN_MARKER)), body }
    }
}

impl Block for AssistantMessage {
    fn rows(&self) -> u16 {
        1 + self.body.rows().max(1)
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        painter.line(x, y + 1, TURN_MARKER, themed(Key::Text));
        self.body.paint(painter, x + self.body_x as i32, y + 1);
    }
}

/// `UserMessage`.
pub(crate) struct UserMessage {
    margin_top: u16,
    band: usize,
    band_style: Style,
    text: TextBox,
    skills: TextBox,
}

impl UserMessage {
    /// `text` of a row whose previous row is a user message too when `attached`, in a terminal of `columns` columns. A row
    /// without text has no text line.
    pub(crate) fn new(text: Option<&str>, attached: bool, columns: usize, applied_skills: Option<&Value>) -> Self {
        // One cell short of the right edge, and the content narrower by the gutter at the left and a cell at the right.
        let band = columns.saturating_sub(1).max(1);
        let content = band.saturating_sub(GUTTER + 1);
        let band_style = Style { bg: grid_color(theme_color(Key::UserMessageBackground)), ..Style::default() };
        let ivory = Style { fg: grid_color(theme_color(Key::MixdogIvory)), ..Style::default() };
        let segments = user_text_segments(text.unwrap_or(""), applied_skills);
        let body = match text {
            None => String::new(),
            Some(text) if segments.len() == 1 && !segments[0].mention => runs_to_ansi(&[(text.to_owned(), ivory)]),
            Some(_) => {
                let mark = Style { fg: grid_color(theme_color(Key::PanelTitle)), bold: true, ..Style::default() };
                let runs: Vec<Run> = segments.into_iter().map(|segment| (segment.text, if segment.mention { mark } else { ivory })).collect();
                runs_to_ansi(&runs)
            }
        };
        let skills = applied_skills_line(applied_skills);
        Self {
            margin_top: u16::from(!attached),
            band,
            band_style,
            text: TextBox::new(body, band_style, TextWrap::Wrap, content),
            skills: TextBox::new(skills, Style { fg: grid_color(theme_color(Key::Subtle)), ..band_style }, TextWrap::Wrap, content),
        }
    }
}

impl Block for UserMessage {
    fn rows(&self) -> u16 {
        self.margin_top + self.text.rows() + self.skills.rows()
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        let top = y + i32::from(self.margin_top);
        let height = self.text.rows() + self.skills.rows();
        painter.fill(rect(x, top, self.band, height), self.band_style);
        self.text.paint(painter, x + GUTTER as i32, top);
        self.skills.paint(painter, x + GUTTER as i32, top + i32::from(self.text.rows()));
    }
}

/// `NoticeMessage`.
pub(crate) struct Notice {
    prefix: Option<(Style, usize)>,
    body: TextBox,
}

impl Notice {
    /// `text` of a `tone` (`error`, `warn`, `info`, `plain`, or anything else) in a terminal of `columns` columns.
    pub(crate) fn new(text: &str, tone: Option<&str>, columns: usize) -> Self {
        let accent = match tone {
            Some("error") => Key::Error,
            Some("warn") => Key::Warning,
            _ => Key::Inactive,
        };
        let body_key = if matches!(tone, Some("info" | "plain")) { Key::Inactive } else { Key::StatusText };
        let has_prefix = !matches!(tone, Some("plain" | "error"));
        let icon = if has_prefix { 2 } else { 0 };
        let row = columns.saturating_sub(1).max(1);
        let body_width = row.saturating_sub(GUTTER + icon).max(1);
        Self { prefix: has_prefix.then(|| (themed(accent), icon)), body: TextBox::new(text.to_owned(), themed(body_key), TextWrap::Wrap, body_width) }
    }
}

impl Block for Notice {
    fn rows(&self) -> u16 {
        1 + self.body.rows().max(u16::from(self.prefix.is_some()))
    }

    fn paint(&self, painter: &mut Painter, x: i32, y: i32) {
        let top = y + 1;
        let mut body_x = x + GUTTER as i32;
        if let Some((style, icon)) = self.prefix {
            painter.line(body_x, top, "\u{b7}", style);
            body_x += icon as i32;
        }
        self.body.paint(painter, body_x, top);
    }
}
