//! The user's own words, carried from one compaction to the next by code and never through a summary: what they allowed,
//! forbade, took back or asked for stands as they wrote it.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use mixdog_core_api::domain::provider::{Content, ContentPart, Role};
use mixdog_js::{JsRegex, js_trim, utf16_len};

use super::quote::Quoter;
use super::{GroupSpan, KeptGroup, KeptRows, TailContext, execution_tokens, without_replay};
use crate::compact::conversation::{asks_user, head_tail_bounded};
use crate::compact::messages::{is_protected_context_ack, latest_actual_user_instruction_index, request_start};
use crate::compact::sizes::{QUESTION_HEAD_CHARS, QUESTION_MAX_CHARS, QUESTION_TAIL_CHARS};
use crate::message::{AgentMessage, Source};
use crate::project::{is_actual_user_instruction, strip_runtime_user_context};

/// A message this short may say nothing without the question it answers (UTF-16 units).
const TERSE_ANSWER_CHARS: usize = 10;
/// No message is cut below this part of the room: from there on the oldest are left to the summary instead.
const LEAST_SHARE_OF_ROOM: u64 = 8;

/// Something the user said.
#[derive(Clone, Copy)]
enum Said {
    Message(usize),
    /// Their answer to a question tool, with the question.
    Answer(GroupSpan),
}

/// What keeping one of them adds to the kept rows.
struct Carried {
    said: Said,
    /// The rows in its place where it is not kept as it stands.
    rewritten: Option<Vec<AgentMessage>>,
    question: Option<(usize, AgentMessage)>,
    tokens: u64,
}

pub(super) struct Words<'a> {
    pub(super) ctx: &'a TailContext<'a>,
    pub(super) messages: &'a [AgentMessage],
    pub(super) groups: &'a [GroupSpan],
    pub(super) quoter: &'a Quoter,
    /// The messages from here on are kept anyway.
    pub(super) uncovered: usize,
    pub(super) room: u64,
}

