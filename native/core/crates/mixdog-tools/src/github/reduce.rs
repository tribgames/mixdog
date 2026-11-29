//! What the agent's `github` tool shows the model (`src/runtime/github/tool.mjs`, b6f10295a): the REST response reduced to its
//! decision fields (API-only URLs and node ids dropped, users and nested repositories named by login / full_name), lists as
//! compact rows, issue and pull-request views with a capped body, and every result within the output cap. JavaScript's
//! semantics are kept where the text depends on them: lengths count UTF-16 units, `||` and `&&` read truthiness, a field whose
//! value is `undefined` is left out of the JSON. Every string is parsed text (`mixdog_js::json_parse`'s encoding): a cut inside
//! a surrogate pair keeps the lone surrogate, which `JSON.stringify` writes as its `\udxxx` escape, as Node's slice does.

use std::sync::LazyLock;

use serde_json::Map;
use serde_json::Value;

/// `positiveEnvInt`: `parseInt(value, 10)` when it is finite and above 0, else `fallback`. `parseInt` reads the leading
/// (optionally signed) digits after leading white space; a value past the double range is Infinity, not finite.
pub fn positive_env_int(value: Option<&str>, fallback: usize) -> usize {
    let Some(value) = value else { return fallback };
    let text = mixdog_js::js_trim_start(value);
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text.strip_prefix('+').unwrap_or(text)),
    };
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let number: f64 = match digits[..end].parse() {
        Ok(number) => number,
        Err(_) => return fallback,
    };
    if negative || !number.is_finite() || number <= 0.0 {
        return fallback;
    }
    // `Buffer.byteLength(text) <= max` for any text a usize can measure.
    if number >= usize::MAX as f64 { usize::MAX } else { number as usize }
}

const MIN_CLAMPED_STRING: usize = 200;
const EXCERPT_MAX: usize = 140;
const MAX_VIEW_DEPTH: usize = 4;

pub struct Projected {
    pub data: Value,
    pub cut: bool,
}

const KEPT_URL_KEYS: [&str; 4] = ["html_url", "browser_download_url", "target_url", "details_url"];
const DROPPED_KEYS: [&str; 8] =
    ["url", "node_id", "_links", "gravatar_id", "performed_via_github_app", "author_association", "sub_issues_summary", "issue_dependencies_summary"];
const USER_KEYS: [&str; 11] = ["user", "owner", "assignee", "merged_by", "actor", "triggering_actor", "author", "uploader", "sender", "closed_by", "creator"];
const USER_LIST_KEYS: [&str; 2] = ["assignees", "requested_reviewers"];

fn units(text: &str) -> usize {
    mixdog_js::json_parsed_utf16(text).len()
}

/// `text.slice(0, count)`.
fn head(text: &str, count: usize) -> String {
    let code = mixdog_js::json_parsed_utf16(text);
    mixdog_js::json_parsed_from_utf16(&code[..count.min(code.len())])
}

/// Every string of `value` (keys too) as parsed text, for a value read with a parser that keeps no lone surrogate.
pub fn parsed(value: &Value) -> Value {
    match value {
        Value::String(text) => Value::String(mixdog_js::json_parsed_text(text)),
        Value::Array(items) => Value::Array(items.iter().map(parsed).collect()),
        Value::Object(object) => Value::Object(object.iter().map(|(key, item)| (mixdog_js::json_parsed_text(key), parsed(item))).collect()),
        other => other.clone(),
    }
}

/// `JSON.stringify(value)` of parsed text.
pub fn stringify_value(value: &Value) -> String {
    mixdog_js::json_stringify_indent_parsed(value, 0)
}

/// The JavaScript string parsed text stands for, written as UTF-8 writes it (a lone surrogate as U+FFFD).
pub fn plain_text(text: &str) -> String {
    String::from_utf16_lossy(&mixdog_js::json_parsed_utf16(text))
}

/// JavaScript truthiness of a field (`undefined` is `None`).
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `value || undefined`.
fn or_undefined(value: Option<&Value>) -> Option<Value> {
    truthy(value).then(|| value.cloned()).flatten()
}

/// `value.key` (`value?.key`): only an object has the field.
fn field<'a>(value: Option<&'a Value>, key: &str) -> Option<&'a Value> {
    value?.as_object()?.get(key)
}

/// An object whose `undefined` fields are left out, as `JSON.stringify` writes it.
struct Fields(Map<String, Value>);

impl Fields {
    fn new() -> Self {
        Self(Map::new())
    }

    fn put(mut self, key: &str, value: Option<Value>) -> Self {
        if let Some(value) = value {
            self.0.insert(key.to_owned(), value);
        }
        self
    }

    fn done(self) -> Value {
        Value::Object(self.0)
    }
}

/// `userLogin`.
fn user_login(value: Option<&Value>) -> Option<String> {
    let object = value?.as_object()?;
    let login = object.get("login")?.as_str()?;
    match object.get("type") {
        Some(kind) if truthy(Some(kind)) && kind.as_str() != Some("User") => Some(format!("{login} ({})", mixdog_js::value_to_string(kind))),
        _ => Some(login.to_owned()),
    }
}

/// `userLogin(value)` where its answer is used as a truthy value.
fn truthy_login(value: &Value) -> Option<Value> {
    user_login(Some(value)).filter(|login| !login.is_empty()).map(Value::String)
}

/// `login`.
fn login(value: Option<&Value>) -> Option<Value> {
    user_login(value).map(Value::String).or_else(|| value.filter(|value| value.is_string()).cloned())
}

fn is_nested_repository(key: Option<&str>, parent: Option<&str>) -> bool {
    matches!(key, Some("head_repository" | "repository")) || (key == Some("repo") && matches!(parent, Some("head" | "base")))
}

fn is_empty_reactions(value: &Value) -> bool {
    value.as_object().is_some_and(|reactions| reactions.values().all(|item| item.as_f64().is_none_or(|n| n == 0.0)))
}

