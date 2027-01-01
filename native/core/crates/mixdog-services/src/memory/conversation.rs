//! A conversation as its session stored it, beside what memory holds of it. Memory's entries keep the text they came with:
//! a value marked sensitive later is masked in the session's own store alone, and the marks do not outlive the process.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use mixdog_js::js_trim;
use serde_json::Value;

use super::cycles::rows::Fetched;
use super::error::{MemoryError, Result};
use super::ingest::SAME_MESSAGE_MS;
use super::ingest_shape::{row_time_ms, with_item_id};
use super::marked::mask_entries;
use super::pg::db::Db;
use super::sensitive::{SensitiveStore, marker_parts, searchable};
use super::session_search::ingest::{SessionStamp, StoredSessions, Wanted};

/// A user or assistant message of a stored conversation.
pub(crate) struct Said {
    pub item: String,
    pub user: bool,
    pub text: String,
    /// `None` where it records no time.
    pub at: Option<i64>,
    /// The message as memory takes it.
    pub row: Value,
}

/// The stored conversations and what is marked sensitive in them.
pub struct Conversations {
    stored: Option<Arc<dyn StoredSessions>>,
    sensitive: Arc<SensitiveStore>,
    /// The conversations that could not be read though nothing wrote to them, each with the stamp its log had then (`None`
    /// where not even that could be told).
    unreadable: Mutex<HashMap<String, Option<String>>>,
}

impl Conversations {
    pub fn new(stored: Option<Arc<dyn StoredSessions>>, sensitive: Arc<SensitiveStore>) -> Self {
        Self { stored, sensitive, unreadable: Mutex::default() }
    }

    /// Whether `text` says a value marked in `session`, in clear.
    pub(crate) fn exposes(&self, session: &str, text: &str) -> bool {
        self.sensitive.contains(session, text)
    }

    /// `text` as it may be passed on.
    pub(crate) fn shown(&self, session: &str, text: &str) -> String {
        self.sensitive.redact_text(session, text)
    }

    pub(crate) fn sensitive(&self) -> &SensitiveStore {
        &self.sensitive
    }

    /// The `wanted` messages of `session` memory takes, compacted ones included, also while it is written; `None` for a session
    /// with no record. An error where there is one that cannot be read now.
    pub(crate) async fn read(&self, session: &str, wanted: Wanted<'_>) -> Result<Option<Vec<Said>>> {
        let Some(stored) = &self.stored else { return Ok(None) };
        let before = stored.stamp(session).await.ok();
        let Some(messages) = stored.messages(session, wanted).await else {
            let after = stored.stamp(session).await.ok();
            if after == Some(SessionStamp::Gone) {
                return Ok(None);
            }
            if before == after && after != Some(SessionStamp::Busy) {
                self.unreadable.lock().expect("unreadable conversations").insert(session.to_owned(), at(after));
            }
            return Err(MemoryError::Io(std::io::Error::other("the stored conversation cannot be read now")));
        };
        let said = messages.into_iter().filter_map(|held| {
            let row = held.message;
            Some(Said {
                user: row["role"] == "user",
                text: row["content"].as_str()?.to_owned(),
                at: row_time_ms(&row).filter(|at| *at > 0),
                row: with_item_id(row, &held.iid),
                item: held.iid,
            })
        });
        Ok(Some(said.collect()))
    }

    /// The conversations not worth another read: their logs are as they were when a read failed.
    pub(crate) async fn unreadable(&self) -> Vec<String> {
        let Some(stored) = &self.stored else { return Vec::new() };
        let known = self.unreadable.lock().expect("unreadable conversations").clone();
        let mut unreadable = Vec::new();
        for (session, stamp) in known {
            let now = stored.stamp(&session).await.ok();
            // One being written changes: it is tried once that is over.
            if now == Some(SessionStamp::Busy) || (now != Some(SessionStamp::Gone) && at(now) == stamp) {
                unreadable.push(session);
            } else {
                self.unreadable.lock().expect("unreadable conversations").remove(&session);
            }
        }
        unreadable
    }

