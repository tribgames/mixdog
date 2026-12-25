//! Node's text rules for control rows persisted as user messages
//! (`shared/tool-execution-contract.mjs` `isInternalTranscriptDisplayText`,
//! `isTranscriptCancelledStatusText` and what they call, with
//! `task-notification-envelope.mjs` `parseTaskNotification`), ported rule for rule.

use std::collections::HashMap;
use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use serde_json::Value;

fn re(pattern: &str, flags: &str) -> JsRegex {
    JsRegex::new_static(pattern, flags)
}

static NOTIFICATION_FIELD: LazyLock<JsRegex> = LazyLock::new(|| re(r"^<([\w-]+)>([^<]*)<\/\1>$", "gm"));
/// A summary that only names the task, its outcome left to the other fields.
static SHELL_NAMED: LazyLock<JsRegex> = LazyLock::new(|| re(r#"^Shell task "([\s\S]*)"$"#, ""));
static ROW_NAMED: LazyLock<JsRegex> = LazyLock::new(|| re(r#"^((Agent|Tool call) "([^"]*)")( \([\s\S]*\))?$"#, ""));
static SURFACE_TASK: LazyLock<JsRegex> = LazyLock::new(|| re(r"^(\S+) task ", ""));
static BRACKETED_SHELL_STATUS: LazyLock<JsRegex> =
    LazyLock::new(|| re(r"^\[status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled|error|timeout|done|success)\]", "im"));
static BRACKETED_TASK_ID: LazyLock<JsRegex> = LazyLock::new(|| re(r"^\[task_id:\s*\S+\]", "im"));
static BACKGROUND_HEAD: LazyLock<JsRegex> = LazyLock::new(|| re(r"^background task\b", "i"));
static TASK_ID_LINE: LazyLock<JsRegex> = LazyLock::new(|| re(r"^task_id:\s*\S+", "im"));
static STATUS_LINE: LazyLock<JsRegex> = LazyLock::new(|| re(r"^status:\s*(?:running|pending|queued|completed|failed|cancelled|canceled)\b", "im"));
static DESCRIPTOR_LINE: LazyLock<JsRegex> =
    LazyLock::new(|| re(r"^(?:surface|operation|type|target|role|agent|preset|model|effort|fast|notification):\s*", "im"));
static ASYNC_HEADER: LazyLock<JsRegex> = LazyLock::new(|| re(r"^Async .+ finished\.", "i"));
static CONTEXT: LazyLock<JsRegex> = LazyLock::new(|| re(r"^<(?:system-reminder|skill|memory-context|mcp-instructions|available-deferred-tools|event)\b", "i"));
static SYNTHETIC: LazyLock<JsRegex> = LazyLock::new(|| {
    re(
        r"^(?:\[mixdog-runtime\]|A previous model worked on this task and produced the compacted handoff summary below\b|Re-attached after compaction\b|Reference files:\s)",
        "i",
    )
});
static USER_INTERRUPT: LazyLock<JsRegex> = LazyLock::new(|| re(r"^\[request interrupted by user(?: for tool use)?\]$", "i"));
static CANCELLED_STATUS: LazyLock<JsRegex> = LazyLock::new(|| re(r"^\[request interrupted(?: by process restart)?\]$", "i"));
static RESULT_MARK: LazyLock<JsRegex> = LazyLock::new(|| re(r"\bResult:\s*(?:\r?\n|$)", "i"));
static LOOSE_RESULT_SPLIT: LazyLock<JsRegex> = LazyLock::new(|| re(r"\r?\n(?:[ \t]*\r?\n)?Result:[ \t]*\r?\n", "i"));

/// `value.split(/\r?\n/)`.
pub fn split_lines(value: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = value;
    while let Some(at) = rest.find('\n') {
        let piece = &rest[..at];
        out.push(piece.strip_suffix('\r').unwrap_or(piece));
        rest = &rest[at + 1..];
    }
    out.push(rest);
    out
}

/// The outer fields of a `<task-notification>` envelope.
pub struct TaskNotification {
    pub task_id: String,
    pub tag: String,
    pub surface: String,
    pub status: String,
    pub summary: String,
    pub result: String,
    pub error: String,
}

/// `namedTask`: the whole sentence of a summary that only names the task, and the tag of an agent named by it.
/// `tag`: the tag field, written where the name in the summary cannot be read back.
fn named_task(id: &str, tag: &str, status: &str, exit: &str, summary: &str) -> Option<(String, String)> {
    let outcome = if status == "cancelled" { "was cancelled" } else { status };
    if !tag.is_empty()
        && let Some(detail) = summary.strip_prefix(&format!("Agent \"{tag}\""))
        && (detail.is_empty() || (detail.starts_with(" (") && detail.ends_with(')')))
    {
        return Some((format!("Agent \"{tag}\" {outcome}{detail}"), tag.to_owned()));
    }
    if let Some(shell) = SHELL_NAMED.captures(summary) {
        let exit = if !exit.is_empty() {
            exit
        } else if status == "completed" {
            "0"
        } else {
            "n/a"
        };
        let label = shell.get(1).filter(|label| !label.is_empty()).map_or(String::new(), |label| format!(": {label}"));
        return Some((format!("Shell task {outcome} (exit {exit}){label}"), String::new()));
    }
    let row = ROW_NAMED.captures(summary)?;
    let name = row.get(3).unwrap_or_default();
    let tag = if row.get(2) == Some("Agent") && name != id { name } else { "" };
    Some((format!("{} {outcome}{}", row.get(1).unwrap_or_default(), row.get(4).unwrap_or_default()), tag.to_owned()))
}

/// The parts of a `<task-notification>` envelope: its outer fields, the result between them, and the lines that are neither.
pub(crate) struct Envelope {
    fields: HashMap<String, String>,
    pub(crate) result: String,
    pub(crate) loose: Vec<String>,
}

impl Envelope {
    pub(crate) fn field(&self, name: &str) -> &str {
        self.fields.get(name).map_or("", String::as_str)
    }
}

/// Only the outer fields are read; a result may itself hold tags.
pub(crate) fn envelope(text: &str) -> Option<Envelope> {
    const OPEN: &str = "<task-notification>\n";
    const CLOSE: &str = "\n</task-notification>";
    let value = js_trim(text);
    if !value.starts_with(OPEN) || !value.ends_with(CLOSE) {
        return None;
    }
    let mut fields_text = if value.len() >= OPEN.len() + CLOSE.len() { value[OPEN.len()..value.len() - CLOSE.len()].to_owned() } else { String::new() };
    let mut result = String::new();
    if let Some(start) = fields_text.find("\n<result>\n") {
        let end = fields_text.rfind("\n</result>")?;
        if end < start {
            return None;
        }
        let body_start = start + "\n<result>\n".len();
        result = if end > body_start { fields_text[body_start..end].to_owned() } else { String::new() };
        fields_text = format!("{}{}", &fields_text[..start], &fields_text[end + "\n</result>".len()..]);
    }
    let mut fields: HashMap<String, String> = HashMap::new();
    for caps in NOTIFICATION_FIELD.captures_iter(&fields_text) {
        let decoded = caps.get(2).unwrap_or_default().replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
        fields.insert(caps.get(1).unwrap_or_default().to_owned(), decoded);
    }
    let loose =
        NOTIFICATION_FIELD.replace_all_with(&fields_text, |_| String::new()).split('\n').filter(|line| !line.trim().is_empty()).map(str::to_owned).collect();
    Some(Envelope { fields, result, loose })
}

/// `parseTaskNotification`: a completion's envelope.
pub fn parse_task_notification(text: &str) -> Option<TaskNotification> {
    let envelope = envelope(text)?;
    let field = |name: &str| envelope.field(name).to_owned();
    let status = field("status");
    let summary = field("summary");
    if field("task-id").is_empty() || !matches!(status.as_str(), "completed" | "failed" | "cancelled") || summary.is_empty() {
        return None;
    }
    let surface = if summary.starts_with("Agent \"") {
        "agent".to_owned()
    } else if summary.starts_with("Shell task ") {
        "shell".to_owned()
    } else {
        SURFACE_TASK.captures(&summary).and_then(|c| c.get(1)).unwrap_or("tool").to_owned()
    };
    let (summary, named_tag) = named_task(&field("task-id"), &field("tag"), &status, &field("exit-code"), &summary).unwrap_or((summary, String::new()));
    let tag = Some(field("tag")).filter(|tag| !tag.is_empty()).unwrap_or(named_tag);
    Some(TaskNotification { task_id: field("task-id"), tag, surface, status, summary, result: envelope.result.clone(), error: field("error") })
}

/// What follows the element `<name>` that opens `text`, its line's end included.
fn after_element<'a>(text: &'a str, name: &str) -> Option<&'a str> {
    let inner = text.strip_prefix(&format!("<{name}>"))?;
    let close = format!("</{name}>\n");
    Some(&inner[inner.find(&close)? + close.len()..])
}

fn element(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>\n", value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;"))
}

