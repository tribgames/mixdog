//! Secret redaction for what compaction keeps or sends: `key: value` pairs in
//! raw strings, and tool-call arguments of messages kept verbatim.

use std::borrow::Cow;
use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::is_js_space;
use mixdog_js::js_trim;
use regex::Captures;
use regex::Regex;
use serde_json::Value as JsonValue;

use crate::message::AgentMessage;

const KEY_WORD: &str = "(?:api[_-]?key|authorization|auth|cookie|credential|passwd|password|refresh[_-]?token|secret|token)";
const CAMEL_WORD: &str = "(?:Api[_-]?Key|Authorization|Auth|Cookie|Credential|Passwd|Password|Refresh[_-]?Token|Secret|Token)";
const REDACTED: &str = "[redacted]";

static KEY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&format!(r"(?:^|[_-]){KEY_WORD}(?:$|[_-])"), "i"));
static KEY_CAMEL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(&format!("[a-z0-9]{CAMEL_WORD}s?$"), ""));

/// Opening marker of a PEM private-key block.
static PEM_PRIVATE_KEY_BEGIN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-----BEGIN [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----").expect("constant pattern"));
/// Closing marker, matched only where a block's body ends.
static PEM_PRIVATE_KEY_END: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-----END [A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?-----").expect("constant pattern"));
/// Credentials embedded in URLs (`scheme://[user]:pass@host`), excluding user-only authority like `ssh://git@host`.
/// The second group is an image digest (`name:tag@sha256:`), which is not a credential.
static URL_CREDENTIALS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"([A-Za-z][A-Za-z0-9+.-]*://)[^/\s:@"'<>]*:[^@\s/"'<>]+@(sha(?:256|384|512):)?"#).expect("constant pattern"));
/// Standalone `Bearer <token>` / `Basic <b64>` auth values.
static AUTH_SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i:(?-u:\b)(?:Bearer|Basic)\s+)([A-Za-z0-9._~+/=-]{12,})").expect("constant pattern"));
/// Bare provider/credential token shapes, aligned with `mixdog-ai` and `mixdog-browser-rules`.
static BARE_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?-u:\b)(?:sk-ant-[A-Za-z0-9._-]{8,}|sk-[A-Za-z0-9_-]{12,}|(?:rk|pk)-(?:live-|test-|proj-)?[A-Za-z0-9_-]{16,}|gh[pousr]_[A-Za-z0-9_]{16,}|github_pat_[A-Za-z0-9_]{16,}|xox[baprs]-[A-Za-z0-9-]{10,}|(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{35}|eyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,})(?-u:\b)",
    )
    .expect("constant pattern")
});

/// One raw-pair matcher. `from_start` begins a search at index 0 and may open at the start of
/// the text; `after` is the same pattern for a search resumed past index 0 (`lastIndex > 0`
/// in Node), where `^` can no longer match, so it is searched on the remaining slice.
struct RawKey {
    from_start: JsRegex,
    after: JsRegex,
}

impl RawKey {
    fn new(body: &str, flags: &str) -> Self {
        Self {
            // `:(?!:)` leaves path separators (`auth::refresh`) intact while keeping `=`, `==`, `===`, and single `:` redacting.
            // A PowerShell environment assignment (`$env:API_TOKEN = …`) opens its key after the drive-like `$env:`.
            from_start: JsRegex::new_static(&format!(r#"((?:^|[\s,{{(?&]|\$[Ee][Nn][Vv]:)["']?{body}["']?\s*(?::(?!:)|=)\s*)"#), flags),
            after: JsRegex::new_static(&format!(r#"((?:[\s,{{(?&]|\$[Ee][Nn][Vv]:)["']?{body}["']?\s*(?::(?!:)|=)\s*)"#), flags),
        }
    }

    /// `exec` with `lastIndex = search`: the matched range in `text`.
    fn find_at(&self, text: &str, search: usize) -> Option<std::ops::Range<usize>> {
        if search == 0 {
            return self.from_start.find(text);
        }
        self.after.find(&text[search..]).map(|r| search + r.start..search + r.end)
    }
}

/// The two raw-pair matchers: any-case sensitive words with an optional
/// prefix/suffix segment, and case-sensitive camelCase keys.
static RAW_KEYS: LazyLock<[RawKey; 2]> = LazyLock::new(|| {
    let full = format!("(?:[A-Za-z0-9_-]*[_-])?{KEY_WORD}(?:[_-][A-Za-z0-9_-]*)?");
    [RawKey::new(&full, "i"), RawKey::new(&format!("[A-Za-z0-9_-]*[a-z0-9]{CAMEL_WORD}"), "")]
});
static HEADER_STYLE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r":\s*$", ""));

pub fn is_sensitive_key(key: &str) -> bool {
    KEY.is_match(key) || KEY_CAMEL.is_match(key)
}

/// Words joined by `-`, `.`, `_`, `/` or `~` (`rust-analyzer`, `src/compact/redact.rs`,
/// `HTTP-handling`): each part letters only, in one case or capitalized. A credential
/// mixes digits or case inside a part.
fn is_wordy(token: &str) -> bool {
    token.split(['-', '.', '_', '/', '~']).all(|part| {
        let bytes = part.as_bytes();
        bytes.len() <= 24
            && bytes.iter().all(u8::is_ascii_alphabetic)
            && (bytes.iter().all(u8::is_ascii_uppercase) || bytes.iter().skip(1).all(u8::is_ascii_lowercase))
    })
}

fn skip_hws(text: &str, mut pos: usize) -> usize {
    let bytes = text.as_bytes();
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    pos
}

fn next_line_start(text: &str, pos: usize) -> Option<usize> {
    let rest = &text[pos..];
    if rest.starts_with("\r\n") {
        Some(pos + 2)
    } else if rest.starts_with('\n') {
        Some(pos + 1)
    } else if rest.starts_with("\\r\\n") {
        Some(pos + 4)
    } else if rest.starts_with("\\n") {
        Some(pos + 2)
    } else {
        None
    }
}

fn scan_pem_line_end(text: &str, start: usize) -> (usize, bool) {
    let bytes = text.as_bytes();
    let mut i = start;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' | b'\n' => return (i, false),
            b'"' | b'\'' => return (i, true),
            b'\\' if text[i..].starts_with("\\n") || text[i..].starts_with("\\r\\n") => return (i, false),
            _ => i += 1,
        }
    }
    (bytes.len(), false)
}