/// `reduceGithubData`.
pub fn reduce(value: &Value, key: Option<&str>, parent: Option<&str>) -> Value {
    match value {
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| key.filter(|key| USER_LIST_KEYS.contains(key)).and_then(|_| truthy_login(item)).unwrap_or_else(|| reduce(item, None, key)))
                .collect(),
        ),
        Value::Object(object) => {
            if let Some(login) = key.filter(|key| USER_KEYS.contains(key)).and_then(|_| truthy_login(value)) {
                return login;
            }
            if is_nested_repository(key, parent)
                && let Some(Value::String(name)) = object.get("full_name")
            {
                return Value::String(name.clone());
            }
            let numbered = matches!(object.get("number"), Some(Value::Number(_)));
            let mut reduced = Map::new();
            for name in mixdog_js::js_object_keys(object) {
                let item = &object[name];
                let dropped =
                    DROPPED_KEYS.contains(&name.as_str()) || name.ends_with("node_id") || (name.ends_with("_url") && !KEPT_URL_KEYS.contains(&name.as_str()));
                // Numbered objects (issues, PRs, milestones) are addressed by number; their id is noise.
                if dropped || (name == "id" && numbered) || (name == "reactions" && is_empty_reactions(item)) {
                    continue;
                }
                reduced.insert(name.clone(), reduce(item, Some(name), key));
            }
            Value::Object(reduced)
        }
        other => other.clone(),
    }
}

fn day(value: Option<&Value>) -> Option<Value> {
    value?.as_str().map(|text| Value::String(head(text, 10)))
}

/// `excerpt`: whitespace runs as one space, trimmed, at most 140 units with an ellipsis.
fn excerpt(value: Option<&Value>, cut: &mut bool) -> Option<Value> {
    let body = value?.as_str()?;
    let mut collapsed = String::with_capacity(body.len());
    let mut in_space = false;
    for c in body.chars() {
        if mixdog_js::is_js_space(c) {
            if !in_space {
                collapsed.push(' ');
            }
            in_space = true;
        } else {
            collapsed.push(c);
            in_space = false;
        }
    }
    let text = mixdog_js::js_trim(&collapsed);
    if text.is_empty() {
        return None;
    }
    if units(text) > EXCERPT_MAX {
        *cut = true;
        Some(Value::String(format!("{}…", head(text, EXCERPT_MAX - 1))))
    } else {
        Some(Value::String(text.to_owned()))
    }
}

fn label_names(value: Option<&Value>) -> Option<Value> {
    let names: Vec<Value> = value
        .and_then(Value::as_array)
        .map(|labels| {
            labels
                .iter()
                .filter_map(|label| if label.is_string() { Some(label.clone()) } else { field(Some(label), "name").cloned() })
                .filter(|name| truthy(Some(name)))
                .collect()
        })
        .unwrap_or_default();
    (!names.is_empty()).then_some(Value::Array(names))
}

fn logins(value: Option<&Value>) -> Option<Value> {
    let names: Vec<Value> = value
        .and_then(Value::as_array)
        .map(|list| list.iter().filter_map(|item| login(Some(item))).filter(|name| truthy(Some(name))).collect())
        .unwrap_or_default();
    (!names.is_empty()).then_some(Value::Array(names))
}

fn stamp(value: Option<&Value>) -> Option<Value> {
    value.filter(|value| value.is_string()).cloned()
}

fn repo_name(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::String(name)) => Some(Value::String(name.clone())),
        other => field(other, "full_name").cloned(),
    }
}

/// `a || b`.
fn either<'a>(first: Option<&'a Value>, second: Option<&'a Value>) -> Option<&'a Value> {
    if truthy(first) { first } else { second }
}

/// The number of an issue or pull request a notification's subject URL names.
fn subject_number(subject: Option<&Value>) -> Option<Value> {
    let url = field(subject, "url").filter(|url| truthy(Some(url))).map(mixdog_js::value_to_string).unwrap_or_default();
    let digits = ["/issues/", "/pulls/"].iter().find_map(|kind| {
        let (_, tail) = url.rsplit_once(kind)?;
        (!tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())).then(|| tail.to_owned())
    })?;
    let number: f64 = digits.parse().ok()?;
    (number != 0.0).then(|| serde_json::Number::from_f64(number).map(Value::Number)).flatten()
}

fn failed_step_name(steps: Option<&Value>) -> Option<Value> {
    let items = steps?.as_array()?;
    items
        .iter()
        .find(|step| matches!(field(Some(step), "conclusion").and_then(Value::as_str), Some("failure" | "timed_out" | "cancelled" | "action_required")))
        .and_then(|step| field(Some(step), "name").cloned())
}

fn head_commit_subject(commit: Option<&Value>) -> Option<Value> {
    let message = field(commit, "message")?.as_str()?;
    let first = message.lines().next().unwrap_or("");
    let trimmed = mixdog_js::js_trim(first);
    (!trimmed.is_empty()).then(|| Value::String(trimmed.to_owned()))
}

fn run_jobs_summary_and_notable(jobs: Option<&Value>, total_count: Option<&Value>) -> (Option<Value>, Option<Value>) {
    let Some(items) = jobs.and_then(Value::as_array) else {
        return (None, None);
    };
    let mut counts: Map<String, Value> = Map::new();
    let total = total_count.and_then(Value::as_u64).unwrap_or(items.len() as u64);
    counts.insert("total".to_owned(), Value::from(total));
    let mut notable = Vec::new();
    for job in items {
        let status = field(Some(job), "status").and_then(Value::as_str).unwrap_or("");
        let conclusion = field(Some(job), "conclusion").and_then(Value::as_str).filter(|s| !s.is_empty());
        let bucket = conclusion.unwrap_or(if status.is_empty() { "unknown" } else { status });
        let next = counts.get(bucket).and_then(Value::as_u64).unwrap_or(0) + 1;
        counts.insert(bucket.to_owned(), Value::from(next));
        let ok = status == "completed" && matches!(conclusion, Some("success" | "skipped" | "neutral"));
        if !ok {
            notable.push(
                Fields::new()
                    .put("id", field(Some(job), "id").cloned())
                    .put("name", field(Some(job), "name").cloned())
                    .put("status", field(Some(job), "status").cloned())
                    .put("conclusion", or_undefined(field(Some(job), "conclusion")))
                    .put("failed_step", failed_step_name(field(Some(job), "steps")))
                    .done(),
            );
        }
    }
    let notable_val = (!notable.is_empty()).then_some(Value::Array(notable));
    (Some(Value::Object(counts)), notable_val)
}

