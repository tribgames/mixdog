//! Recent work beside a summary: quoted, every cut naming the archive line that holds the whole.

use mixdog_core_api::domain::provider::{Content, ContentPart, Role};
use mixdog_js::utf16_len;

use super::without_replay;
use crate::compact::conversation::{asks_user, head_tail_bounded, quoted_arguments};
use crate::compact::sizes::{QUOTE_HEAD_CHARS, QUOTE_MAX_CHARS, QUOTE_TAIL_CHARS};
use crate::compact::text_utils::content_text;
use crate::message::AgentMessage;

const OMITTED: &str = " chars omitted]";
const WHOLE_AT: &str = "; whole: line ";

pub(super) struct Quoter {
    /// The archive's name: the start of its hash, which is its file's name.
    archive: String,
}

impl Quoter {
    pub(super) fn new(archive_sha256: &str) -> Self {
        Self { archive: archive_sha256.chars().take(8).collect() }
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

    /// A tool step (`rows`, which stand at `places`): its calls and results, each cut to a quote. What the user answered is
    /// whole.
    pub(super) fn step(&self, rows: &[(usize, AgentMessage)], newest: bool) -> Vec<AgentMessage> {
        let answers: Vec<&str> = rows.iter().flat_map(|(_, m)| m.tool_calls()).filter(|call| asks_user(call)).map(|call| call.id.as_str()).collect();
        rows.iter()
            .map(|(index, m)| match m.role() {
                Role::Tool if m.compact_stub.is_some() || m.tool_call_id().is_some_and(|id| answers.contains(&id)) => m.clone(),
                Role::Tool => self.result(m, *index, newest),
                _ => self.request(m, *index, newest),
            })
            .collect()
    }

    /// The message that made a step's calls: its text whole, long arguments cut.
    fn request(&self, m: &AgentMessage, index: usize, newest: bool) -> AgentMessage {
        if newest && m.tool_calls().iter().all(|call| asks_user(call) || quoted_arguments(&call.arguments).is_none()) {
            return m.clone();
        }
        let mut out = without_replay(m);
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

    /// A result cut to a quote; a picture in it goes with the step the work stands in only.
    fn result(&self, m: &AgentMessage, index: usize, newest: bool) -> AgentMessage {
        let mut out = self.message(m, index, QUOTE_MAX_CHARS, QUOTE_HEAD_CHARS, QUOTE_TAIL_CHARS).unwrap_or_else(|| m.clone());
        if !newest && matches!(&m.message.content, Content::Parts(parts) if parts.iter().any(|part| !matches!(part, ContentPart::Text(..)))) {
            out.message.content = Content::Text(content_text(&out.message.content).into());
        }
        out
    }
}
