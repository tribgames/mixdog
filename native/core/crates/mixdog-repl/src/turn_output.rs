//! What the REPL prints once a turn has settled (the markdown re-render of the streamed block and the per-turn statusline), and
//! the fold of the session's state into the pieces a turn prints while it runs: [`TurnFollow`] turns each state into text to
//! append, a tail to take back, a tool card, and the end of the turn with its final text.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io;

use mixdog_js::utf16_len;
use mixdog_markdown_ansi::stream::build_stream_final_patch;
use mixdog_tui::footer::RenderArgs;
use mixdog_tui::footer::StatuslineRenderer;
use serde_json::Value;
use serde_json::json;

use crate::stream_sink::Out;
use crate::stream_sink::StreamSink;
use crate::stream_sink::erase_streamed_block;

/// The statusline the REPL prints under a turn.
pub trait Footer: Send + Sync {
    /// `renderStatusline(args)`.
    fn line(&self, args: &RenderArgs) -> String;
}

impl Footer for StatuslineRenderer {
    fn line(&self, args: &RenderArgs) -> String {
        self.render(args)
    }
}

/// The raw streamed block is cleared and printed again as markdown, but only on a terminal (a cursor escape must never reach a
/// pipe or an `NO_COLOR` log) and only for a turn that printed no tool card. A turn that streamed nothing is rendered once;
/// every other turn keeps its raw stream and only ends the line.
pub fn finalize_turn_output(out: &mut dyn Out, sink: &StreamSink, final_text: &str, color: bool, render_markdown: &dyn Fn(&str) -> String) -> io::Result<()> {
    if final_text.is_empty() {
        return Ok(());
    }
    if sink.printed_any() && color && !sink.printed_tool_card() {
        let rendered = render_markdown(final_text);
        let columns = out.columns().filter(|columns| *columns > 0).unwrap_or(80);
        match build_stream_final_patch(sink.current_text(), &rendered, columns) {
            Some(patch) => out.write_str(&patch.output)?,
            None => {
                erase_streamed_block(out, sink.current_text())?;
                out.write_str(&rendered)?;
            }
        }
        out.write_str("\n")
    } else if !sink.printed_any() {
        // Nothing streamed live: render once.
        out.write_str(&format!("{}\n", render_markdown(final_text)))
    } else {
        // Tool cards are printed after the streamed text: erasing only the text from the cursor would clear and move through
        // the card rows and make the terminal scroll jump, so a mixed turn keeps its live transcript. Without a terminal
        // (or with NO_COLOR) the raw stream stays as well and only the line is ended.
        out.write_str("\n")
    }
}

/// `statuslineFor(renderStatusline, { runtime, cwd, stats })`: the arguments of the footer render from the session's state.
pub fn statusline_args(state: &Value, cwd: &str, columns: Option<usize>) -> RenderArgs {
    let text = |key: &str| state[key].as_str().unwrap_or_default().to_owned();
    let number = |key: &str| state[key].as_f64().unwrap_or(0.0);
    RenderArgs {
        provider: text("provider"),
        model: text("model"),
        cwd: cwd.to_owned(),
        stats: state.get("stats").filter(|stats| stats.is_object()).cloned(),
        context_window: number("contextWindow"),
        raw_context_window: number("rawContextWindow"),
        terminal_columns: columns.map(|columns| columns as f64),
        ..RenderArgs::default()
    }
}

/// The footer line of the session in `state`.
pub fn statusline_for(footer: &dyn Footer, state: &Value, cwd: &str, columns: Option<usize>) -> String {
    footer.line(&statusline_args(state, cwd, columns))
}

/// One piece of a running turn.
#[derive(Debug, Clone, PartialEq)]
pub enum TurnStep {
    /// Streamed text to append (`onTextDelta`).
    Delta(String),
    /// Take the last `chars` UTF-16 units of the streamed text back (`onTextReset`).
    Reset { chars: usize },
    /// A tool call, as `{ name, arguments }` (`onToolCall`).
    Card(Value),
    /// A tool approval the session waits for, by its tool name.
    Approval(String),
    /// The turn ended.
    Done(TurnEnd),
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq)]
pub struct TurnEnd {
    /// The final assistant message (`result.content`), when the turn has one.
    pub final_text: Option<String>,
    /// The failure the turn ended with, as the line `[error] ...` shows it; none for a turn that did not fail.
    pub error: Option<String>,
}

/// The rows of the transcript a turn adds and the line being streamed, followed state by state.
#[derive(Debug, Default)]
pub struct TurnFollow {
    before: HashSet<String>,
    streamed: HashMap<String, String>,
    cards: HashSet<String>,
    asked: HashSet<String>,
}

