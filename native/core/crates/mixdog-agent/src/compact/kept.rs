//! What a compacted conversation holds of the work before its verbatim part, and how its summary message carries it: the
//! text is rendered once, and the message's metadata says where each recap in it begins, ends and what it covers. The state
//! so belongs to the stored replacement: an undo, a fork and a reopening bring back the one of the message they bring back.

use serde_json::{Value, json};

use super::recap::{Recap, RecapRow};
use super::running::{RunningSummary, from_legacy};
use crate::message::{AgentMessage, Source};

/// The key of the state in the summary message's `meta`.
const STATE: &str = "compactState";
const VERSION: u64 = 2;

/// A recap of the conversation, and what the user said in its rows as long as no merge has read it for rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Held {
    pub recap: Recap,
    pub unread: Vec<RecapRow>,
    /// The rows of a recap that could not be made ahead: the next writing makes it. Never of a stored summary.
    pub unmade: Vec<RecapRow>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Kept {
    pub running: RunningSummary,
    pub recaps: Vec<Held>,
    pub note: String,
    /// How many messages of the user follow the summary out of their place: kept as they are while recaps tell what came after
    /// them.
    pub apart: usize,
}

fn block(out: &mut String, tag: &str, text: &str) {
    if !out.is_empty() {
        out.push_str("\n\n");
    }
    out.push_str(&format!("<{tag}>\n{text}\n</{tag}>"));
}

/// The text of the next `<tag>` block of `text`, `bytes` long, and what follows the block. A text whose length changed since
/// (a value redacted in it) ends at its closing tag.
fn take<'a>(text: &'a str, tag: &str, bytes: Option<u64>) -> Option<(&'a str, &'a str)> {
    let body = text.trim_start_matches('\n').strip_prefix(&format!("<{tag}>\n"))?;
    let close = format!("\n</{tag}>");
    let stated = bytes.and_then(|bytes| usize::try_from(bytes).ok()).filter(|at| body.get(*at..).is_some_and(|rest| rest.starts_with(&close)));
    let at = stated.or_else(|| body.find(&close))?;
    Some((&body[..at], &body[at + close.len()..]))
}

fn row_value(row: &RecapRow) -> Value {
    json!({ "id": row.id, "text": row.text, "at": row.ts_ms })
}

fn row_of(value: &Value) -> Option<RecapRow> {
    let text = |key: &str| value.get(key)?.as_str().map(str::to_owned);
    Some(RecapRow { id: text("id")?, user: true, text: text("text")?, ts_ms: value.get("at").and_then(Value::as_i64).unwrap_or(0) })
}

impl Kept {
    fn has_running(&self) -> bool {
        self.running != RunningSummary::default()
    }

    /// The running summary, the recaps in time order and the work note, as the model reads them.
    pub fn render(&self) -> String {
        let mut out = String::new();
        if self.has_running() {
            block(&mut out, "running-summary", &self.running.render());
        }
        for held in &self.recaps {
            block(&mut out, "recap", &held.recap.text);
        }
        if !self.note.is_empty() {
            block(&mut out, "work-note", &self.note);
        }
        out
    }

    fn state(&self) -> Value {
        let recaps: Vec<Value> = self
            .recaps
            .iter()
            .map(|Held { recap, unread, .. }| {
                let mut entry = json!({
                    "first": recap.first, "last": recap.last, "element": recap.element, "category": recap.category, "bytes": recap.text.len(),
                });
                if !unread.is_empty() {
                    entry["unread"] = unread.iter().map(row_value).collect();
                }
                entry
            })
            .collect();
        let mut state = json!({
            "version": VERSION,
            "running": self.has_running().then(|| self.running.render().len()),
            "recaps": recaps,
            "note": (!self.note.is_empty()).then_some(self.note.len()),
        });
        if self.apart > 0 {
            state["apart"] = self.apart.into();
        }
        state
    }

    /// The summary message of this state under `header`.
    pub fn message(&self, header: &str) -> AgentMessage {
        let body = self.render();
        let content = if body.is_empty() { header.to_owned() } else { format!("{header}\n\n{body}") };
        let mut message = AgentMessage::sourced(Source::CompactSummary, content.clone());
        let row = json!({ "role": "user", "content": content, "meta": { "source": "compact-summary", STATE: self.state() } });
        message.stored = row.as_object().cloned().map(|row| std::sync::Arc::new(row.into()));
        message
    }

