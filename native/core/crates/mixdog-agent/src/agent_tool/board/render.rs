//! What a settled job tells its owner: the `<task-notification>` envelope and the job body it carries.

use super::*;

fn escape_field(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn field(name: &str, value: &str) -> String {
    format!("<{name}>{}</{name}>", escape_field(value))
}

/// `renderAgentCompletionEnvelope`.
pub fn render_agent_completion(task_id: &str, tag: &str, status: &str, result: &str, error: &str, detail: &str) -> String {
    let who = if tag.is_empty() { task_id } else { tag };
    // The summary names the agent; a name it cannot be read back from has its own field.
    let tag = if tag.contains('"') || tag == task_id { tag } else { "" };
    render_completion(task_id, tag, status, &format!("Agent \"{who}\""), result, error, detail)
}

/// The `<task-notification>` of a finished row whose summary names it as `subject`; the outcome is the status field's, and the
/// readers put the card's sentence together (`parse_task_notification`).
fn render_completion(task_id: &str, tag: &str, status: &str, subject: &str, result: &str, error: &str, detail: &str) -> String {
    let detail = if detail.is_empty() { String::new() } else { format!(" ({detail})") };
    let mut lines = vec!["<task-notification>".to_owned(), field("task-id", task_id)];
    if !tag.is_empty() {
        lines.push(field("tag", tag));
    }
    lines.push(field("status", status));
    lines.push(field("summary", &format!("{subject}{detail}")));
    if !result.is_empty() {
        lines.push(format!("<result>\n{result}\n</result>"));
    }
    if status == "failed" && !error.is_empty() {
        lines.push(field("error", error));
    }
    lines.push("</task-notification>".to_owned());
    lines.join("\n")
}

/// `resultTextForTask`.
pub(super) fn body_of(task: &Record) -> String {
    if let Some(text) = task.result_text.as_deref().filter(|t| !t.is_empty()) {
        return text.to_owned();
    }
    match &task.result {
        Some(TaskResult::Content(content)) => content.clone(),
        Some(TaskResult::Json(value)) => task
            .render
            .as_ref()
            .map(|render| render(value))
            .filter(|rendered| !rendered.is_empty())
            .unwrap_or_else(|| serde_json::to_string_pretty(value).unwrap_or_default()),
        None => String::new(),
    }
}

/// The authored body of an agent task (`content` on a JSON result, else `body_of`).
fn authored_agent_body(task: &Record) -> String {
    let authored = task.result.as_ref().filter(|result| matches!(result, TaskResult::Json(_))).and_then(TaskResult::content).map(str::to_owned);
    authored.unwrap_or_else(|| body_of(task))
}

pub(super) fn has_cancel_output(kind: JobKind, task: &Record) -> bool {
    match kind {
        JobKind::ToolCall => !body_of(task).is_empty(),
        JobKind::Agent => !authored_agent_body(task).is_empty(),
    }
}

/// `renderBackgroundTaskNotification` for the board's surface. A tool call's reads as that tool's call, with its result.
pub(super) fn notification_of(kind: JobKind, task: &Record) -> String {
    if kind == JobKind::ToolCall {
        let error = task.error.as_deref().unwrap_or_default();
        let detail = if task.status == "cancelled" { error } else { "" };
        return render_completion(&task.task_id, "", &task.status, &format!("Tool call \"{}\"", task.operation), &body_of(task), error, detail);
    }
    // An agent's authored `content` is the notification's body; the renderer serves views only.
    let body = authored_agent_body(task);
    let appendix = task.appendix.as_ref().map(|f| f(task.meta.session_id.as_deref())).unwrap_or_default();
    let result = if appendix.is_empty() { body } else { [body, appendix].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n\n") };
    let tag = task.meta.tag.clone().filter(|t| !t.is_empty()).or_else(|| task.label.clone()).unwrap_or_default();
    let error = task.error.as_deref().unwrap_or_default();
    let detail = if task.status == "cancelled" {
        error.to_owned()
    } else if let Some(prior) = task.meta.continues_task_id.as_deref().filter(|s| !s.is_empty()) {
        format!("auto-resumed after failed task {prior}")
    } else {
        String::new()
    };
    render_agent_completion(&task.task_id, &tag, &task.status, &result, error, &detail)
}

#[cfg(test)]
mod tests {
    use super::render_agent_completion;

    #[test]
    fn a_tag_is_read_back_exactly_as_it_was_given() {
        for tag in ["rev", "a\"b", "a\" (b", "t1"] {
            let note = render_agent_completion("t1", tag, "completed", "done", "", "");
            assert_eq!(mixdog_protocol::text_class::parse_task_notification(&note).expect("a notification").tag, tag, "{note}");
        }
        assert!(!render_agent_completion("t1", "rev", "completed", "done", "", "").contains("<tag>"));
    }
}
