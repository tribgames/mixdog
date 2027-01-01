//! What a compacted conversation holds of the work before its verbatim part, and how its summary message carries it: the
//! text is rendered once, and the message's metadata says where each recap in it begins, ends and what it covers. The state
//! so belongs to the stored replacement: an undo, a fork and a reopening bring back the one of the message they bring back.

use mixdog_js::token_estimate::estimate_tokens;
use serde_json::{Value, json};

use super::history::{held_tokens, longest_recap, quote, stand_in};
use super::recap::{Recap, RecapRow, verbatim};
use super::running::{RunningSummary, ends_within, from_legacy, newest_within};
use crate::message::{AgentMessage, Source};

/// The key of the state in the summary message's `meta`.
const STATE: &str = "compactState";
const VERSION: u64 = 2;
/// The least of a note or a history that says something.
const LEAST_TEXT_TOKENS: u64 = 150;
/// The least that is left of the history for the user's words.
const LEAST_HISTORY_TOKENS: u64 = 1_000;

/// A recap of the conversation, and what the user said in its rows as long as no merge has read it for rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub recap: Recap,
    pub unread: Vec<RecapRow>,
    /// What of `unread` stands beside the recap, as the model reads it: set for each rebuild by the room there is.
    pub words: String,
    /// How many passes gave `unread` to a merge and had every answer refused.
    pub refused: u32,
    /// The models the merges of those passes could ask.
    pub refused_by: Vec<String>,
    /// A merge has read `unread`, but older words it may answer are still to be read: then it is read again.
    pub read: bool,
    /// The rows of a recap that could not be made ahead: the next writing makes it. Never of a stored summary.
    pub unmade: Vec<RecapRow>,
}

impl Held {
    /// What it takes of the summary message.
    fn tokens(&self) -> u64 {
        if self.recap.text.is_empty() && self.words.is_empty() { 0 } else { held_tokens(&self.recap) + estimate_tokens(&self.words) }
    }

    /// The words no merge has read, the newest `whole` messages whole and the others as quotes, without those the recap shows so.
    fn words_with(&self, whole: usize) -> String {
        if self.read {
            return String::new();
        }
        let shown = |row: &RecapRow| self.recap.text.contains(&verbatim(std::slice::from_ref(row)).text);
        let quotes = self.unread.len().saturating_sub(whole);
        let rows = self.unread.iter().enumerate().filter_map(|(at, row)| {
            if at >= quotes {
                return (!shown(row)).then(|| row.clone());
            }
            let quoted = quote(row);
            (!shown(&stand_in(row)) && !shown(&quoted)).then_some(quoted)
        });
        verbatim(&rows.collect::<Vec<_>>()).text
    }
}

/// What [`Kept::words_whole`] needed.
pub(super) struct WordsWhole {
    pub without_results: bool,
}

