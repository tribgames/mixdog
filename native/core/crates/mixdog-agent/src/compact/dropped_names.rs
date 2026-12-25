//! The names in what a compaction dropped: paths, branches, tags, task ids and commit hashes, so that the next step can
//! go on from one without searching for it again.

use std::collections::HashSet;
use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Role;
use regex::Regex;

use super::estimate::MessageMeter;
use super::redact::redact_raw_secret_string;
use crate::message::AgentMessage;
use crate::message::Source;

/// What the list may take, in the provider's tokens.
const NAMES_MAX_TOKENS: f64 = 1_500.0;
/// Where a result or a notice says what it is of; what follows is content, whose names are not what was worked on.
const RESULT_HEAD_CHARS: usize = 400;
const RESULT_MAX_NAMES: usize = 6;
const NOTICE_HEAD_CHARS: usize = 1_500;

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_][A-Za-z0-9_.\-/:]{6,}[A-Za-z0-9_]").expect("static pattern"));
static LINE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?::L?\d+(?:-L?\d+)?)+$").expect("static pattern"));
static FILE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\.(?:rs|tsx?|jsx?|mjs|cjs|py|md|json|toml|css|html|log|txt|ps1|sh|ya?ml|cs|go|java|sql|lock)$").expect("static pattern"));
static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9a-f]{8,64}$").expect("static pattern"));
static TASK_ID: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:task|sess|agent|job)_\w").expect("static pattern"));

/// Whether `name` is something to go back to rather than a word of a command.
fn names_something(name: &str) -> bool {
    let has = |test: fn(&char) -> bool| name.chars().any(|c| test(&c));
    if HASH.is_match(name) {
        return has(char::is_ascii_digit) && has(char::is_ascii_alphabetic);
    }
    has(char::is_ascii_alphabetic) && (name.contains('/') || name.contains('-') || FILE.is_match(name) || TASK_ID.is_match(name))
}

fn names_in(text: &str) -> impl Iterator<Item = String> + '_ {
    let text = text.replace("\\\\", "/").replace('\\', "/");
    let found: Vec<String> = NAME
        .find_iter(&text)
        // An option of a command is no name.
        .filter(|name| !text[..name.start()].ends_with('-'))
        .map(|name| LINE_SUFFIX.replace(name.as_str(), "").into_owned())
        .filter(|name| names_something(name) && redact_raw_secret_string(name) == *name)
        .collect();
    found.into_iter()
}

fn head(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(at, _)| &text[..at])
}

/// Every text of `m` a name can stand in.
fn whole_text(m: &AgentMessage) -> String {
    let mut text = m.text();
    for call in m.tool_calls() {
        text.push('\n');
        text.push_str(&mixdog_js::json_stringify(&call.arguments));
    }
    text
}

/// The names in `live` that `kept` does not hold, newest first and then those of `earlier`, as many as the list may take.
pub(super) fn dropped_names(live: &[AgentMessage], kept: &[AgentMessage], earlier: &[String], meter: &MessageMeter<'_>, token_calibration: f64) -> Vec<String> {
    let calibration = if token_calibration > 0.0 { token_calibration } else { 1.0 };
    let mut room = (NAMES_MAX_TOKENS / calibration) as u64;
    let mut seen: HashSet<String> = kept.iter().flat_map(|m| names_in(&whole_text(m)).collect::<Vec<_>>()).map(|name| name.to_lowercase()).collect();
    let dropped = live.iter().rev().flat_map(|m| match m.role() {
        Role::Assistant => m.tool_calls().iter().flat_map(|call| names_in(&mixdog_js::json_stringify(&call.arguments)).collect::<Vec<_>>()).collect(),
        Role::Tool => names_in(head(&m.text(), RESULT_HEAD_CHARS)).take(RESULT_MAX_NAMES).collect(),
        Role::User if m.source == Some(Source::TaskNotification) => names_in(head(&m.text(), NOTICE_HEAD_CHARS)).collect(),
        _ => Vec::new(),
    });
    let mut out = Vec::new();
    for name in dropped.chain(earlier.iter().cloned()) {
        if !seen.insert(name.to_lowercase()) {
            continue;
        }
        let cost = meter.text_tokens_of(&name) + 1;
        if cost > room {
            break;
        }
        room -= cost;
        out.push(name);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A name is what a later step goes back to: options, plain words, numbers and secrets are none.
    #[test]
    fn a_name_is_something_to_go_back_to() {
        let secret = ["sk", "ant", "api03", "Zk3f9Qx7Lm2"].join("-");
        let text = format!(
            "{} {secret}",
            r#"cargo test -p mixdog-agent --no-fail-fast; git show 87ab6842fe; read C:\\Users\\me\\app.rs:12-40 release/1.5.10 task_ab12 12345678 deadbeef feature word"#
        );
        assert_eq!(names_in(&text).collect::<Vec<_>>(), ["mixdog-agent", "87ab6842fe", "C:/Users/me/app.rs", "release/1.5.10", "task_ab12"]);
    }
}