/// The characters of its command a shell completion names its task by.
const SHELL_NAME_CHARS: usize = 60;

/// What a shell completion's `<summary>` names: the command's start, which tells apart tasks that ran together. The status
/// and the exit are their own fields; the readers put the card's sentence together ([`parse_task_notification`]).
pub fn shell_task_name(command: &str) -> String {
    let flat = mixdog_js::js_words(command).collect::<Vec<_>>().join(" ");
    let short = mixdog_js::slice_utf16(&flat, SHELL_NAME_CHARS);
    let more = if short.len() < flat.len() { "…" } else { "" };
    format!("Shell task \"{short}{more}\"")
}

const RESULT: &str = "<result>\n";

/// A shell completion as its card shows it: the note `text` the model reads with the facts of `card`, which travel beside it
/// and never reach the model (`summary`: the whole sentence with the command, `exitCode`, `outputFile`, `lead`: the exit and
/// duration line that opens the result). `None` for any other text.
pub fn completion_card_text(text: &str, card: &Value) -> Option<String> {
    let field = |name: &str| card.get(name).and_then(Value::as_str).filter(|value| !value.is_empty());
    let summary = field("summary")?;
    let (head, rest) = js_trim(text).split_once("</status>\n")?;
    if !head.starts_with("<task-notification>\n") {
        return None;
    }
    let rest = after_element(after_element(rest, "exit-code").unwrap_or(rest), "summary")?;
    let rest = after_element(rest, "output-file").unwrap_or(rest);
    let mut out = format!("{head}</status>\n");
    for (name, value) in [("exit-code", field("exitCode")), ("summary", Some(summary)), ("output-file", field("outputFile"))] {
        if let Some(value) = value {
            out.push_str(&element(name, value));
        }
    }
    let Some(lead) = field("lead") else { return Some(out + rest) };
    match rest.split_once(RESULT) {
        Some((notes, body)) => {
            // A long run's duration opens the note's result; the lead says it.
            let duration = lead.rfind("duration: ").map_or("", |at| &lead[at..]);
            let body = body.strip_prefix(duration).and_then(|body| body.strip_prefix('\n')).filter(|_| !duration.is_empty()).unwrap_or(body);
            out.push_str(&format!("{notes}{RESULT}{lead}\n{body}"));
        }
        None => {
            let (notes, end) = rest.split_at(rest.find("<error>").or_else(|| rest.find("</task-notification>"))?);
            out.push_str(&format!("{notes}{RESULT}{lead}\n</result>\n{end}"));
        }
    }
    Some(out)
}

