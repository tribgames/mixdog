//! The two result shapes the summaries read that belong to their own tools: a git result's exit header and error line
//! (`tool-card-model/git-result.mjs`), and the media tool's JSON job outcome (`tool-card-model/media-result.mjs`).

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::js_to_lowercase;
use mixdog_js::js_trim;
use mixdog_js::string_to_number;
use serde_json::Value;

use crate::tool_primitives::field;
use crate::tool_primitives::text_or_empty;
use crate::tool_status::normalize_tool_terminal_status;

static GIT_EXIT: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"(?:^(?:## [^\n]+\n)?|\n## [^\n]+\n)exit ([1-9]\d*)\r?(?:\n|$)", ""));
static GIT_ERROR: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"(?:^|\n)error: command failed: [^\n]+|^error: [^\n]+", ""));

/// `GIT_RESULT_TOOLS`: the tools whose results follow the git tool's text contract; the `worktree` tool answers as the git
/// tool's worktree action did.
pub fn is_git_result_tool(normalized_name: &str) -> bool {
    matches!(normalized_name, "git" | "worktree")
}

/// `gitResultExitCode`: only command result headers, not arbitrary lines in a patch, carry exits.
pub fn git_result_exit_code(text: &str) -> Option<f64> {
    GIT_EXIT.captures(text).and_then(|found| found.get(1)).map(string_to_number)
}

/// `gitResultError`: the error line of a git result, or empty.
pub fn git_result_error(text: &str) -> String {
    GIT_ERROR.find(text).map(|range| js_trim(&text[range]).to_owned()).unwrap_or_default()
}

/// `WORKTREE_QUESTION_CODES`: codes that ask the user to decide (carry or leave the project folder's changes, confirm a
/// large repository): a question for them, not a failure.
const WORKTREE_QUESTION_CODES: [&str; 2] = ["WORKTREE_DIRTY_CHOICE", "WORKTREE_LARGE_REPO_CONFIRM"];

/// The worktree tool's coded refusal, `{ok:false, code, error}`, which it answers on a call that went through.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorktreeRefusal {
    pub code: String,
    pub error: String,
    pub question: bool,
}

/// `worktreeRefusal`: `None` for any other result.
pub fn worktree_refusal(text: &str) -> Option<WorktreeRefusal> {
    let body = js_trim(text);
    if !body.starts_with('{') {
        return None;
    }
    let parsed = mixdog_js::json_parse(body).ok()?;
    if !parsed.is_object() || field(&parsed, "ok") != Some(&Value::Bool(false)) {
        return None;
    }
    let code = field(&parsed, "code").and_then(Value::as_str).unwrap_or_default().to_owned();
    let error = field(&parsed, "error").and_then(Value::as_str).map(|error| js_trim(error).to_owned()).unwrap_or_default();
    Some(WorktreeRefusal { question: WORKTREE_QUESTION_CODES.contains(&code.as_str()), code, error })
}

/// The media tool's JSON job outcome: `{ ok, job, status, error, canceled }`.
#[derive(Clone, Debug, PartialEq)]
pub struct MediaOutcome {
    pub ok: bool,
    pub job: String,
    /// The job's own state, normalised (`running`, `completed`, `failed`, `cancelled`, ...), not the call's.
    pub job_status: &'static str,
    pub error: String,
    pub canceled: bool,
}

/// `parseMediaOutcome`.
pub fn parse_media_outcome(text: &str) -> Option<MediaOutcome> {
    let body = js_trim(text);
    if !body.starts_with('{') {
        return None;
    }
    let parsed = mixdog_js::json_parse(body).ok()?;
    if !parsed.is_object() {
        return None;
    }
    Some(MediaOutcome {
        ok: field(&parsed, "ok") != Some(&Value::Bool(false)),
        job: text_or_empty(field(&parsed, "job")),
        job_status: normalize_tool_terminal_status(&text_or_empty(field(&parsed, "status"))),
        error: field(&parsed, "error").and_then(Value::as_str).map(|error| js_trim(error).to_owned()).unwrap_or_default(),
        canceled: field(&parsed, "canceled") == Some(&Value::Bool(true)),
    })
}

/// `mediaResultSummary`: a failed job's error, a cancelled one, or the state a status read inspected.
pub fn media_result_summary(args: &Value, text: &str) -> Option<String> {
    let outcome = parse_media_outcome(text)?;
    if !outcome.ok {
        return Some(if outcome.error.is_empty() { "Failed".to_owned() } else { outcome.error });
    }
    let action = js_to_lowercase(&text_or_empty(field(args, "action")));
    if action == "cancel" && (outcome.canceled || outcome.job_status == "cancelled") {
        return Some("Cancelled".to_owned());
    }
    if action == "status" || action == "cancel" {
        let word = match outcome.job_status {
            "running" => "running",
            "completed" => "done",
            "failed" => "failed",
            "cancelled" => "cancelled",
            _ => return None,
        };
        return Some(format!("Job {word}"));
    }
    None
}