fn project_row(action: &str, item: &Value, cut: &mut bool) -> Option<Value> {
    let get = |key: &str| field(Some(item), key);
    let cloned = |key: &str| get(key).cloned();
    Some(match action {
        "issue.list" => Fields::new()
            .put("number", cloned("number"))
            .put("title", cloned("title"))
            .put("state", cloned("state"))
            .put("author", login(get("user")))
            .put("updated", day(get("updated_at")))
            .put("labels", label_names(get("labels")))
            .put("comments", or_undefined(get("comments")))
            .put("excerpt", excerpt(get("body"), cut))
            .done(),
        "issue.comments" | "pr.comments" => Fields::new()
            .put("id", cloned("id"))
            .put("user", login(get("user")))
            .put("created", stamp(get("created_at")))
            .put("body", body_text(get("body")))
            .done(),
        "pr.review_comments" => Fields::new()
            .put("id", cloned("id"))
            .put("user", login(get("user")))
            .put("created", stamp(get("created_at")))
            .put("path", cloned("path"))
            .put("line", either(get("line"), get("original_line")).cloned())
            .put("side", or_undefined(get("side")))
            .put("in_reply_to_id", or_undefined(get("in_reply_to_id")))
            .put("body", body_text(get("body")))
            .done(),
        "pr.list" => Fields::new()
            .put("number", cloned("number"))
            .put("title", cloned("title"))
            .put("state", if truthy(get("merged_at")) { Some(Value::String("merged".into())) } else { cloned("state") })
            .put("draft", or_undefined(get("draft")))
            .put("author", login(get("user")))
            .put("updated", day(get("updated_at")))
            .put("head", field(get("head"), "ref").cloned())
            .put("base", field(get("base"), "ref").cloned())
            .put("labels", label_names(get("labels")))
            .put("excerpt", excerpt(get("body"), cut))
            .done(),
        "pr.files" => {
            if truthy(get("patch")) {
                *cut = true;
            }
            Fields::new()
                .put("path", cloned("filename"))
                .put("status", cloned("status"))
                .put("additions", cloned("additions"))
                .put("deletions", cloned("deletions"))
                .put("previous_path", or_undefined(get("previous_filename")))
                .done()
        }
        "pr.checks" => Fields::new()
            .put("id", cloned("id"))
            .put("name", cloned("name"))
            .put("status", cloned("status"))
            .put("conclusion", or_undefined(get("conclusion")))
            .put("app", field(get("app"), "name").cloned())
            .put("started_at", stamp(get("started_at")))
            .put("completed_at", stamp(get("completed_at")))
            .put("details_url", or_undefined(either(get("details_url"), get("html_url"))))
            .put("title", or_undefined(field(get("output"), "title")))
            .put("summary", excerpt(field(get("output"), "summary"), cut))
            .done(),
        "repo.list" => Fields::new()
            .put("name", cloned("full_name"))
            .put("description", excerpt(get("description"), cut))
            .put(
                "visibility",
                or_undefined(get("visibility")).or_else(|| Some(Value::String(if truthy(get("private")) { "private" } else { "public" }.into()))),
            )
            .put("language", or_undefined(get("language")))
            .put("fork", or_undefined(get("fork")))
            .put("archived", or_undefined(get("archived")))
            .put("updated", day(either(get("pushed_at"), get("updated_at"))))
            .done(),
        "run.list" => Fields::new()
            .put("id", cloned("id"))
            .put("name", either(get("display_title"), get("name")).cloned())
            .put("workflow", cloned("name"))
            .put("status", cloned("status"))
            .put("conclusion", or_undefined(get("conclusion")))
            .put("branch", cloned("head_branch"))
            .put("event", cloned("event"))
            .put("actor", login(get("actor")))
            .put("updated", day(get("updated_at")))
            .done(),
        "run.jobs" => Fields::new()
            .put("id", cloned("id"))
            .put("name", cloned("name"))
            .put("status", cloned("status"))
            .put("conclusion", or_undefined(get("conclusion")))
            .put("started_at", stamp(get("started_at")))
            .put("completed_at", stamp(get("completed_at")))
            .put("failed_step", failed_step_name(get("steps")))
            .done(),
        "run.artifacts" => Fields::new()
            .put("id", cloned("id"))
            .put("name", cloned("name"))
            .put("size_in_bytes", cloned("size_in_bytes"))
            .put("expired", or_undefined(get("expired")))
            .put("created_at", stamp(get("created_at")))
            .put("expires_at", stamp(get("expires_at")))
            .done(),
        "cache.list" => Fields::new()
            .put("id", cloned("id"))
            .put("key", cloned("key"))
            .put("ref", cloned("ref"))
            .put("size_in_bytes", cloned("size_in_bytes"))
            .put("last_accessed_at", stamp(get("last_accessed_at")))
            .put("created_at", stamp(get("created_at")))
            .done(),
        "release.list" => Fields::new()
            .put("id", cloned("id"))
            .put("tag", cloned("tag_name"))
            .put("name", or_undefined(get("name")))
            .put("draft", or_undefined(get("draft")))
            .put("prerelease", or_undefined(get("prerelease")))
            .put("author", login(get("author")))
            .put("published", day(either(get("published_at"), get("created_at"))))
            .done(),
        "notification.list" => Fields::new()
            .put("id", cloned("id"))
            .put("unread", cloned("unread"))
            .put("reason", cloned("reason"))
            .put("type", field(get("subject"), "type").cloned())
            .put("title", field(get("subject"), "title").cloned())
            .put("number", subject_number(get("subject")))
            .put("repo", repo_name(get("repository")))
            .put("updated", day(get("updated_at")))
            .done(),
        "workflow.list" => Fields::new().put("id", cloned("id")).put("name", cloned("name")).put("path", cloned("path")).put("state", cloned("state")).done(),
        _ => return None,
    })
}