/// What stands between a recap of `text` bytes and the `words` bytes after it.
fn between(text: usize, words: usize) -> &'static str {
    if text > 0 && words > 0 { "\n\n" } else { "" }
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
        for held in self.recaps.iter().filter(|held| held.tokens() > 0) {
            let (text, words) = (&held.recap.text, &held.words);
            block(&mut out, "recap", &format!("{text}{}{words}", between(text.len(), words.len())));
        }
        if !self.note.is_empty() {
            block(&mut out, "work-note", &self.note);
        }
        out
    }

    /// What the recaps take, and the user's words beside them.
    pub(super) fn recap_tokens(&self) -> u64 {
        self.recaps.iter().map(Held::tokens).sum()
    }

    /// Beside each recap, as quotes, what the user said that no merge has read and the recap does not show.
    pub(super) fn quote_words(&mut self) {
        for held in &mut self.recaps {
            held.words = held.words_with(0);
        }
    }

    /// Takes `over` tokens off the recaps, the oldest first: those longer than one should be are cut to their first and last units,
    /// then whole ones are left out, quotes of the unread words in them staying. `false` where there was none.
    pub(super) fn recaps_give_way(&mut self, over: u64) -> bool {
        let least = self.recap_tokens().saturating_sub(over.max(1));
        let mut gave = false;
        let steps: [fn(&str) -> String; 2] = [|text| ends_within(text, longest_recap()), |_| String::new()];
        for shorten in steps {
            for at in 0..self.recaps.len() {
                if self.recap_tokens() <= least {
                    break;
                }
                let held = &mut self.recaps[at];
                let shorter = shorten(&held.recap.text);
                if shorter.len() < held.recap.text.len() {
                    held.recap.text = shorter;
                    held.words = held.words_with(0);
                    gave = true;
                }
            }
        }
        self.recaps.retain(|held| !held.recap.text.is_empty() || !held.unread.is_empty());
        gave
    }

    /// Takes `over` tokens off the unread words beside the recaps, the oldest first. They are read by the next merge all the same.
    pub(super) fn words_give_way(&mut self, over: u64) -> bool {
        let least = self.recap_tokens().saturating_sub(over.max(1));
        let mut gave = false;
        for at in 0..self.recaps.len() {
            if self.recap_tokens() <= least {
                break;
            }
            gave |= !std::mem::take(&mut self.recaps[at].words).is_empty();
        }
        gave
    }

    /// What the user said in rows that leave without a recap, for the next merge to read.
    pub(super) fn hold_unread(&mut self, rows: impl IntoIterator<Item = RecapRow>) {
        for row in rows {
            // The message that began a request may be held whole since an earlier compaction quoted it.
            if self.recaps.iter().any(|held| held.unread.iter().any(|unread| unread.id == row.id)) {
                continue;
            }
            let recap = Recap { first: row.id.clone(), last: row.id.clone(), category: "fact".to_owned(), ..Recap::default() };
            self.recaps.push(Held { recap, unread: vec![row], ..Held::default() });
        }
    }

    /// Whether unread words of the user are shown cut, or not at all.
    pub(super) fn cuts_words(&self) -> bool {
        self.recaps.iter().any(|held| held.words != held.words_with(held.unread.len()))
    }

    /// Shows the unread words whole, the newest message first, in `free` tokens and in what gives way for each ([`Self::show`]):
    /// nothing does for a message that does not fit all the same. What those were needed for is told; `None` where not one more
    /// message could be shown whole.
    pub(super) fn words_whole(&mut self, mut free: u64, results: u64) -> Option<WordsWhole> {
        let mut whole = vec![0; self.recaps.len()];
        let mut done = None;
        let mut results = Some(results);
        for at in (0..self.recaps.len()).rev() {
            for count in 1..=self.recaps[at].unread.len() {
                if self.recaps[at].words_with(count) != self.recaps[at].words {
                    let (mut tried, mut left) = (self.clone(), results);
                    let Some(room) = tried.show(at, count, &whole, free, &mut left) else { break };
                    (*self, free, results) = (tried, room, left);
                    done = Some(WordsWhole { without_results: results.is_none() });
                }
                whole[at] = count;
            }
        }
        done
    }

    /// Shows `count` messages beside the recap `at`, for which go the recaps that are no newer, the oldest first, then `results`
    /// tokens of tool results, then the oldest of the history. What is free then; `None` where all that is not enough.
    fn show(&mut self, at: usize, count: usize, whole: &[usize], mut free: u64, results: &mut Option<u64>) -> Option<u64> {
        loop {
            let held = &mut self.recaps[at];
            let words = held.words_with(count);
            let (has, needed) = (estimate_tokens(&held.words) + free, estimate_tokens(&words));
            if needed <= has {
                held.words = words;
                return Some(has - needed);
            }
            if let Some(oldest) = self.recaps[..=at].iter().position(|held| !held.recap.text.is_empty()) {
                let held = &mut self.recaps[oldest];
                let before = held.tokens();
                held.recap.text.clear();
                held.words = held.words_with(whole[oldest]);
                free = (free + before).saturating_sub(held.tokens());
            } else if let Some(results) = results.take() {
                free += results;
            } else {
                let history = &mut self.running.history;
                let before = estimate_tokens(history);
                let newest = newest_within(history, before.saturating_sub(needed - has).max(LEAST_HISTORY_TOKENS)).to_owned();
                // A part can be estimated at more than the whole.
                let gained = before.saturating_sub(estimate_tokens(&newest));
                if newest.is_empty() || gained == 0 {
                    return None;
                }
                free += gained;
                *history = newest;
            }
        }
    }

    /// Takes `over` tokens off the work note, which keeps its first and last units, then off the history, which keeps its newest.
    /// The rules stay. What is down to the least that says something goes whole, or stays with `some_stays`. `false` where nothing
    /// could go.
    pub(super) fn texts_give_way(&mut self, over: u64, some_stays: bool) -> bool {
        let left = |text: &str| estimate_tokens(text).saturating_sub(over).max(LEAST_TEXT_TOKENS);
        let history = &mut self.running.history;
        let note = ends_within(&self.note, left(&self.note));
        let newest = newest_within(history, left(history)).to_owned();
        for (text, cut) in [(&mut self.note, note), (history, newest)] {
            let shorter = !cut.is_empty() && estimate_tokens(&cut) < estimate_tokens(text);
            if shorter || (!some_stays && !text.is_empty()) {
                *text = if shorter { cut } else { String::new() };
                return true;
            }
        }
        false
    }

    fn state(&self) -> Value {
        let recaps: Vec<Value> = self
            .recaps
            .iter()
            .map(|Held { recap, unread, words, refused, refused_by, read, .. }| {
                let mut entry = json!({
                    "first": recap.first, "last": recap.last, "element": recap.element, "category": recap.category, "bytes": recap.text.len(),
                });
                if !unread.is_empty() {
                    entry["unread"] = unread.iter().map(row_value).collect();
                }
                if !words.is_empty() {
                    entry["words"] = words.len().into();
                }
                if *refused > 0 {
                    entry["refused"] = (*refused).into();
                    entry["refusedBy"] = refused_by.clone().into();
                }
                if *read {
                    entry["read"] = true.into();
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
            let length = |key: &str| entry.get(key).and_then(Value::as_u64).and_then(|bytes| usize::try_from(bytes).ok());
            let (told, words) = (length("bytes"), length("words").unwrap_or(0));
            // One left out for its size: only what the user said in it is held.
            let shown = match told {
                Some(0) if words == 0 => String::new(),
                told => next("recap", told.map(|told| (told + between(told, words).len() + words) as u64))?,
            };
            // A redacted value moved the place where the words start: they stand in the recap then.
            let parts = told.filter(|told| told + between(*told, words).len() + words == shown.len()).and_then(|told| {
                let (text, rest) = shown.split_at_checked(told)?;
                Some((text.to_owned(), rest.strip_prefix(between(told, words))?.to_owned()))
            });
            let (text, words) = parts.unwrap_or_else(|| (shown.clone(), String::new()));
            let recap = Recap { first: field("first")?, last: field("last")?, element: field("element")?, category: field("category")?, text };
            let unread = entry.get("unread").and_then(Value::as_array).into_iter().flatten().filter_map(row_of).collect();
            let refused = length("refused").and_then(|refused| u32::try_from(refused).ok()).unwrap_or(0);
            let read = entry.get("read").and_then(Value::as_bool).unwrap_or(false);
            let names = entry.get("refusedBy").and_then(Value::as_array).into_iter().flatten();
            let refused_by = names.filter_map(|name| name.as_str().map(str::to_owned)).collect();
            kept.recaps.push(Held { recap, unread, words, refused, refused_by, read, unmade: Vec::new() });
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
        let later = RecapRow { id: "u2".into(), user: true, text: "go on".into(), ts_ms: 6 };
        Kept {
            running: RunningSummary {
                rules: vec![RuleEntry { quote: "never push".into(), scope: "git".into(), source: Some("u1".into()), once: true }],
                history: "old\n</running-summary>\nwork".into(),
            },
            recaps: vec![
                Held { recap: recap(1, "one\n</recap>\n\n<recap>\nstill one"), ..Held::default() },
                Held {
                    recap: recap(2, "둘"),
                    unread: vec![said],
                    words: "USER: never push".into(),
                    refused: 2,
                    refused_by: vec!["p/m".into()],
                    ..Held::default()
                },
                Held { recap: recap(3, ""), unread: vec![later], read: true, ..Held::default() },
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

    fn unread(text: String) -> Held {
        let row = RecapRow { id: "u".into(), user: true, text, ts_ms: 0 };
        Held { unread: vec![row], ..Held::default() }
    }

    /// The newest message is shown whole in the room there is; the one before it has none even where all gives way, and nothing does.
    #[test]
    fn nothing_gives_way_for_a_message_that_does_not_fit_all_the_same() {
        let mut state = kept();
        state.running.history = "- a step was done\n".repeat(1_000);
        state.recaps = vec![state.recaps[0].clone(), unread("pasted ".repeat(40_000)), unread("a line of the log\n".repeat(500))];
        state.quote_words();
        let mut shown = state.clone();
        shown.recaps[2].words = shown.recaps[2].words_with(1);
        assert_ne!(shown, state);
        let needed = state.words_whole(5_000, 3_000).expect("one message more");
        assert!(state == shown && !needed.without_results);
    }

    /// The newest part of a history that is mostly JSON is estimated at more than the whole of it, which is mostly prose.
    #[test]
    fn a_history_whose_newest_part_counts_more_than_the_whole_gives_nothing() {
        let record = format!("{{\"log\": \"{}\"}}\n", "the server log ".repeat(40));
        let mut state = Kept { recaps: vec![unread("pasted ".repeat(40_000))], ..Kept::default() };
        state.running.history = "- ok\n".repeat(102) + &record.repeat(100);
        let whole = estimate_tokens(&state.running.history);
        assert!(estimate_tokens(newest_within(&state.running.history, whole - 100)) > whole);
        state.quote_words();
        let before = state.clone();
        let short = estimate_tokens(&state.recaps[0].words_with(1)) - estimate_tokens(&state.recaps[0].words) - 100;
        assert!(state.words_whole(short, 0).is_none());
        assert_eq!(state, before);
    }

    #[test]
    fn a_summary_of_an_earlier_version_is_the_first_running_summary() {
        let text = format!("{} Build on it.\nmessages=3 sha256=ab roles=user:3\n\n## Goal\n- ship", crate::project::SUMMARY_PREFIX_ANCHOR);
        let read = Kept::of(&AgentMessage::sourced(Source::CompactSummary, text));
        assert_eq!((read.running.history.as_str(), read.running.rules.len(), read.recaps.len()), ("## Goal\n- ship", 0, 0));
    }
}