pub(crate) static SHELL_SENTENCE: LazyLock<JsRegex> = LazyLock::new(|| re(r"^Shell task (?:was )?\w+ \(exit (-?\d+|n/a)\)(?:: ([\s\S]*))?$", ""));

/// The notes the model read for `shown`, the text of a completion's card ([`completion_card_text`]) or of a batch of them. A
/// text no shell completion's card shows stays as it is.
pub fn completion_notes(shown: &str) -> String {
    const CLOSE: &str = "</task-notification>";
    let mut notes = Vec::new();
    let mut rest = shown;
    loop {
        let end = rest.find("</task-notification>\n<task-notification>\n").map(|at| at + CLOSE.len());
        let one = end.map_or(rest, |end| &rest[..end]);
        notes.push(completion_note(one).unwrap_or_else(|| one.to_owned()));
        let Some(end) = end else { return notes.join("\n") };
        rest = &rest[end + 1..];
    }
}

fn completion_note(shown: &str) -> Option<String> {
    let (head, rest) = js_trim(shown).split_once("</status>\n")?;
    let status = head.strip_prefix("<task-notification>\n")?.rsplit_once("<status>")?.1;
    let rest = after_element(rest, "exit-code").unwrap_or(rest);
    let after = after_element(rest, "summary")?;
    let sentence = rest.strip_prefix("<summary>")?.split_once("</summary>")?.0.replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&");
    let sentence = SHELL_SENTENCE.captures(&sentence)?;
    let exit = sentence.get(1).unwrap_or_default();
    let mut out = format!("{head}</status>\n");
    if !matches!((status, exit), ("completed", "0") | ("failed" | "cancelled", "n/a")) {
        out.push_str(&element("exit-code", exit));
    }
    out.push_str(&element("summary", &shell_task_name(sentence.get(2).unwrap_or_default())));
    let own = after_element(after, "output-file").unwrap_or(after);
    let Some((notes, body)) = own.split_once(RESULT) else { return Some(out + after) };
    let (lead, body) = body.split_once('\n').filter(|(lead, _)| lead.starts_with("exit code: ") || lead.starts_with("duration: ")).unwrap_or(("", body));
    // The model reads the time of a run of a minute or more, which alone is written in minutes.
    let long = lead.rfind("duration: ").map(|at| &lead[at..]).filter(|time| time.contains("m "));
    if body.starts_with("</result>") || body.starts_with("(no new output)\n</result>") {
        out.push_str(&after[..after.len() - own.len()]);
    }
    out.push_str(notes);
    match (long, body.strip_prefix("</result>\n")) {
        (None, Some(end)) => out.push_str(end),
        (long, _) => out.push_str(&format!("{RESULT}{}{body}", long.map(|time| format!("{time}\n")).unwrap_or_default())),
    }
    Some(out)
}