/// `projectList`.
pub fn project_list(action: &str, data: &Value) -> Option<Projected> {
    let rows = data.as_array()?;
    let mut probe = false;
    project_row(action, &Value::Null, &mut probe)?;
    let mut cut = false;
    let projected: Vec<Value> = rows.iter().map(|row| project_row(action, row, &mut cut).expect("a list projector")).collect();
    Some(Projected { data: Value::Array(projected), cut })
}

/// `bodyText`: CRLF as LF, trimmed; long bodies are shrunk by `clamp_to_fit` only when the whole result exceeds the cap.
fn body_text(value: Option<&Value>) -> Option<Value> {
    let body = value?.as_str()?.replace("\r\n", "\n");
    let text = mixdog_js::js_trim(&body);
    if text.is_empty() {
        return None;
    }
    Some(Value::String(text.to_owned()))
}

/// `pr.head && { … }`: the value itself when it is falsy.
fn when_truthy(value: Option<&Value>, build: impl FnOnce(Option<&Value>) -> Value) -> Option<Value> {
    if truthy(value) { Some(build(value)) } else { value.cloned() }
}

/// `projectView`.
pub fn project_view(action: &str, data: &Value) -> Option<Projected> {
    data.as_object()?;
    let get = |key: &str| field(Some(data), key);
    let cloned = |key: &str| get(key).cloned();
    let projected = match action {
        "pr.view" => Fields::new()
            .put("number", cloned("number"))
            .put("title", cloned("title"))
            .put("state", cloned("state"))
            .put("draft", cloned("draft"))
            .put("merged", cloned("merged"))
            .put("mergeable", cloned("mergeable"))
            .put("mergeable_state", cloned("mergeable_state"))
            .put("user", login(get("user")))
            .put("labels", label_names(get("labels")))
            .put("assignees", logins(get("assignees")))
            .put("requested_reviewers", logins(get("requested_reviewers")))
            .put(
                "head",
                when_truthy(get("head"), |head| {
                    Fields::new()
                        .put("ref", field(head, "ref").cloned())
                        .put("sha", field(head, "sha").cloned())
                        .put("repo", repo_name(field(head, "repo")))
                        .done()
                }),
            )
            .put("base", when_truthy(get("base"), |base| Fields::new().put("ref", field(base, "ref").cloned()).put("sha", field(base, "sha").cloned()).done()))
            .put("commits", cloned("commits"))
            .put("additions", cloned("additions"))
            .put("deletions", cloned("deletions"))
            .put("changed_files", cloned("changed_files"))
            .put("comments", cloned("comments"))
            .put("review_comments", cloned("review_comments"))
            .put("html_url", cloned("html_url"))
            .put("created_at", stamp(get("created_at")))
            .put("updated_at", stamp(get("updated_at")))
            .put("closed_at", stamp(get("closed_at")))
            .put("merged_at", stamp(get("merged_at")))
            .put("body", body_text(get("body")))
            .done(),
        "issue.view" => Fields::new()
            .put("number", cloned("number"))
            .put("title", cloned("title"))
            .put("state", cloned("state"))
            .put("state_reason", or_undefined(get("state_reason")))
            .put("is_pr", truthy(get("pull_request")).then_some(Value::Bool(true)))
            .put("user", login(get("user")))
            .put("labels", label_names(get("labels")))
            .put("assignees", logins(get("assignees")))
            .put("milestone", field(get("milestone"), "title").cloned())
            .put("comments", cloned("comments"))
            .put("html_url", cloned("html_url"))
            .put("created_at", stamp(get("created_at")))
            .put("updated_at", stamp(get("updated_at")))
            .put("closed_at", stamp(get("closed_at")))
            .put("body", body_text(get("body")))
            .done(),
        "run.view" => {
            let (jobs_summary, jobs) = run_jobs_summary_and_notable(get("jobs"), get("jobs_total_count"));
            Fields::new()
                .put("id", cloned("id"))
                .put("name", cloned("name"))
                .put("display_title", or_undefined(get("display_title")))
                .put("status", cloned("status"))
                .put("conclusion", or_undefined(get("conclusion")))
                .put("event", cloned("event"))
                .put("branch", cloned("head_branch"))
                .put("sha", cloned("head_sha"))
                .put("attempt", cloned("run_attempt"))
                .put("actor", login(get("actor")))
                .put("head_commit", head_commit_subject(get("head_commit")))
                .put("created_at", stamp(get("created_at")))
                .put("updated_at", stamp(get("updated_at")))
                .put("html_url", cloned("html_url"))
                .put("jobs_summary", jobs_summary)
                .put("jobs", jobs)
                .done()
        }
        _ => return None,
    };
    Some(Projected { data: projected, cut: false })
}

fn stringify(value: &Map<String, Value>) -> String {
    stringify_value(&Value::Object(value.clone()))
}

/// `{ ...result, data, ...extra }`.
fn with_data(result: &Map<String, Value>, data: Value, extra: &[(&str, String)]) -> String {
    let mut object = result.clone();
    object.insert("data".to_owned(), data);
    for (key, value) in extra {
        object.insert((*key).to_owned(), Value::String(value.clone()));
    }
    stringify(&object)
}

fn clamp_strings(value: &Value, max: usize) -> Value {
    match value {
        Value::String(text) => {
            let length = units(text);
            Value::String(if length > max { format!("{}… [{} more chars in raw]", head(text, max), length - max) } else { text.clone() })
        }
        Value::Array(items) => Value::Array(items.iter().map(|item| clamp_strings(item, max)).collect()),
        Value::Object(object) => Value::Object(object.iter().map(|(key, item)| (key.clone(), clamp_strings(item, max))).collect()),
        other => other.clone(),
    }
}