fn id_of(row: &Value) -> String {
    match &row["id"] {
        Value::String(id) => id.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    }
}

/// The line streamed now: the lines the fold completed and the unfinished one beyond them.
fn live_text(state: &Value) -> Option<(String, String)> {
    let tail = &state["streamingTail"];
    let partial = &state["streamingPartial"];
    let id = [&partial["id"], &tail["id"]].into_iter().find_map(|id| id.as_str().map(str::to_owned))?;
    let text = format!("{}{}", tail["text"].as_str().unwrap_or_default(), partial["text"].as_str().unwrap_or_default());
    Some((id, text))
}

fn common_prefix_len(a: &str, b: &str) -> usize {
    a.chars().zip(b.chars()).take_while(|(x, y)| x == y).map(|(x, _)| x.len_utf8()).sum()
}

impl TurnFollow {
    /// A follow of the turn that starts after `state`: its rows are not the turn's.
    pub fn after(state: &Value) -> Self {
        let before = state["items"].as_array().map(|rows| rows.iter().map(id_of).collect()).unwrap_or_default();
        Self { before, ..Self::default() }
    }

    fn text(&mut self, id: &str, text: &str, steps: &mut Vec<TurnStep>) {
        let shown = self.streamed.entry(id.to_owned()).or_default();
        if shown == text {
            return;
        }
        if let Some(delta) = text.strip_prefix(shown.as_str()) {
            steps.push(TurnStep::Delta(delta.to_owned()));
        } else {
            // The text moved under what was shown: take back what differs, then show the rest.
            let common = common_prefix_len(shown, text);
            steps.push(TurnStep::Reset { chars: utf16_len(&shown[common..]) });
            if common < text.len() {
                steps.push(TurnStep::Delta(text[common..].to_owned()));
            }
        }
        *shown = text.to_owned();
    }

    /// What `state` adds to the turn since the last call.
    pub fn follow(&mut self, state: &Value) -> Vec<TurnStep> {
        let mut steps = Vec::new();
        let mut ended = None;
        let mut last_assistant: Option<(String, String)> = None;
        let rows = state["items"].as_array().map(Vec::as_slice).unwrap_or_default();
        for row in rows {
            let id = id_of(row);
            if self.before.contains(&id) {
                continue;
            }
            match row["kind"].as_str() {
                Some("assistant") => {
                    let text = row["text"].as_str().unwrap_or_default().to_owned();
                    self.text(&id, &text, &mut steps);
                    last_assistant = Some((id, text));
                }
                Some("tool") => {
                    if self.cards.insert(id) {
                        steps.push(TurnStep::Card(json!({ "name": row["name"], "arguments": row["args"] })));
                    }
                }
                Some("turndone") => ended = Some(row),
                _ => {}
            }
        }
        if let Some((id, text)) = live_text(state).filter(|(id, _)| !last_assistant.as_ref().is_some_and(|(last, _)| last == id) && !self.before.contains(id)) {
            self.text(&id, &text, &mut steps);
        }
        if let Some(approval) = state["toolApproval"].as_object() {
            let key = approval.get("id").map_or_else(String::new, |id| id.as_str().map_or_else(|| id.to_string(), str::to_owned));
            if self.asked.insert(key) {
                let tool = ["tool", "name", "kind"].into_iter().find_map(|field| approval.get(field).and_then(Value::as_str)).unwrap_or("a tool");
                steps.push(TurnStep::Approval(tool.to_owned()));
            }
        }
        if let Some(end) = ended {
            steps.push(TurnStep::Done(self.turn_end(end, rows)));
        }
        steps
    }

    fn turn_end(&self, end: &Value, rows: &[Value]) -> TurnEnd {
        let wanted = end["finalAssistantId"].as_str();
        let final_text = rows
            .iter()
            .filter(|row| row["kind"] == "assistant" && !self.before.contains(&id_of(row)))
            .rev()
            .find(|row| wanted.is_none_or(|wanted| id_of(row) == wanted))
            .or_else(|| rows.iter().rfind(|row| row["kind"] == "assistant" && !self.before.contains(&id_of(row))))
            .and_then(|row| row["text"].as_str())
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        let failed = matches!(end["status"].as_str(), Some("failed"));
        let error = failed.then(|| {
            ["errorDetails", "detail"].into_iter().find_map(|field| end[field].as_str().filter(|text| !text.is_empty())).unwrap_or("the turn failed").to_owned()
        });
        TurnEnd { final_text, error }
    }
}