fn is_pem_header_line(trimmed: &str) -> bool {
    let Some((name, _)) = trimmed.split_once(':') else {
        return false;
    };
    !name.is_empty() && name.as_bytes()[0].is_ascii_uppercase() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_pem_body_line(trimmed: &str) -> bool {
    if trimmed.is_empty() || !trimmed.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'=' | b'_' | b'-')) {
        return false;
    }
    let without_padding = trimmed.trim_end_matches('=');
    if !without_padding.contains('=') {
        return true;
    }
    // PGP CRC24 armor checksum (`=xxxx`).
    trimmed.starts_with('=') && trimmed.len() == 5 && !trimmed[1..].contains('=')
}

/// End of the key block opened at `begin_end`: its armor headers and body lines, and the END
/// line when one closes them. Anything else between two markers (code that names both) stays.
fn pem_block_end(text: &str, begin_end: usize) -> usize {
    let body_end = pem_body_end(text, begin_end);
    let Some(line_start) = next_line_start(text, skip_hws(text, body_end)) else {
        return body_end;
    };
    let marker = skip_hws(text, line_start);
    PEM_PRIVATE_KEY_END.find(&text[marker..]).map_or(body_end, |found| marker + found.end())
}

fn pem_body_end(text: &str, begin_end: usize) -> usize {
    let mut committed = begin_end;
    let mut pos = begin_end;
    let mut in_body = false;
    while let Some(line_start) = next_line_start(text, skip_hws(text, pos)) {
        let (line_end, hit_quote) = scan_pem_line_end(text, line_start);
        let trimmed = text[line_start..line_end].trim_matches([' ', '\t']);
        if trimmed.is_empty() {
            if in_body || hit_quote {
                break;
            }
            pos = line_end;
            continue;
        }
        if !in_body && is_pem_header_line(trimmed) {
            committed = line_end;
            pos = line_end;
            if hit_quote {
                break;
            }
            continue;
        }
        if is_pem_body_line(trimmed) {
            in_body = true;
            committed = line_end;
            pos = line_end;
            if hit_quote {
                break;
            }
            continue;
        }
        break;
    }
    committed
}

fn redact_pem_blocks(text: &str) -> Cow<'_, str> {
    if !text.contains("PRIVATE KEY") {
        return Cow::Borrowed(text);
    }
    let mut last = 0;
    let mut out: Option<String> = None;
    while let Some(found) = PEM_PRIVATE_KEY_BEGIN.find_at(text, last) {
        let end = pem_block_end(text, found.end());
        let buf = out.get_or_insert_with(|| String::with_capacity(text.len()));
        buf.push_str(&text[last..found.start()]);
        buf.push_str(REDACTED);
        last = end;
    }
    match out {
        Some(mut buf) => {
            buf.push_str(&text[last..]);
            Cow::Owned(buf)
        }
        None => Cow::Borrowed(text),
    }
}