fn longest_string(value: &Value) -> usize {
    match value {
        Value::String(text) => units(text),
        Value::Array(items) => items.iter().map(longest_string).max().unwrap_or(0),
        Value::Object(object) => object.values().map(longest_string).max().unwrap_or(0),
        _ => 0,
    }
}

fn bounded_view(value: &Value, count: usize, depth: usize) -> Value {
    match value {
        Value::String(_) => clamp_strings(value, MIN_CLAMPED_STRING),
        Value::Array(_) | Value::Object(_) if depth >= MAX_VIEW_DEPTH => Value::String("[nested data omitted; see raw]".into()),
        Value::Array(items) => {
            let mut shown: Vec<Value> = items.iter().take(count).map(|item| bounded_view(item, count, depth + 1)).collect();
            if items.len() > count {
                shown.push(Value::String(format!("… {} more items in raw", items.len() - count)));
            }
            Value::Array(shown)
        }
        Value::Object(object) => Value::Object(object.iter().map(|(key, item)| (key.clone(), bounded_view(item, count, depth + 1))).collect()),
        other => other.clone(),
    }
}

fn longest_array(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(longest_array).fold(items.len(), usize::max),
        Value::Object(object) => object.values().map(longest_array).max().unwrap_or(0),
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Node: `JSON.stringify(('a'.repeat(199) + '😀').slice(0, 200))` keeps the high surrogate as `\ud83d`, six bytes.
    #[test]
    fn a_cut_inside_a_pair_keeps_the_lone_surrogate_and_counts_its_escape() {
        let text = parsed(&Value::String(format!("{}😀", "a".repeat(199))));
        let clamped = stringify_value(&clamp_strings(&text, 200));
        assert_eq!(clamped, format!("\"{}\\ud83d… [1 more chars in raw]\"", "a".repeat(199)));
        assert_eq!(clamped.len(), 1 + 199 + 6 + "… [1 more chars in raw]".len() + 1);
    }

    /// `positiveEnvInt`: `parseInt(value, 10)` when finite and positive, else the fallback.
    #[test]
    fn the_output_cap_reads_its_variable_as_parse_int_does() {
        let read = |value: Option<&str>| positive_env_int(value, 10 * 1024);
        assert_eq!(read(Some("512")), 512);
        assert_eq!(read(Some("  512bytes")), 512);
        assert_eq!(read(Some("+7")), 7);
        assert_eq!(read(Some("1e3")), 1);
        for fallback in [None, Some(""), Some("0"), Some("-5"), Some("abc"), Some("0x200")] {
            assert_eq!(read(fallback), 10 * 1024, "{fallback:?}");
        }
        assert_eq!(read(Some(&"9".repeat(400))), 10 * 1024, "Infinity is not finite");
    }

    #[test]
    fn run_logs_three_failed_jobs_shows_all_names_and_errors_without_ansi_or_timestamps() {
        let mut raw = String::new();
        for (job, err) in [("test-linux", "linux assert failed"), ("test-macos", "macos link failed"), ("test-windows", "windows path failed")] {
            raw.push_str(&format!("{job}\tUNKNOWN STEP\t\u{feff}2026-11-29T10:00:00.1234567Z starting {job}\n"));
            for i in 0..80 {
                raw.push_str(&format!(
                    "{job}\tRun cargo test\t2026-11-29T10:00:{:02}.0000000Z \u{001b}[32mcompiling crate-{i} with verbose flags\u{001b}[0m\n",
                    i % 60
                ));
            }
            raw.push_str(&format!("{job}\tRun cargo test\t2026-11-29T10:02:00.9999999Z \u{001b}[31m##[error]{err}\u{001b}[0m\n"));
            for i in 0..40 {
                raw.push_str(&format!("{job}\tPost Run\t2026-11-29T10:03:{:02}.0000000Z cleanup line {i}\n", i % 60));
            }
        }
        let mut result = Map::new();
        result.insert("action".into(), Value::String("run.logs".into()));
        result.insert("repo".into(), Value::String("o/n".into()));
        result.insert("raw".into(), Value::String("raw.txt".into()));
        let args = serde_json::json!({"action": "run.logs", "id": 1, "failed": true});
        let capped = cap_run_logs(&result, &raw, &args);
        assert!(fits(&capped));
        let parsed_out: Value = serde_json::from_str(&capped).unwrap();
        let data = parsed_out["data"].as_str().unwrap();
        assert_eq!(parsed_out["shown"], "jobs 3 of 3");
        for expected in
            ["test-linux", "test-macos", "test-windows", "##[error]linux assert failed", "##[error]macos link failed", "##[error]windows path failed"]
        {
            assert!(data.contains(expected), "missing {expected} in:\n{data}");
        }
        assert!(!data.contains('\u{001b}'), "ANSI leaked:\n{data}");
        assert!(!data.contains("2026-11-29T"), "ISO timestamp leaked:\n{data}");
        assert!(!data.contains("UNKNOWN STEP"), "UNKNOWN STEP leaked:\n{data}");
    }

    #[test]
    fn issue_comments_row_has_exact_compact_keys() {
        let rows = parsed(&serde_json::json!([{
            "id": 77,
            "html_url": "https://github.com/o/n/issues/1#issuecomment-77",
            "user": {"login": "octo", "type": "User"},
            "created_at": "2026-11-29T01:02:03Z",
            "updated_at": "2026-11-29T01:02:03Z",
            "pin": null,
            "minimized": false,
            "body": "hello world"
        }]));
        let projected = project_list("issue.comments", &rows).unwrap();
        let row = projected.data[0].as_object().unwrap();
        let mut keys: Vec<&str> = row.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, vec!["body", "created", "id", "user"]);
        assert_eq!(row["id"], 77);
        assert_eq!(row["user"], "octo");
        assert_eq!(row["created"], "2026-11-29T01:02:03Z");
        assert_eq!(row["body"], "hello world");
    }

    #[test]
    fn issue_view_marks_pull_requests_with_is_pr() {
        let pr_issue = parsed(&serde_json::json!({
            "number": 10,
            "title": "PR via issue endpoint",
            "state": "open",
            "pull_request": {"url": "https://api.github.com/repos/o/n/pulls/10"}
        }));
        let projected_pr = project_view("issue.view", &pr_issue).unwrap();
        assert_eq!(projected_pr.data["is_pr"], true);

        let plain_issue = parsed(&serde_json::json!({
            "number": 11,
            "title": "Regular issue",
            "state": "open"
        }));
        let projected_plain = project_view("issue.view", &plain_issue).unwrap();
        assert!(projected_plain.data.get("is_pr").is_none());
    }
}

