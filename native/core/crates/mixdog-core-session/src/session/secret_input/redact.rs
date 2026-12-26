//! The secrets a session has filled (`session-secrets.ts`) and the one way to redact them
//! (`secret-markers.ts`): every filled value is remembered for its session, in memory only and
//! until the session ends, so a field showing it is masked in place and every later reply of that
//! session is searched for it when it is long enough to search for; and whether a secret field may
//! still hold focus (captures are withheld meanwhile).

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use mixdog_services::memory::sensitive::searchable;

/// What replaces a filled secret wherever it later appears in tool output.
pub const REDACTED_MARKER: &str = "[redacted]";
/// What replaces a Computer Use saved-login password wherever it later appears.
pub const SAVED_LOGIN_MARKER: &str = "[saved login]";
/// Every marker any redactor writes.
const SECRET_MARKERS: [&str; 2] = [REDACTED_MARKER, SAVED_LOGIN_MARKER];

/// [start, end) of every marker in `text`, in order.
fn marker_spans(text: &str) -> Vec<(usize, usize)> {
    let mut spans = Vec::new();
    for marker in SECRET_MARKERS {
        let mut from = 0;
        while let Some(at) = text[from..].find(marker).map(|i| i + from) {
            spans.push((at, at + marker.len()));
            from = at + marker.len();
        }
    }
    spans.sort_by_key(|span| span.0);
    spans
}

fn find_from(text: &str, secret: &str, from: usize) -> Option<usize> {
    text[from..].find(secret).map(|i| i + from)
}

/// `text` with each occurrence of `secret` (non-empty) replaced by `marker`, except one lying
/// entirely inside markers. An occurrence that partly overlaps a marker replaces that marker
/// whole, so no marker is left broken.
fn redact_secret(text: &str, secret: &str, marker: &str) -> String {
    let spans = marker_spans(text);
    let mut next = String::new();
    let mut copied = 0;
    let mut at = find_from(text, secret, 0);
    while let Some(start) = at {
        let end = start + secret.len();
        let touched: Vec<&(usize, usize)> = spans.iter().filter(|(from, to)| *from < end && start < *to).collect();
        let mut reach = start;
        for (from, to) in touched.iter().map(|span| **span) {
            if from > reach {
                break;
            }
            reach = reach.max(to);
        }
        if reach >= end {
            let step = text[start..].chars().next().map_or(1, char::len_utf8);
            at = find_from(text, secret, start + step);
            continue;
        }
        let from = start.min(touched.first().map_or(start, |span| span.0));
        let to = end.max(touched.last().map_or(end, |span| span.1));
        next.push_str(if from > copied { &text[copied..from] } else { "" });
        next.push_str(marker);
        copied = to;
        at = find_from(text, secret, to);
    }
    next.push_str(&text[copied..]);
    next
}

/// `text` with every one of `secrets` (non-empty, longest first, so one containing a shorter one is replaced whole), as it is and
/// as the inside of a JSON string, replaced by `marker`; passes repeated until none occurs outside the markers: a replacement can
/// join a secret that holds marker text (`a[redacted]`) to the text before it, so one pass is not enough. The result is stable.
pub fn redact_secrets(text: &str, secrets: &[String], marker: &str) -> String {
    let mut out = text.to_owned();
    loop {
        let before = out.clone();
        for secret in secrets {
            let quoted = mixdog_js::json_stringify(&serde_json::Value::String(secret.clone()));
            for spelling in [&quoted[1..quoted.len() - 1], secret.as_str()] {
                out = redact_secret(&out, spelling, marker);
            }
        }
        if out == before {
            return out;
        }
    }
}

#[derive(Default)]
struct Sessions {
    secrets: HashMap<String, Vec<String>>,
    focused: HashSet<String>,
}

/// The filled secrets and secret-field focus of every session. Never printed: it has no `Debug`.
#[derive(Default)]
pub struct SessionSecrets {
    sessions: Mutex<Sessions>,
}

impl SessionSecrets {
    pub fn new() -> Self {
        Self::default()
    }