static START_NOTE: LazyLock<JsRegex> = LazyLock::new(|| {
    re(
        r"^(?:started in the background|moved to background (?:at timeout|on new user input) after \d+s|moved to background after (?:the \d+s hold|\d+s because a notification arrived \(delivered to you now\)))$",
        "",
    )
});
const STILL_RUNNING: &str = "; still running. Its result is delivered automatically when it finishes.";
pub(crate) const NOT_AN_ERROR: &str = " — still running, not an error";

/// `shownTaskStart`: a start note as its card shows it, with the sentences the model's text leaves out. `None` for any other
/// text, a command's own output among them.
pub fn shown_task_start(text: &str) -> Option<String> {
    let (head, body) = text.split_once("\n\n").map_or((text, None), |(head, body)| (head, Some(body)));
    let mut lines: Vec<String> = head.split('\n').map(str::to_owned).collect();
    let told = if head.starts_with("agent task: ") {
        "notification: completion will be delivered automatically."
    } else if lines[0] == "agent message queued" {
        "notification: completion of the turn that takes this message will be delivered automatically."
    } else {
        ""
    };
    let mut body = body.map(str::to_owned);
    if !told.is_empty() {
        let at = lines.iter().position(|line| line == "notification: on completion")?;
        told.clone_into(&mut lines[at]);
    } else {
        if lines[0] != "background task" || !lines.iter().any(|line| line == "status: running") {
            return None;
        }
        if let Some(line) = lines.iter_mut().find(|line| START_NOTE.is_match(line)) {
            line.push_str(STILL_RUNNING);
            if let Some(body) = body.as_mut().filter(|body| body.starts_with("[progress] ")) {
                let end = body.find('\n').unwrap_or(body.len());
                if !body[..end].ends_with(NOT_AN_ERROR) {
                    body.insert_str(end, NOT_AN_ERROR);
                }
            }
        } else {
            let body = body.as_mut().filter(|_| lines.iter().any(|line| line == "surface: tool"))?;
            let end = body.find('\n').unwrap_or(body.len());
            if !START_NOTE.is_match(&body[..end]) {
                return None;
            }
            body.insert_str(end, STILL_RUNNING);
        }
    }
    let head = lines.join("\n");
    Some(body.map_or(head.clone(), |body| format!("{head}\n\n{body}")))
}

