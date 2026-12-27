//! The single conversion point from the tool-return string convention to a structural kind
//! (`agent/orchestrator/session/result-classification.mjs`).
//!
//! Only the very start of a result counts: a mid-body `Error:` is not an error. Error prefixes are case-insensitive;
//! zero-match prefixes are exact strings from the documented formatters.

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::js_to_lowercase;
use mixdog_js::js_trim_start;

/// Exact zero-result prefixes of the documented tool formatters; `(no dependents)` is the one `code_graph` gave before its
/// `importers` mode was renamed, for results recorded then.
const ZERO_MATCH_PREFIXES: [&str; 12] = [
    "(no matches)",
    "(no files found)",
    "(no symbol matches",
    "(no symbols)",
    "(no references)",
    "(no callers)",
    "(no call sites)",
    "(no imports)",
    "(no importers)",
    "(no dependents)",
    "(no entries match filter)",
    "(no lines in range",
];

const READ_ONLY_NAVIGATION_TOOLS: [&str; 6] = ["find", "glob", "grep", "list", "read", "code_graph"];

static NAVIGATION_MISS: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r#"\b(?:enoent|enotdir)\b|path does not exist|directory does not exist|no such (?:file|path)|not found at this path|file not found\b|symbol "[^"\n]*" not found in "#,
        "i",
    )
});
static ACCESS_DENIED: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"\b(?:eacces|eperm)\b|access is denied|permission denied|operation not permitted", "i"));
static ERROR_PREFIX: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^error(?:\s+\[code\b|\s*:)", "i"));
static BRACKET_ERROR: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\[error", "i"));

/// What a result string says about itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultKind {
    Normal,
    Error,
    ZeroMatch,
}

impl ResultKind {
    /// The word Node uses (`'normal' | 'error' | 'zero-match'`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Error => "error",
            Self::ZeroMatch => "zero-match",
        }
    }
}

/// `isReadOnlyNavigationMiss`: a read-only navigation tool pointing at a path or symbol that is not there.
pub fn is_read_only_navigation_miss(tool_name: &str, result: &str) -> bool {
    if !READ_ONLY_NAVIGATION_TOOLS.contains(&js_to_lowercase(tool_name).as_str()) {
        return false;
    }
    if ACCESS_DENIED.is_match(result) {
        return false;
    }
    NAVIGATION_MISS.is_match(result)
}

/// The kind of a string result (a non-string result is `normal`, which a caller without a string never asks).
pub fn classify_result_kind(result: &str, explicit_success: bool, tool_name: &str) -> ResultKind {
    if explicit_success {
        return ResultKind::Normal;
    }
    if is_read_only_navigation_miss(tool_name, result) {
        return ResultKind::ZeroMatch;
    }
    let trimmed = js_trim_start(result);
    if ERROR_PREFIX.is_match(trimmed) || BRACKET_ERROR.is_match(trimmed) {
        return ResultKind::Error;
    }
    if ZERO_MATCH_PREFIXES.iter().any(|prefix| trimmed.starts_with(prefix)) {
        return ResultKind::ZeroMatch;
    }
    ResultKind::Normal
}