impl Words<'_> {
    /// Keeps the request in progress whole, and the messages before it newest first in `room`: where they do not all fit,
    /// the longest are cut in the middle, then the questions go, and then the oldest are left to the summary. Whether any was cut or
    /// left out.
    pub(super) fn keep(&self, rows: &mut KeptRows, kept: &mut BTreeMap<usize, KeptGroup>) -> bool {
        let latest = latest_actual_user_instruction_index(self.messages);
        let started = latest.and_then(|at| request_start(self.messages, at));
        for index in latest.into_iter().chain(started) {
            rows.words.insert(index);
        }
        for index in (0..self.messages.len()).filter(|index| rows.words.contains(index) || *index >= self.uncovered) {
            if is_actual_user_instruction(&self.messages[index])
                && let Some((at, question)) = self.question_before(index, rows, kept)
            {
                rows.rewritten.insert(at, question);
            }
        }
        let mut said: Vec<Said> = (0..self.uncovered.min(self.messages.len()))
            .filter(|index| !rows.words.contains(index) && is_actual_user_instruction(&self.messages[*index]))
            .map(Said::Message)
            .collect();
        let answered = |group: &&GroupSpan| {
            group.start < self.uncovered && !kept.contains_key(&group.start) && group.slice(self.messages).iter().any(|m| m.tool_calls().iter().any(asks_user))
        };
        said.extend(self.groups.iter().filter(answered).map(|group| Said::Answer(*group)));
        said.sort_by_key(|said| match said {
            Said::Message(index) => *index,
            Said::Answer(group) => group.start,
        });
        let mut most = self.room;
        let mut questions = true;
        let (carried, all) = loop {
            let (carried, all) = self.fitting(&said, most, questions, rows, kept);
            if all || !questions {
                break (carried, all);
            }
            if most / 2 < self.room / LEAST_SHARE_OF_ROOM {
                questions = false;
            } else {
                most /= 2;
            }
        };
        let mut shortened = !all;
        for one in carried {
            match one.said {
                Said::Message(index) => {
                    rows.words.insert(index);
                    if let Some(message) = one.rewritten.and_then(|rows| rows.into_iter().next()) {
                        shortened = true;
                        rows.rewritten.insert(index, message);
                    }
                }
                Said::Answer(group) => {
                    kept.insert(group.start, KeptGroup::Rewritten { end: group.end, messages: one.rewritten.unwrap_or_default() });
                }
            }
            if let Some((at, question)) = one.question {
                rows.rewritten.insert(at, question);
            }
        }
        shortened
    }

    /// The newest of `said` that fit, none longer than `most`; whether that is all of them.
    fn fitting(&self, said: &[Said], most: u64, questions: bool, rows: &KeptRows, kept: &BTreeMap<usize, KeptGroup>) -> (Vec<Carried>, bool) {
        let mut room = self.room;
        let mut carried = Vec::new();
        for said in said.iter().rev() {
            let one = self.carried(*said, most, questions, rows, kept);
            if one.tokens > room {
                return (carried, false);
            }
            room -= one.tokens;
            carried.push(one);
        }
        (carried, true)
    }

    fn carried(&self, said: Said, most: u64, questions: bool, rows: &KeptRows, kept: &BTreeMap<usize, KeptGroup>) -> Carried {
        let cost = |rows: &[AgentMessage]| execution_tokens(self.ctx, rows);
        match said {
            Said::Message(index) => {
                let whole = std::slice::from_ref(&self.messages[index]);
                let tokens = cost(whole);
                let cut = if tokens > most { self.cut(index, most as f64 / tokens as f64) } else { None };
                let question = if questions { self.question_before(index, rows, kept) } else { None };
                let tokens = cut.as_ref().map_or(tokens, |cut| cost(std::slice::from_ref(cut)))
                    + question.as_ref().map_or(0, |(_, question)| cost(std::slice::from_ref(question)));
                Carried { said, rewritten: cut.map(|cut| vec![cut]), question, tokens }
            }
            Said::Answer(group) => {
                let asked = only_questions(group.slice(self.messages));
                Carried { said, tokens: cost(&asked), rewritten: Some(asked), question: None }
            }
        }
    }

    /// The message at `index` cut in the middle to about `share` of its length.
    fn cut(&self, index: usize, share: f64) -> Option<AgentMessage> {
        let message = &self.messages[index];
        let longest = match &message.message.content {
            Content::Text(text) => utf16_len(text),
            Content::Parts(parts) => parts.iter().map(|part| if let ContentPart::Text(text, _) = part { utf16_len(text) } else { 0 }).max().unwrap_or(0),
        };
        // The mark takes some of it.
        let max = ((longest as f64 * share) as usize).saturating_sub(80).max(80);
        self.quoter.message(message, index, max, max * 3 / 5, max * 2 / 5)
    }

    /// What the assistant said right before a terse message, unless it is kept anyway.
    fn question_before(&self, index: usize, rows: &KeptRows, kept: &BTreeMap<usize, KeptGroup>) -> Option<(usize, AgentMessage)> {
        let message = &self.messages[index];
        if own_words_len(message) > TERSE_ANSWER_CHARS {
            return None;
        }
        let at = self.messages[..index]
            .iter()
            .rposition(|m| is_actual_user_instruction(m) || (m.role() == Role::Assistant && !is_protected_context_ack(m) && !m.text().trim().is_empty()))
            .filter(|at| self.messages[*at].role() == Role::Assistant)?;
        let in_kept_step = kept.range(..=at).next_back().is_some_and(|(_, group)| at < group.end());
        if in_kept_step || at >= self.uncovered || rows.always.contains(&at) || rows.recent.contains(&at) {
            return None;
        }
        let mut question = without_replay(&self.messages[at]);
        let text = head_tail_bounded(&question.text(), QUESTION_MAX_CHARS, QUESTION_HEAD_CHARS, QUESTION_TAIL_CHARS);
        question.message.content = Content::Text(text.into());
        question.message.tool_calls.clear();
        question.message.clear_recorded_form();
        question.source = Some(Source::CompactExecutionText);
        question.stored = None;
        Some((at, question))
    }
}

/// The length of what the person wrote in `message` (UTF-16 units), without what the runtime put around it.
fn own_words_len(message: &AgentMessage) -> usize {
    static REMINDER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"<system-reminder>[\s\S]*?</system-reminder>", "gi"));
    let text = match strip_runtime_user_context(message).message.content {
        Content::Text(text) => text.to_string(),
        // A text part with a record is the runtime's word on an attached file.
        Content::Parts(parts) => parts.into_iter().filter_map(|part| if let ContentPart::Text(text, None) = part { Some(text) } else { None }).collect(),
    };
    utf16_len(js_trim(&REMINDER.replace_all_with(&text, |_| String::new())))
}

/// The step with nothing but its questions to the user and their answers.
fn only_questions(rows: &[AgentMessage]) -> Vec<AgentMessage> {
    let asked: Vec<&str> = rows.iter().flat_map(|m| m.tool_calls()).filter(|call| asks_user(call)).map(|call| call.id.as_str()).collect();
    rows.iter()
        .filter(|m| m.role() != Role::Tool || m.tool_call_id().is_some_and(|id| asked.contains(&id)))
        .map(|m| {
            if m.role() == Role::Tool {
                return m.clone();
            }
            let mut out = without_replay(m);
            out.message.tool_calls.retain(|call| asks_user(call));
            out.message.clear_recorded_form();
            out
        })
        .collect()
}