/// A shell result cut at the block that opens with `head`: what stands before it, the block's lines, and what follows them.
pub(crate) fn task_block<'a>(text: &'a str, head: &str) -> Option<(&'a str, Vec<&'a str>, &'a str)> {
    let at = text.match_indices(head).map(|(at, _)| at).find(|at| *at == 0 || text[..*at].ends_with('\n'))?;
    let (before, block) = text.split_at(at);
    let (lines, rest) = block.split_at(block.find("\n\n").unwrap_or(block.len()));
    Some((before, lines.split('\n').collect(), rest))
}

/// The result that started shell task `id` as its card shows it: with the facts of `card`, which travel beside it and never
/// reach the model (`label`: the command, `started`), and the sentences the model's text leaves out. `None`: it names no such
/// task.
pub fn task_start_card_text(text: &str, id: &str, card: &Value) -> Option<String> {
    let (before, mut lines, rest) = task_block(text, &format!("background task\ntask_id: {id}\n"))?;
    let status = lines.iter().position(|line| line.starts_with("status: "))?;
    let field = |name: &str| card.get(name).and_then(Value::as_str).filter(|value| !value.is_empty()).map(|value| format!("{name}: {value}"));
    let (label, started) = (field("label"), field("started").filter(|_| !lines.iter().any(|line| line.starts_with("started: "))));
    if let Some(started) = &started {
        lines.insert(status + 1, started);
    }
    if let Some(label) = &label {
        lines.insert(status, label);
    }
    let block = lines.join("\n") + rest;
    Some(format!("{before}{}", shown_task_start(&block).unwrap_or(block)))
}

/// The text the model read for `shown`, a start card's text ([`task_start_card_text`]).
pub fn task_start_note(shown: &str) -> String {
    let Some((before, lines, rest)) = task_block(shown, "background task\ntask_id: ") else { return shown.to_owned() };
    // The model reads the start time of a task that has already ended.
    let ended = lines.iter().any(|line| line.starts_with("finished: "));
    let lines: Vec<&str> = lines
        .into_iter()
        .filter(|line| !line.starts_with("label: ") && (ended || !line.starts_with("started: ")))
        .map(|line| line.strip_suffix(STILL_RUNNING).filter(|note| START_NOTE.is_match(note)).unwrap_or(line))
        .collect();
    let (progress, after) =
        rest.split_at(rest.strip_prefix("\n\n[progress] ").map_or(0, |body| rest.len() - body.len() + body.find('\n').unwrap_or(body.len())));
    format!("{before}{}{}{after}", lines.join("\n"), progress.strip_suffix(NOT_AN_ERROR).unwrap_or(progress))
}

fn is_bracketed_shell_notification_envelope(value: &str) -> bool {
    let value = js_trim(value);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some_and(|n| n.surface == "shell") {
        return true;
    }
    BRACKETED_TASK_ID.is_match(value) && BRACKETED_SHELL_STATUS.is_match(value)
}