fn redact_secret_shapes(text: String) -> String {
    let after_url =
        URL_CREDENTIALS.replace_all(&text, |caps: &Captures<'_>| if caps.get(2).is_some() { caps[0].to_owned() } else { format!("{}{REDACTED}@", &caps[1]) });
    let after_auth = AUTH_SCHEME.replace_all(&after_url, |caps: &Captures<'_>| {
        if is_wordy(&caps[1]) {
            caps[0].to_owned()
        } else {
            let full = &caps[0];
            format!("{}{REDACTED}", &full[..full.len() - caps[1].len()])
        }
    });
    // Only the two-letter prefixes double as ordinary kebab-case ids (`sk-learn-compatible-api`).
    let kebab_id = |token: &str| ["sk-", "rk-", "pk-"].iter().any(|prefix| token.starts_with(prefix)) && is_wordy(token);
    BARE_SECRET.replace_all(&after_auth, |caps: &Captures<'_>| if kebab_id(&caps[0]) { caps[0].to_owned() } else { REDACTED.to_owned() }).into_owned()
}

/// Redacts PEM private keys, `key: value` / `key=value` secret pairs, URL
/// credentials, and bare provider/auth token shapes inside a raw string before
/// any cut can split a secret across a boundary.
pub fn redact_raw_secret_string(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    // Redact PEM blocks before key-value matching so `key=-----BEGIN ...` cannot leave body lines behind.
    let mut value = redact_pem_blocks(text).into_owned();
    for key in RAW_KEYS.iter() {
        let mut out = String::with_capacity(value.len());
        let mut last = 0;
        let mut search = 0;
        while let Some(found) = key.find_at(&value, search) {
            let prefix_end = found.end;
            out.push_str(&value[last..prefix_end]);
            let rest = &value[prefix_end..];
            let mut end = prefix_end;
            let quote = rest.chars().next().filter(|c| matches!(c, '"' | '\''));
            if let Some(quote) = quote {
                end += 1;
                match value[end..].find(quote) {
                    Some(close) => end += close + 1,
                    None => end = value.len(),
                }
            } else {
                let header = HEADER_STYLE.is_match(&value[found.clone()]);
                let stop = |c: char| {
                    if header { matches!(c, ',' | ')' | '}' | '\n') } else { matches!(c, ',' | ')' | '}') || is_js_space(c) }
                };
                end += rest.find(stop).unwrap_or(rest.len());
            }
            out.push_str(REDACTED);
            last = end;
            search = end;
        }
        out.push_str(&value[last..]);
        value = out;
    }
    redact_secret_shapes(value)
}

/// Redaction-only walk of an argument value: shape and key order stay;
/// returns whether anything changed.
fn redact_value(value: &mut JsonValue, key: &str) -> bool {
    if is_sensitive_key(key) {
        let changed = value.as_str() != Some(REDACTED);
        *value = JsonValue::String(REDACTED.to_owned());
        return changed;
    }
    match value {
        JsonValue::String(text) => {
            let redacted = redact_raw_secret_string(text);
            let changed = redacted != *text;
            *text = redacted;
            changed
        }
        JsonValue::Array(items) => items.iter_mut().fold(false, |changed, item| redact_value(item, "") | changed),
        JsonValue::Object(map) => map.iter_mut().fold(false, |changed, (k, v)| redact_value(v, k) | changed),
        _ => false,
    }
}

/// A tool call's arguments with secrets redacted, shape kept (a string stays
/// a string); `None` when nothing changed, so the original stays byte-exact.
pub(super) fn redact_arguments(arguments: &JsonValue) -> Option<JsonValue> {
    match arguments {
        JsonValue::String(raw) => {
            let trimmed = js_trim(raw);
            if trimmed.starts_with(['[', '{'])
                && let Ok(mut parsed) = serde_json::from_str::<JsonValue>(trimmed)
            {
                return redact_value(&mut parsed, "").then(|| JsonValue::String(mixdog_js::json_stringify(&parsed)));
            }
            let redacted = redact_raw_secret_string(raw);
            (redacted != *raw).then_some(JsonValue::String(redacted))
        }
        JsonValue::Object(_) | JsonValue::Array(_) => {
            let mut copy = arguments.clone();
            redact_value(&mut copy, "").then_some(copy)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::redact_raw_secret_string;

    #[test]
    fn a_powershell_environment_assignment_of_a_secret_is_masked() {
        assert_eq!(redact_raw_secret_string(r#"$env:GITHUB_TOKEN="gh-value-1"; npm publish"#), "$env:GITHUB_TOKEN=[redacted]; npm publish");
        assert_eq!(redact_raw_secret_string("$Env:API_KEY = abc123 ; deploy"), "$Env:API_KEY = [redacted] ; deploy");
        assert_eq!(redact_raw_secret_string(r#"$env:PATH = "C:\bin""#), r#"$env:PATH = "C:\bin""#, "a variable that names no secret stays");
    }
}

/// Messages kept verbatim through compaction with the secrets of their tool
/// calls redacted; structure, order and pairing are untouched.
pub fn redact_tool_call_secrets(messages: &[AgentMessage]) -> Vec<AgentMessage> {
    messages
        .iter()
        .map(|m| {
            let mut m = m.clone();
            for call in &mut m.message.tool_calls {
                if let Some(redacted) = redact_arguments(&call.arguments) {
                    call.arguments = redacted;
                }
            }
            m
        })
        .collect()
}