    /// Has `rows`, entries of `session`, read as they may be passed on, here and in memory: as the stored conversation words
    /// them where it masks a value, and without what is marked now. A recap that says such a value is thrown away.
    pub(crate) async fn mask(&self, db: &Db, session: &str, rows: &mut [Fetched]) -> Result<()> {
        let items: Vec<String> = rows.iter().filter_map(|fetched| fetched.item.clone()).collect();
        let named = if items.is_empty() { Some(Vec::new()) } else { self.read(session, Wanted::Items(&items)).await? };
        let conversation = match named {
            Some(named) => {
                let found: HashSet<&str> = named.iter().map(|said| said.item.as_str()).collect();
                // A row of 1.5.10, or of an item that is gone, is found by what it says alone.
                let by_words = rows.iter().any(|fetched| fetched.item.as_deref().is_none_or(|item| !found.contains(item)));
                if by_words { self.read(session, Wanted::All).await?.unwrap_or_default() } else { named }
            }
            None => Vec::new(),
        };
        let by_item: HashMap<&str, &Said> = conversation.iter().map(|said| (said.item.as_str(), said)).collect();
        let masked: Vec<(&Said, Vec<&str>)> = conversation.iter().filter_map(|said| Some((said, marker_parts(&said.text)?))).collect();
        let plain: HashSet<(bool, &str)> = conversation.iter().map(|said| (said.user, js_trim(&said.text))).collect();
        let mut values = self.sensitive.spellings(session);
        let mut texts = Vec::new();
        for fetched in rows.iter_mut() {
            let row = &mut fetched.row;
            let (user, text) = (row.role.as_deref() == Some("user"), js_trim(&row.content));
            let stored = match fetched.item.as_deref().and_then(|item| by_item.get(item)) {
                Some(said) => marker_parts(&said.text).map(|_| *said).filter(|said| js_trim(&said.text) != text),
                None if plain.contains(&(user, text)) => None,
                None => masked
                    .iter()
                    .find(|(said, parts)| {
                        said.user == user && said.at.is_none_or(|at| (at - row.ts).abs() <= SAME_MESSAGE_MS) && between(text, parts).is_some()
                    })
                    .map(|(said, _)| *said),
            };
            if let Some(said) = stored {
                values.extend(masked_values(text, &said.text));
            }
            let shown = self.shown(session, stored.map_or(&row.content, |said| &said.text));
            if shown != row.content {
                texts.push((row.id, shown.clone()));
                row.content = shown;
            }
        }
        mask_entries(db, session, &values, &texts).await
    }
}

fn at(stamp: Option<SessionStamp>) -> Option<String> {
    match stamp {
        Some(SessionStamp::At(stamp)) => Some(stamp),
        _ => None,
    }
}

/// What stands in `text` where `masked`, the same message, holds a marker.
pub(crate) fn masked_values(text: &str, masked: &str) -> Vec<String> {
    let parts = marker_parts(js_trim(masked)).unwrap_or_default();
    let found = between(js_trim(text), &parts).unwrap_or_default();
    found.into_iter().filter(|value| searchable(value) && marker_parts(value).is_none()).map(str::to_owned).collect()
}

/// What stands between `parts` in `text`, the message they were left of; `None` for another message.
fn between<'a>(text: &'a str, parts: &[&str]) -> Option<Vec<&'a str>> {
    let (first, rest) = parts.split_first()?;
    let (last, middle) = rest.split_last()?;
    let mut left = text.strip_prefix(first.trim_start())?;
    let mut values = Vec::new();
    for part in middle {
        let at = left.find(part)?;
        values.push(&left[..at]);
        left = &left[at + part.len()..];
    }
    values.push(left.strip_suffix(last.trim_end())?);
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_masked_value_is_found_in_the_text_it_was_masked_in() {
        fn found<'a>(text: &'a str, masked: &str) -> Option<Vec<&'a str>> {
            between(text, &marker_parts(masked).unwrap())
        }
        assert_eq!(found("the key is hunter2-longer, keep it", "the key is [redacted], keep it"), Some(vec!["hunter2-longer"]));
        assert_eq!(found("a-secret", " [redacted] "), Some(vec!["a-secret"]));
        assert_eq!(found("x one-secret y two-secret", "x [redacted] y [saved login]"), Some(vec!["one-secret", "two-secret"]));
        assert_eq!(found("the key is gone", "the key is [redacted], keep it"), None);
        assert_eq!(found("x one-secret", "x [redacted] y [redacted]"), None);
        assert!(masked_values("it shows [redacted]", "it shows [redacted]").is_empty());
    }
}