/// `isInternalRuntimeNotificationText(text)`.
pub fn is_internal_runtime_notification_text(text: &str) -> bool {
    let value = js_trim(text);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some() || is_bracketed_shell_notification_envelope(value) {
        return true;
    }
    TASK_ID_LINE.is_match(value) && STATUS_LINE.is_match(value) && (BACKGROUND_HEAD.is_match(value) || DESCRIPTOR_LINE.is_match(value))
}

/// `completionWrapperQuotedLines`: the non-empty lines after the `Result:` separator of an
/// async-completion preamble.
fn completion_wrapper_quoted_lines(text: &str) -> Option<Vec<&str>> {
    let value = js_trim(text);
    let at = value.find("\n\nResult:\n")?;
    let preamble = js_trim(&value[..at]);
    if preamble.is_empty() || !ASYNC_HEADER.is_match(preamble) {
        return None;
    }
    let lines: Vec<&str> = split_lines(&value[at + "\n\nResult:\n".len()..]).into_iter().filter(|line| !line.is_empty()).collect();
    (!lines.is_empty()).then_some(lines)
}

fn is_model_visible_tool_completion_wrapper(text: &str) -> bool {
    let value = js_trim(text);
    if value.is_empty() {
        return false;
    }
    if parse_task_notification(value).is_some() {
        return true;
    }
    let Some(lines) = completion_wrapper_quoted_lines(value) else {
        return false;
    };
    if !lines.iter().all(|line| line.starts_with("> ")) {
        return false;
    }
    let unquoted: Vec<&str> = lines.iter().map(|line| &line[2..]).collect();
    is_internal_runtime_notification_text(&unquoted.join("\n"))
}

fn is_likely_tool_completion_wrapper(text: &str) -> bool {
    let Some(lines) = completion_wrapper_quoted_lines(text) else {
        return false;
    };
    let quoted = lines.iter().filter(|line| line.starts_with("> ")).count();
    quoted as f64 / lines.len() as f64 >= 0.8
}

/// `isInternalTranscriptDisplayText(text)` with the lenient wrapper guess (restore's use).
pub fn is_internal_transcript_display_text(text: &str) -> bool {
    let value = js_trim(text);
    if value.is_empty() {
        return false;
    }
    if CONTEXT.is_match(value)
        || SYNTHETIC.is_match(value)
        || USER_INTERRUPT.is_match(value)
        || is_internal_runtime_notification_text(value)
        || is_model_visible_tool_completion_wrapper(value)
        || is_likely_tool_completion_wrapper(value)
    {
        return true;
    }
    if ASYNC_HEADER.is_match(value) && !RESULT_MARK.is_match(value) {
        return true;
    }
    let Some(split) = LOOSE_RESULT_SPLIT.find(value) else {
        return false;
    };
    if !ASYNC_HEADER.is_match(js_trim(&value[..split.start])) {
        return false;
    }
    let body: Vec<&str> = split_lines(&value[split.end..])
        .into_iter()
        .map(|line| match line.strip_prefix('>') {
            Some(rest) => match rest.chars().next() {
                Some(c) if mixdog_js::is_js_space(c) => &rest[c.len_utf8()..],
                _ => rest,
            },
            None => line,
        })
        .collect();
    is_internal_runtime_notification_text(js_trim(&body.join("\n")))
}

/// Whether the text is the marker a restart or crash recovery leaves where it cut a turn: shown as interrupted, not as a
/// cancel the user asked for.
pub fn is_process_restart_status_text(text: &str) -> bool {
    js_trim(text).eq_ignore_ascii_case("[request interrupted by process restart]")
}

