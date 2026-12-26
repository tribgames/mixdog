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

/// The shortest cut of a long secret that is taken for it, in characters: the smallest bound a window's fields are shown
/// under (`format_value` of `mixdog-computer`).
const CUT_FLOOR: usize = 40;

/// How a field holding `secret` may spell it: as it is, or on one line as Computer Use shows a field (`format_value`: a run
/// of line breaks and tabs is one space, the ends are trimmed, `"` is `'`), and either as the inside of a JSON string.
fn spellings(secret: &str) -> Vec<String> {
    let mut line = String::with_capacity(secret.len());
    let mut in_break = false;
    for c in secret.chars() {
        let is_break = matches!(c, '\r' | '\n' | '\t');
        if !is_break {
            line.push(c);
        } else if !in_break {
            line.push(' ');
        }
        in_break = is_break;
    }
    let line = line.trim();
    let mut spelled = vec![secret.to_owned()];
    for plain in [secret.to_owned(), line.to_owned(), line.replace('"', "'")] {
        let quoted = mixdog_js::json_stringify(&serde_json::Value::String(plain.clone()));
        for spelling in [plain, quoted[1..quoted.len() - 1].to_owned()] {
            if searchable(&spelling) && !spelled.contains(&spelling) {
                spelled.push(spelling);
            }
        }
    }
    spelled
}

/// The bytes of `text` from its start that spell the start of `spelling`.
fn shared_start(text: &str, spelling: &str) -> usize {
    text.chars().zip(spelling.chars()).take_while(|(a, b)| a == b).map(|(a, _)| a.len_utf8()).sum()
}

/// Every string of `text` that shows one of `secrets`, longest first: a whole spelling ([`spellings`]), or the start of one
/// longer than [`CUT_FLOOR`] where the field was cut short.
fn shown(text: &str, secrets: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for spelling in secrets.iter().flat_map(|secret| spellings(secret)) {
        if let Some((head, _)) = spelling.char_indices().nth(CUT_FLOOR) {
            for (at, _) in text.match_indices(&spelling[..head]) {
                found.push(text[at..at + shared_start(&text[at..], &spelling)].to_owned());
            }
        } else {
            found.push(spelling);
        }
    }
    found.sort_by_key(|spelling| std::cmp::Reverse(mixdog_js::utf16_len(spelling)));
    found.dedup();
    found
}

/// `text` with every one of `secrets` (non-empty), however a field shows it ([`shown`]), replaced by `marker`, the longest
/// first, so one containing a shorter one is replaced whole; passes repeated until none occurs outside the markers: a
/// replacement can join a secret that holds marker text (`a[redacted]`) to the text before it, so one pass is not enough.
/// The result is stable.
pub fn redact_secrets(text: &str, secrets: &[String], marker: &str) -> String {
    let mut out = text.to_owned();
    loop {
        let before = out.clone();
        for secret in shown(&before, secrets) {
            out = redact_secret(&out, &secret, marker);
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

    /// Whether `value` is, whole, a secret `session` filled, of any length, or a field's view of one
    /// ([`shown`]): a field showing it is where that secret is known to be.
    pub fn holds(&self, session: &str, value: &str) -> bool {
        let secrets = self.secrets_of(session);
        secrets.iter().any(|secret| secret == value) || shown(value, &secrets).iter().any(|shown| shown == value && searchable(value))
    }

    /// `redact`: `text` with every [`searchable`] secret of `session` replaced by
    /// [`REDACTED_MARKER`], longest first (UTF-16 length, ties in fill order); markers already in
    /// `text` are left as they are.
    pub fn redact(&self, session: &str, text: &str) -> String {
        let mut secrets: Vec<String> = self.secrets_of(session).into_iter().filter(|secret| searchable(secret)).collect();
        secrets.sort_by_key(|secret| std::cmp::Reverse(mixdog_js::utf16_len(secret)));
        redact_secrets(text, &secrets, REDACTED_MARKER)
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

    /// Computer Use lists a field as `value="…"` cut at 120 units and as a JSON `value` cut at 300, breaks as one space and
    /// `"` as `'`; the reply is JSON text, which spells `\` twice.
    #[test]
    fn a_secret_shown_cut_on_one_line_or_escaped_is_hidden() {
        let hide = |secret: &str, text: &str| {
            let secrets = SessionSecrets::new();
            secrets.remember("s1", secret);
            secrets.redact("s1", text)
        };
        let key: String = (0..100).map(|n| format!("k{n:03}")).collect();
        let reply = serde_json::json!({
            "text": format!("[s1:e0] Edit \"Key\" value=\"{}\" @5,5", &key[..120]),
            "elements": [{ "name": "Key", "value": &key[..300] }],
        });
        let hidden = hide(&key, &reply.to_string());
        assert_eq!(hidden, r#"{"text":"[s1:e0] Edit \"Key\" value=\"[redacted]\" @5,5","elements":[{"name":"Key","value":"[redacted]"}]}"#);

        let phrase = "first \"half\"\r\n\tand C:\\end";
        let shown = "first 'half' and C:\\end";
        for spelled in [phrase, shown, "first \"half\" and C:\\end"] {
            assert_eq!(hide(phrase, &format!("reads {spelled}.")), "reads [redacted].", "{spelled}");
            assert_eq!(hide(phrase, &serde_json::json!({ "value": spelled }).to_string()), r#"{"value":"[redacted]"}"#, "{spelled}");
        }

        let secrets = SessionSecrets::new();
        secrets.remember("s1", phrase);
        secrets.remember("s1", &key);
        assert!(secrets.holds("s1", shown) && secrets.holds("s1", &key[..120]) && !secrets.holds("s1", &key[..8]));
        assert_eq!(hide(&key, "k000 is a row"), "k000 is a row", "a few characters are not the secret");
    }
}