    fn held(&self) -> MutexGuard<'_, Sessions> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `remember`: `value` is hidden from `session` until `forget`: every non-empty value is kept,
    /// so a field holding it is masked in place whatever its length ([`Self::holds`]), and replies
    /// are searched for it when it is [`searchable`]. A username is no secret and is never
    /// registered. An empty value hides nothing (replacing it would mark every character
    /// boundary), so it is not kept.
    pub fn remember(&self, session: &str, value: &str) {
        if session.is_empty() || value.is_empty() {
            return;
        }
        let mut sessions = self.held();
        let secrets = sessions.secrets.entry(session.to_owned()).or_default();
        if !secrets.iter().any(|secret| secret == value) {
            secrets.push(value.to_owned());
        }
    }

    /// `secretsOf`, in the order they were filled.
    pub fn secrets_of(&self, session: &str) -> Vec<String> {
        self.held().secrets.get(session).cloned().unwrap_or_default()
    }

    /// Whether `value` is, whole, a secret `session` filled, of any length: a field showing it is where that secret is known to be.
    pub fn holds(&self, session: &str, value: &str) -> bool {
        self.held().secrets.get(session).is_some_and(|secrets| secrets.iter().any(|secret| secret == value))
    }

    /// The [`searchable`] secrets of `session`, longest first (UTF-16 length, ties in fill order).
    pub(super) fn searched(&self, session: &str) -> Vec<String> {
        let mut secrets: Vec<String> = self.secrets_of(session).into_iter().filter(|secret| searchable(secret)).collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(mixdog_js::utf16_len(secret)));
        secrets
    }

    /// `redact`: `text` with every secret [`Self::searched`] for replaced by [`REDACTED_MARKER`]; markers already in `text` are
    /// left as they are.
    pub fn redact(&self, session: &str, text: &str) -> String {
        redact_secrets(text, &self.searched(session), REDACTED_MARKER)
    }

    /// `forget`: the session ended; its secrets and focus leave memory.
    pub fn forget(&self, session: &str) {
        let mut sessions = self.held();
        sessions.secrets.remove(session);
        sessions.focused.take(session);
    }

    /// `armFocus`: a secret field of `session` may hold focus; captures are withheld.
    pub fn arm_focus(&self, session: &str) {
        self.held().focused.insert(session.to_owned());
    }

    pub fn clear_focus(&self, session: &str) {
        self.held().focused.take(session);
    }

    pub fn focus_armed(&self, session: &str) -> bool {
        self.held().focused.contains(session)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The browser engine registers each box of an eight-box code and the code they spell: every box is held, so a field
    /// showing one is masked in place, but replies are searched for the code alone.
    #[test]
    fn the_boxes_of_a_code_are_held_and_only_the_code_is_searched_for() {
        let secrets = SessionSecrets::new();
        let code = "DC1T5E2A";
        for character in code.chars() {
            secrets.remember("s1", &character.to_string());
        }
        secrets.remember("s1", code);
        let ordinary = "UNTRUSTED PAGE CONTENT\n[p1-s2-e3] textbox\n[lines 1-250] {\"maxResults\":5}";
        assert_eq!(secrets.redact("s1", ordinary), ordinary);
        assert_eq!(secrets.redact("s1", &format!("code {code} accepted")), "code [redacted] accepted");
        assert!(code.chars().all(|character| secrets.holds("s1", &character.to_string())));
        assert!(secrets.holds("s1", code) && !secrets.holds("s1", "DC1") && !secrets.holds("s2", "5"));
    }

    /// A Computer Use reply is JSON text, which spells `\` and `"` with a `\` before them; a text that only begins like a secret
    /// is none.
    #[test]
    fn a_secret_is_hidden_as_it_is_and_inside_json_and_its_beginning_is_not() {
        let secrets = SessionSecrets::new();
        let phrase = "first \"half\" and C:\\end";
        let key: String = (0..100).map(|n| format!("k{n:03}")).collect();
        secrets.remember("s1", phrase);
        secrets.remember("s1", &key);
        assert_eq!(secrets.redact("s1", &format!("reads {phrase}.")), "reads [redacted].");
        assert_eq!(secrets.redact("s1", &serde_json::json!({ "value": phrase, "name": &key }).to_string()), r#"{"value":"[redacted]","name":"[redacted]"}"#);
        let alike = format!("{}-other", &key[..120]);
        assert_eq!(secrets.redact("s1", &alike), alike);
        assert!(secrets.holds("s1", phrase) && !secrets.holds("s1", &key[..120]));
    }
}