/// `isTranscriptCancelledStatusText(text)`.
pub fn is_transcript_cancelled_status_text(text: &str) -> bool {
    CANCELLED_STATUS.is_match(js_trim(text))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A summary that only names the task reads as the sentence older envelopes stored, which read as they did.
    #[test]
    fn a_named_task_reads_as_the_whole_sentence() {
        for (status, exit, stored, summary, tag, surface) in [
            ("completed", "", "Shell task \"npm test\"", "Shell task completed (exit 0): npm test", "", "shell"),
            ("completed", "2", "Shell task \"echo \"a\"\"", "Shell task completed (exit 2): echo \"a\"", "", "shell"),
            ("completed", "n/a", "Shell task \"\"", "Shell task completed (exit n/a)", "", "shell"),
            ("failed", "", "Shell task \"sleep 9\"", "Shell task failed (exit n/a): sleep 9", "", "shell"),
            ("cancelled", "137", "Shell task \"sleep 9\"", "Shell task was cancelled (exit 137): sleep 9", "", "shell"),
            ("completed", "", "Agent \"rev\"", "Agent \"rev\" completed", "rev", "agent"),
            ("cancelled", "", "Agent \"t1\" (closed)", "Agent \"t1\" was cancelled (closed)", "", "agent"),
            ("failed", "", "Tool call \"media\"", "Tool call \"media\" failed", "", "tool"),
            ("completed", "0", "Shell task completed (exit 0): npm test", "Shell task completed (exit 0): npm test", "", "shell"),
            ("completed", "", "Agent \"rev\" completed", "Agent \"rev\" completed", "", "agent"),
        ] {
            let exit = if exit.is_empty() { String::new() } else { format!("<exit-code>{exit}</exit-code>\n") };
            let text =
                format!("<task-notification>\n<task-id>t1</task-id>\n<status>{status}</status>\n{exit}<summary>{stored}</summary>\n</task-notification>");
            let parsed = parse_task_notification(&text).expect(stored);
            assert_eq!((parsed.summary.as_str(), parsed.tag.as_str(), parsed.surface.as_str()), (summary, tag, surface), "{stored}");
        }
    }

    /// A tag the summary cannot carry exactly comes back from its own field, with the same sentence.
    #[test]
    fn a_tag_that_holds_a_quote_comes_back_exactly() {
        for (tag, detail) in [("a\"b", ""), ("a\" (b", " (closed)"), ("t1", "")] {
            let text = format!(
                "<task-notification>\n<task-id>t1</task-id>\n<tag>{tag}</tag>\n<status>cancelled</status>\n<summary>Agent \"{tag}\"{detail}</summary>\n</task-notification>"
            );
            let parsed = parse_task_notification(&text).expect(tag);
            assert_eq!((parsed.tag.as_str(), parsed.summary.as_str()), (tag, format!("Agent \"{tag}\" was cancelled{detail}").as_str()));
        }
    }

    /// Start notes show what they showed before the model's text was shortened; output that reads like one stays as it is.
    #[test]
    fn a_start_note_shows_its_whole_sentences() {
        let short = "background task\ntask_id: t1\nstatus: running\nlogs: L\nmoved to background after the 60s hold\n\n[progress] 1 KB\n\n[stdout]\nstarted in the background";
        let whole = "background task\ntask_id: t1\nstatus: running\nlogs: L\nmoved to background after the 60s hold; still running. Its result is delivered automatically when it finishes.\n\n[progress] 1 KB — still running, not an error\n\n[stdout]\nstarted in the background";
        assert_eq!(shown_task_start(short).as_deref(), Some(whole));
        let tool = "background task\ntask_id: t1\nsurface: tool\ntool: media\nstatus: running\n\nstarted in the background\n\nUnder way.";
        assert_eq!(
            shown_task_start(tool).as_deref(),
            Some(
                "background task\ntask_id: t1\nsurface: tool\ntool: media\nstatus: running\n\nstarted in the background; still running. Its result is delivered automatically when it finishes.\n\nUnder way."
            )
        );
        assert_eq!(
            shown_task_start("agent task: t9\nstatus: running\nnotification: on completion").as_deref(),
            Some("agent task: t9\nstatus: running\nnotification: completion will be delivered automatically.")
        );
        for same in ["started in the background", whole, "background task\ntask_id: t1\nstatus: completed\n\nstarted in the background"] {
            assert!(shown_task_start(same).is_none(), "{same}");
        }
    }
}