/// `GITHUB_OUTPUT_MAX_BYTES` (`shared/tool-output-limit.mjs`): `positiveEnvInt('MIXDOG_GITHUB_OUTPUT_MAX_BYTES', 10 * 1024)`,
/// read once as Node reads it when the module loads.
pub fn output_max_bytes() -> usize {
    static MAX: LazyLock<usize> = LazyLock::new(|| positive_env_int(std::env::var("MIXDOG_GITHUB_OUTPUT_MAX_BYTES").ok().as_deref(), 10 * 1024));
    *MAX
}
/// `Buffer.byteLength(text) <= GITHUB_OUTPUT_MAX_BYTES`; `text` is JSON, whose lone surrogates are escapes.
pub fn fits(text: &str) -> bool {
    text.len() <= output_max_bytes()
}
/// `clampToFit`: the largest uniform string length that fits; long bodies shrink before structure.
fn clamp_to_fit(build: impl Fn(Value) -> String, data: &Value, result: &Map<String, Value>) -> String {
    let (mut lo, mut hi) = (MIN_CLAMPED_STRING, MIN_CLAMPED_STRING.max(longest_string(data)));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&build(clamp_strings(data, mid))) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let text = build(clamp_strings(data, lo));
    if fits(&text) { text } else { structural_view(result, data) }
}
/// `structuralView`: the largest per-array item count whose structural view fits; the minimal form only points at raw.
fn structural_view(result: &Map<String, Value>, data: &Value) -> String {
    let build = |count: usize| {
        with_data(
            result,
            bounded_view(data, count, 0),
            &[
                ("shown", format!("structural view: first {count} items of each nested list, strings cut to {MIN_CLAMPED_STRING} chars")),
                ("omitted", "remaining list items, long text and deeply nested fields are in raw; read them there".into()),
            ],
        )
    };
    if !fits(&build(0)) {
        let mut minimal = Map::new();
        minimal.insert("shown".into(), Value::String("no data fits the output limit".into()));
        minimal.insert("omitted".into(), Value::String("the whole result is in raw; read it there".into()));
        if let Some(raw) = result.get("raw") {
            minimal.insert("raw".into(), raw.clone());
        }
        return stringify(&minimal);
    }
    let (mut lo, mut hi) = (0, longest_array(data));
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&build(mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    build(lo)
}
/// `capRecords`: long bodies shrink first so the page overview stays complete; only then are trailing records left to raw.
fn cap_records(result: &Map<String, Value>, data: &[Value]) -> String {
    let total = data.len();
    let build = |records: Value, count: usize| {
        let extra = if count < total {
            vec![
                ("shown", format!("records 1-{count} of {total} on this page")),
                ("omitted", format!("records {}-{total} of this page are in raw; read them there before changing page or limit", count + 1)),
            ]
        } else {
            Vec::new()
        };
        with_data(result, records, &extra)
    };
    let (mut lo, mut hi) = (1, total);
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&build(clamp_strings(&Value::Array(data[..mid].to_vec()), MIN_CLAMPED_STRING), mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    let shown = Value::Array(data[..lo.min(total)].to_vec());
    clamp_to_fit(|records| build(records, lo), &shown, result)
}
/// `capText`: the tail of a log, from a line start, with the line range stated.
fn cap_text(result: &Map<String, Value>, text: &str, args: &Value) -> String {
    let code = mixdog_js::json_parsed_utf16(text);
    let newline = u16::from(b'\n');
    let total = code.iter().filter(|unit| **unit == newline).count() + 1;
    let refetch = args.get("action").and_then(Value::as_str) == Some("run.logs") && !truthy(args.get("failed"));
    let build = |start: usize| {
        let first = code[..start].iter().filter(|unit| **unit == newline).count() + 1;
        with_data(
            result,
            Value::String(mixdog_js::json_parsed_from_utf16(&code[start..])),
            &[
                ("shown", format!("lines {first}-{total} of {total}")),
                ("omitted", format!("lines before {first} are in raw{}", if refetch { "; failed:true refetches only failed jobs" } else { "" })),
            ],
        )
    };
    let (mut lo, mut hi) = (0, code.len());
    while lo < hi {
        let mid = (lo + hi) / 2;
        if fits(&build(mid)) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    let mut start = lo;
    let line_start = (start > 0 && code[start - 1] != newline).then(|| code[start..].iter().position(|unit| *unit == newline).map(|at| start + at)).flatten();
    match line_start {
        Some(at) if at + 1 < code.len() => start = at + 1,
        _ if code.get(start).is_some_and(|unit| (0xdc00..=0xdfff).contains(unit)) => start += 1,
        _ => {}
    }
    build(start)
}
/// `capGithubResult`.
pub fn cap_result(result: &Map<String, Value>, args: &Value) -> String {
    match result.get("data") {
        Some(Value::String(text)) => cap_text(result, text, args),
        Some(Value::Array(rows)) => cap_records(result, rows),
        data => {
            let data = data.cloned().unwrap_or(Value::Null);
            clamp_to_fit(|value| with_data(result, value, &[]), &data, result)
        }
    }
}

struct LogLine {
    step: Option<String>,
    text: String,
}

struct LogJob {
    name: Option<String>,
    lines: Vec<LogLine>,
}

fn strip_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

fn strip_ansi(text: &str) -> String {
    let bytes = text.as_bytes();
    if !bytes.contains(&0x1b) {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut seg_start = 0;
    while i < bytes.len() {
        if bytes[i] != 0x1b {
            i += 1;
            continue;
        }
        out.push_str(&text[seg_start..i]);
        i += 1;
        if i >= bytes.len() {
            seg_start = i;
            break;
        }
        match bytes[i] {
            b'[' => {
                i += 1;
                while i < bytes.len() && (0x20..=0x3f).contains(&bytes[i]) {
                    i += 1;
                }
                if i < bytes.len() && (0x40..=0x7e).contains(&bytes[i]) {
                    i += 1;
                }
            }
            b']' => {
                i += 1;
                while i < bytes.len() {
                    if bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if bytes[i] == 0x1b && bytes.get(i + 1) == Some(&b'\\') {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            }
            b if (0x40..=0x7e).contains(&b) => {
                i += 1;
            }
            _ => {}
        }
        seg_start = i;
    }
    if seg_start < text.len() {
        out.push_str(&text[seg_start..]);
    }
    out
}

/// Strips a leading ISO-8601 timestamp (`2026-11-29T12:34:56.1234567Z `) when present.
fn strip_iso_timestamp(text: &str) -> (&str, bool) {
    let b = text.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
        || !b[0..4].iter().all(u8::is_ascii_digit)
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || !b[8..10].iter().all(u8::is_ascii_digit)
        || !b[11..13].iter().all(u8::is_ascii_digit)
        || !b[14..16].iter().all(u8::is_ascii_digit)
        || !b[17..19].iter().all(u8::is_ascii_digit)
    {
        return (text, false);
    }
    let mut i = 19;
    if b.get(i) == Some(&b'.') {
        let start = i + 1;
        i = start;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
        if i == start {
            return (text, false);
        }
    }
    match b.get(i) {
        Some(&b'Z') => i += 1,
        Some(&b'+' | &b'-')
            if b.len() >= i + 6 && b[i + 1..i + 3].iter().all(u8::is_ascii_digit) && b[i + 3] == b':' && b[i + 4..i + 6].iter().all(u8::is_ascii_digit) =>
        {
            i += 6;
        }
        _ => return (text, false),
    }
    if b.get(i) == Some(&b' ') {
        i += 1;
    }
    (&text[i..], true)
}

fn parse_run_logs(raw: &str) -> Vec<LogJob> {
    let trimmed = raw.strip_suffix('\n').unwrap_or(raw);
    let trimmed = trimmed.strip_suffix('\r').unwrap_or(trimmed);
    let mut jobs: Vec<LogJob> = Vec::new();
    let mut in_section_header = false;
    for raw_line in trimmed.split('\n') {
        let line = strip_bom(raw_line.strip_suffix('\r').unwrap_or(raw_line));
        if let Some(inner) = line.strip_prefix("=== job: ").and_then(|s| s.strip_suffix(" ===")) {
            jobs.push(LogJob { name: Some(inner.to_owned()), lines: Vec::new() });
            in_section_header = true;
            continue;
        }
        if !in_section_header {
            let mut parts = line.splitn(3, '\t');
            if let (Some(job_name), Some(step_raw), Some(rest)) = (parts.next(), parts.next(), parts.next())
                && !job_name.is_empty()
            {
                let rest_clean = strip_ansi(strip_bom(rest));
                let (body, had_ts) = strip_iso_timestamp(&rest_clean);
                if had_ts || step_raw == "UNKNOWN STEP" {
                    let step_clean = strip_ansi(step_raw);
                    let step = (!step_clean.is_empty() && step_clean != "UNKNOWN STEP").then_some(step_clean);
                    let log_line = LogLine { step, text: body.to_owned() };
                    if let Some(existing) = jobs.iter_mut().find(|j| j.name.as_deref() == Some(job_name)) {
                        existing.lines.push(log_line);
                    } else {
                        jobs.push(LogJob { name: Some(job_name.to_owned()), lines: vec![log_line] });
                    }
                    continue;
                }
            }
        }
        let clean = strip_ansi(line);
        let (body, _) = strip_iso_timestamp(&clean);
        if jobs.is_empty() {
            jobs.push(LogJob { name: None, lines: Vec::new() });
        }
        jobs.last_mut().expect("at least one job").lines.push(LogLine { step: None, text: body.to_owned() });
    }
    jobs
}

fn render_job_full(job: &LogJob) -> String {
    let mut out = String::new();
    if let Some(name) = &job.name {
        out.push_str("=== ");
        out.push_str(name);
        out.push_str(" ===\n");
    }
    let mut last_step: Option<&str> = None;
    for (idx, line) in job.lines.iter().enumerate() {
        if let Some(step) = line.step.as_deref()
            && last_step != Some(step)
        {
            out.push_str("-- ");
            out.push_str(step);
            out.push_str(" --\n");
            last_step = Some(step);
        }
        out.push_str(&line.text);
        if idx + 1 < job.lines.len() {
            out.push('\n');
        }
    }
    out
}

/// Cleans `run.logs` output: prints each job and step header once, and strips BOM, ANSI escapes, ISO timestamps and `UNKNOWN STEP`.
pub fn format_run_logs(raw: &str) -> String {
    let jobs = parse_run_logs(raw);
    jobs.iter().map(render_job_full).collect::<Vec<_>>().join("\n\n")
}

fn is_primary_error_line(text: &str) -> bool {
    text.contains("##[error]")
        || text.contains("panicked")
        || text.contains("FAIL ")
        || text.contains("FAIL:")
        || text.contains("FAILED")
        || text.starts_with("FAIL")
}

fn is_secondary_error_line(text: &str) -> bool {
    text.contains("error[E") || text.contains("error:") || text.contains("Error:") || text.contains("ERROR:") || text.contains("fatal:")
}

fn truncate_str_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let ellipsis = "…";
    let cap = max_bytes.saturating_sub(ellipsis.len());
    let mut end = cap.min(text.len());
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{ellipsis}", &text[..end])
}

fn render_job_budgeted(job: &LogJob, budget: usize) -> (String, usize, usize) {
    let total = job.lines.len();
    let full = render_job_full(job);
    if full.len() <= budget {
        return (full, total, total);
    }
    let header = match &job.name {
        Some(name) => format!("=== {name} ===\n"),
        None => String::new(),
    };
    if budget <= header.len() {
        return (truncate_str_bytes(header.trim_end_matches('\n'), budget), 0, total);
    }
    let rem = budget - header.len();
    let mut selected = vec![false; total];
    let mut used = 0usize;
    let error_budget = (rem * 60) / 100;

    let mut primary: Vec<usize> = Vec::new();
    let mut secondary: Vec<usize> = Vec::new();
    for (idx, line) in job.lines.iter().enumerate() {
        if is_primary_error_line(&line.text) {
            primary.push(idx);
        } else if is_secondary_error_line(&line.text) {
            secondary.push(idx);
        }
    }

    // Always try to keep at least the first primary error hit even if its line is long.
    if let Some(&first_err) = primary.first() {
        selected[first_err] = true;
        used = used.saturating_add(job.lines[first_err].text.len().min(rem) + 1);
    }
    for &hit in &primary {
        let lo = hit.saturating_sub(1);
        let hi = (hit + 2).min(total.saturating_sub(1));
        for (slot, line) in selected[lo..=hi].iter_mut().zip(&job.lines[lo..=hi]) {
            if *slot {
                continue;
            }
            let cost = line.text.len() + 1;
            if used + cost <= error_budget {
                *slot = true;
                used += cost;
            }
        }
    }
    for &hit in &secondary {
        let lo = hit.saturating_sub(1);
        let hi = (hit + 2).min(total.saturating_sub(1));
        for (slot, line) in selected[lo..=hi].iter_mut().zip(&job.lines[lo..=hi]) {
            if *slot {
                continue;
            }
            let cost = line.text.len() + 1;
            if used + cost <= error_budget {
                *slot = true;
                used += cost;
            }
        }
    }
    for idx in (0..total).rev() {
        if selected[idx] {
            continue;
        }
        let cost = job.lines[idx].text.len() + 1;
        if used + cost <= rem {
            selected[idx] = true;
            used += cost;
        } else {
            break;
        }
    }

    let mut out = header;
    let mut kept = 0usize;
    let mut prev: Option<usize> = None;
    let mut last_step: Option<&str> = None;
    for (idx, line) in job.lines.iter().enumerate() {
        if !selected[idx] {
            continue;
        }
        if let Some(p) = prev
            && idx > p + 1
        {
            let marker = format!("... ({} lines omitted) ...\n", idx - p - 1);
            if out.len() + marker.len() < budget {
                out.push_str(&marker);
            }
        }
        if let Some(step) = line.step.as_deref()
            && last_step != Some(step)
        {
            let step_hdr = format!("-- {step} --\n");
            if out.len() + step_hdr.len() < budget {
                out.push_str(&step_hdr);
                last_step = Some(step);
            }
        }
        let remaining = budget.saturating_sub(out.len());
        if remaining == 0 {
            break;
        }
        let piece = if line.text.len() <= remaining { line.text.as_str().to_owned() } else { truncate_str_bytes(&line.text, remaining) };
        out.push_str(&piece);
        if out.len() < budget {
            out.push('\n');
        }
        kept += 1;
        prev = Some(idx);
    }
    if out.ends_with('\n') {
        out.pop();
    }
    (out, kept, total)
}

/// Caps `run.logs` with per-job error windows and tails, reporting `jobs X of Y` for multi-job logs.
pub fn cap_run_logs(result: &Map<String, Value>, raw: &str, args: &Value) -> String {
    let jobs = parse_run_logs(raw);
    if jobs.is_empty() {
        return with_data(result, Value::String(String::new()), &[]);
    }
    let total_jobs = jobs.len();
    let refetch = !truthy(args.get("failed")) && args.get("job").is_none();
    let render = |max_jobs: usize, per_job_budget: usize| {
        let mut rendered = Vec::with_capacity(max_jobs);
        let mut kept_lines = 0usize;
        let mut total_lines = 0usize;
        for job in jobs.iter().take(max_jobs) {
            let (text, kept, total) = render_job_budgeted(job, per_job_budget);
            kept_lines += kept;
            total_lines += total;
            rendered.push(text);
        }
        let joined = rendered.join("\n\n");
        let shown = if total_jobs > 1 { format!("jobs {max_jobs} of {total_jobs}") } else { format!("lines {kept_lines} of {total_lines}") };
        let mut omitted = if max_jobs < total_jobs {
            "remaining jobs and omitted log lines are in raw; pass job:<id> for one job's log".to_owned()
        } else {
            "earlier or middle log lines are in raw".to_owned()
        };
        if refetch {
            omitted.push_str("; failed:true refetches only failed jobs");
        }
        with_data(result, Value::String(mixdog_js::json_parsed_text(&joined)), &[("shown", shown), ("omitted", omitted)])
    };

    let min_per_job = 160usize;
    let max_jobs = if fits(&render(total_jobs, min_per_job)) {
        total_jobs
    } else {
        let (mut lo, mut hi) = (1usize, total_jobs);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            if fits(&render(mid, min_per_job)) {
                lo = mid;
            } else {
                hi = mid - 1;
            }
        }
        lo
    };

    let (mut lo, mut hi) = (0usize, output_max_bytes());
    while lo < hi {
        let mid = (lo + hi).div_ceil(2);
        if fits(&render(max_jobs, mid)) {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    render(max_jobs, lo)
}
