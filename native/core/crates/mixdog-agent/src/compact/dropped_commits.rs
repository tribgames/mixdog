//! The commits named in what a compaction dropped, so that the next step can go on from one without searching for it again.

use std::collections::HashSet;
use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Role;
use regex::Regex;

use crate::message::AgentMessage;
use crate::message::Source;

/// The newest commits listed.
const MAX_COMMITS: usize = 4;
/// Where a result or a notice says what it is of; what follows is content, whose names are not what was worked on.
const RESULT_HEAD_CHARS: usize = 400;
const NOTICE_HEAD_CHARS: usize = 1_500;

static NAME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[A-Za-z0-9_][A-Za-z0-9_.\-/:]{6,}[A-Za-z0-9_]").expect("static pattern"));
/// As git writes one: abbreviated or whole.
static HASH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[0-9a-f]{8,12}|[0-9a-f]{40})$").expect("static pattern"));

pub(super) fn is_commit(name: &str) -> bool {
    HASH.is_match(name) && name.contains(|c: char| c.is_ascii_digit()) && name.contains(|c: char| c.is_ascii_alphabetic())
}

fn commits_in(text: &str) -> Vec<String> {
    // A quote names the archive that holds its whole by such a number too.
    let found = NAME.find_iter(text).filter(|name| is_commit(name.as_str()) && !text[..name.start()].ends_with("archive "));
    found.map(|name| name.as_str().to_owned()).collect()
}

fn head(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(at, _)| &text[..at])
}

/// Every text of `m` a commit can stand in.
fn whole_text(m: &AgentMessage) -> String {
    let mut text = m.text();
    for call in m.tool_calls() {
        text.push('\n');
        text.push_str(&mixdog_js::json_stringify(&call.arguments));
    }
    text
}

/// The commits in `live` that `kept` does not hold, newest first and then those of `earlier`.
pub(super) fn dropped_commits(live: &[AgentMessage], kept: &[AgentMessage], earlier: &[String]) -> Vec<String> {
    let mut seen: HashSet<String> = kept.iter().flat_map(|m| commits_in(&whole_text(m))).collect();
    let dropped = live.iter().rev().flat_map(|m| match m.role() {
        Role::Assistant => m.tool_calls().iter().flat_map(|call| commits_in(&mixdog_js::json_stringify(&call.arguments))).collect(),
        Role::Tool => commits_in(head(&m.text(), RESULT_HEAD_CHARS)),
        Role::User if m.source == Some(Source::TaskNotification) => commits_in(head(&m.text(), NOTICE_HEAD_CHARS)),
        _ => Vec::new(),
    });
    dropped.chain(earlier.iter().cloned()).filter(|name| seen.insert(name.clone())).take(MAX_COMMITS).collect()
}
