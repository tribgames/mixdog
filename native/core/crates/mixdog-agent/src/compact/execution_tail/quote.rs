//! Older work beside a summary: quoted, every cut naming the archive line that holds the whole.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::{Content, ContentPart, Role, ToolCall};
use mixdog_js::utf16_len;

use super::without_replay;
use crate::compact::conversation::{Quoted, asks_user, head_tail_bounded, quoted_arguments, quoted_result};
use crate::compact::sizes::{QUOTE_HEAD_CHARS, QUOTE_MAX_CHARS, QUOTE_TAIL_CHARS};
use crate::message::{AgentMessage, CompactStub};

/// Content no longer than what would stand for it stays.
const FILE_CONTENT_LEAST_CHARS: usize = 240;
const OMITTED: &str = " chars omitted]";
const WHOLE_AT: &str = "; whole: line ";

fn run_key(call: &ToolCall) -> String {
    let (name, arguments) = crate::limits::unwrap_tool_call(&call.name, &call.arguments);
    format!("{name} {}", mixdog_js::json_stringify(arguments))
}

pub(super) struct Quoter {
    /// The archive's name: the start of its hash, which is its file's name.
    archive: String,
    /// The message that ran each call last.
    last_run: HashMap<String, usize>,
}

impl Quoter {
    pub(super) fn new(messages: &[AgentMessage], archive_sha256: &str) -> Self {
        let archive = archive_sha256.chars().take(8).collect();
        let last_run = messages.iter().enumerate().flat_map(|(at, m)| m.tool_calls().iter().map(move |call| (run_key(call), at))).collect();
        Self { archive, last_run }
    }

    fn place(&self, index: usize) -> String {
        format!("line {} of archive {}", index + 1, self.archive)
    }

    /// `cut` with the place of the whole in its own omission mark; a cut before it names an older archive keeps that name.
    fn placed(&self, cut: String, index: usize) -> String {
        if cut.contains(WHOLE_AT) {
            return cut;
        }
        let mark = format!(" chars omitted; whole: {}]", self.place(index));
        if cut.contains(OMITTED) { cut.replacen(OMITTED, &mark, 1) } else { format!("{cut}\n[cut; whole: {}]", self.place(index)) }
    }

    fn cut_text(&self, text: &str, index: usize, max: usize, head: usize, tail: usize) -> Option<String> {
        (utf16_len(text) > max).then(|| self.placed(head_tail_bounded(text, max, head, tail), index))
    }

    /// `message` with every text over `max` cut to its start and end; `None` where none is.
    pub(super) fn message(&self, message: &AgentMessage, index: usize, max: usize, head: usize, tail: usize) -> Option<AgentMessage> {
        let mut changed = false;
        let mut cut = |text: &str| {
            let cut = self.cut_text(text, index, max, head, tail);
            changed |= cut.is_some();
            cut.unwrap_or_else(|| text.to_owned())
        };
        let content = match &message.message.content {
            Content::Text(text) => Content::Text(cut(text).into()),
            Content::Parts(parts) => Content::Parts(
                parts
                    .iter()
                    .map(|part| match part {
                        ContentPart::Text(text, tier) => ContentPart::Text(cut(text), tier.clone()),
                        other => other.clone(),
                    })
                    .collect(),
            ),
        };
        changed.then(|| {
            let mut out = message.clone();
            out.message.content = content;
            out
        })
    }

    /// A notice, an agent's report in one, or a reply, as a quote.
    pub(super) fn notice(&self, message: &AgentMessage, index: usize) -> AgentMessage {
        self.message(message, index, QUOTE_MAX_CHARS, QUOTE_HEAD_CHARS, QUOTE_TAIL_CHARS).unwrap_or_else(|| message.clone())
    }

    /// A tool step (`rows`, which start at message `start`): its calls and results, each cut to a quote.
    pub(super) fn step(&self, rows: &[AgentMessage], start: usize) -> Vec<AgentMessage> {
        let calls: Vec<&ToolCall> = rows.iter().flat_map(|m| m.tool_calls()).collect();
        rows.iter()
            .enumerate()
            .map(|(offset, m)| {
                let index = start + offset;
                if m.role() != Role::Tool {
                    return self.request(m, index);
                }
                match calls.iter().find(|call| Some(call.id.as_str()) == m.tool_call_id()) {
                    Some(call) if m.compact_stub.is_none() => self.result(call, m, index, start),
                    _ => m.clone(),
                }
            })
            .collect()
    }

    fn request(&self, m: &AgentMessage, index: usize) -> AgentMessage {
        let m = &without_replay(m);
        let mut out = self.message(m, index, QUOTE_MAX_CHARS, QUOTE_HEAD_CHARS, QUOTE_TAIL_CHARS).unwrap_or_else(|| m.clone());
        for call in &mut out.message.tool_calls {
            if asks_user(call) || call.arguments.get("archived").is_some() {
                continue;
            }
            let Some(mut shorter) = quoted_arguments(&call.arguments) else { continue };
            if let Some(fields) = shorter.as_object_mut() {
                fields.insert("archived".to_owned(), format!("whole: {}", self.place(index)).into());
            }
            call.arguments = shorter;
        }
        // The provider's own record of the step would bring back what is cut.
        out.message.clear_recorded_form();
        out
    }

    fn result(&self, call: &ToolCall, m: &AgentMessage, index: usize, step: usize) -> AgentMessage {
        let text = m.text();
        let left_out = |why: &str| {
            let mut out = m.clone();
            out.message.content = Content::Text(format!("[{why} It is {}.]", self.place(index)).into());
            out.compact_stub = Some(CompactStub::ArchivedToolResult);
            out
        };
        let long = utf16_len(&text) > FILE_CONTENT_LEAST_CHARS;
        if long && !asks_user(call) && self.last_run.get(&run_key(call)).is_some_and(|last| *last > step) {
            return left_out("Run again later; this earlier answer is left out.");
        }
        match quoted_result(call, m) {
            Quoted::FileContent if long => left_out("File content left out; read what you need of it that <restored-files> lacks, as it is now."),
            Quoted::Cut(cut) if !text.contains(WHOLE_AT) => {
                let mut out = m.clone();
                let cut = self.placed(cut, index);
                out.message.content = match &m.message.content {
                    Content::Text(_) => Content::Text(cut.into()),
                    Content::Parts(_) => Content::Parts(vec![ContentPart::Text(cut, None)]),
                };
                out
            }
            _ => m.clone(),
        }
    }
}