    /// The state `summary` carries. One without it is of 1.5.10 or before: its text is the first running summary.
    pub fn of(summary: &AgentMessage) -> Self {
        let text = summary.text();
        let state = summary.stored.as_ref().and_then(|row| row.get("meta")?.get(STATE).cloned());
        state.and_then(|state| Self::read(&text, &state)).unwrap_or_else(|| Self { running: from_legacy(&text), ..Self::default() })
    }

    fn read(text: &str, state: &Value) -> Option<Self> {
        if state.get("version")?.as_u64()? != VERSION {
            return None;
        }
        let mut rest = text.split_once("\n\n").map_or("", |(_, body)| body);
        let mut next = |tag: &str, bytes: Option<u64>| {
            let (own, after) = take(rest, tag, bytes)?;
            rest = after;
            Some(own.to_owned())
        };
        let apart = state.get("apart").and_then(Value::as_u64).and_then(|apart| usize::try_from(apart).ok()).unwrap_or(0);
        let mut kept = Self { apart, ..Self::default() };
        if let Some(bytes) = state.get("running").and_then(Value::as_u64) {
            let running = next("running-summary", Some(bytes))?;
            kept.running = RunningSummary::parse(&running)?;
        }
        for entry in state.get("recaps")?.as_array()? {
            let field = |key: &str| entry.get(key)?.as_str().map(str::to_owned);
            let recap = Recap {
                first: field("first")?,
                last: field("last")?,
                element: field("element")?,
                category: field("category")?,
                text: next("recap", entry.get("bytes").and_then(Value::as_u64))?,
            };
            let unread = entry.get("unread").and_then(Value::as_array).into_iter().flatten().filter_map(row_of).collect();
            kept.recaps.push(Held { recap, unread, unmade: Vec::new() });
        }
        if let Some(bytes) = state.get("note").and_then(Value::as_u64) {
            kept.note = next("work-note", Some(bytes))?;
        }
        Some(kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::compact::running::RuleEntry;

    fn kept() -> Kept {
        let recap =
            |n: u32, text: &str| Recap { first: format!("a{n}"), last: format!("b{n}"), element: "k".into(), category: "fact".into(), text: text.into() };
        let said = RecapRow { id: "u1".into(), user: true, text: "never push".into(), ts_ms: 5 };
        Kept {
            running: RunningSummary {
                rules: vec![RuleEntry { quote: "never push".into(), scope: "git".into(), source: Some("u1".into()), once: true }],
                history: "old\n</running-summary>\nwork".into(),
            },
            recaps: vec![
                Held { recap: recap(1, "one\n</recap>\n\n<recap>\nstill one"), unread: Vec::new(), unmade: Vec::new() },
                Held { recap: recap(2, "둘"), unread: vec![said], unmade: Vec::new() },
            ],
            note: "the note".into(),
            apart: 1,
        }
    }

    #[test]
    fn a_stored_summary_gives_its_state_back_and_renders_the_same_bytes() {
        let header = "A previous model worked on this.\nmessages=3 sha256=ab roles=user:3";
        for state in [kept(), Kept { note: "only".into(), ..Kept::default() }, Kept::default()] {
            let message = state.message(header);
            let stored = crate::message_row::message_of(&crate::message_row::row_of(&message)).unwrap();
            assert_eq!(Kept::of(&stored), state);
            assert_eq!(Kept::of(&stored).message(header), message);
        }
    }

    /// A value redacted in the stored text moves every length after it.
    #[test]
    fn a_redacted_summary_keeps_its_parts() {
        let mut state = kept();
        state.running.history = "the key is SECRET".into();
        state.recaps[0].recap.text = "SECRET was used".into();
        let mut row = crate::message_row::row_of(&state.message("head\nmessages=1 sha256=x"));
        row["content"] = row["content"].as_str().unwrap().replace("SECRET", "[REDACTED]").into();
        let read = Kept::of(&crate::message_row::message_of(&row).unwrap());
        assert_eq!(read.running.history, "the key is [REDACTED]");
        assert_eq!(read.recaps[0].recap.text, "[REDACTED] was used");
        assert_eq!((read.recaps[1].clone(), read.note), (state.recaps[1].clone(), state.note));
    }

    #[test]
    fn a_summary_of_an_earlier_version_is_the_first_running_summary() {
        let text = format!("{} Build on it.\nmessages=3 sha256=ab roles=user:3\n\n## Goal\n- ship", crate::project::SUMMARY_PREFIX_ANCHOR);
        let read = Kept::of(&AgentMessage::sourced(Source::CompactSummary, text));
        assert_eq!((read.running.history.as_str(), read.running.rules.len(), read.recaps.len()), ("## Goal\n- ship", 0, 0));
    }
}
