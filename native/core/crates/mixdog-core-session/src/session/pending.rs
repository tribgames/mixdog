//! Queued input as the run's steering drain hands it over (`ask-turn-steering-drain.mjs`,
//! the TUI's `drainPendingSteering`): every entry, steered or queued, one input of its own.

use mixdog_core_api::ids::QueuedId;
use serde_json::Value;

use super::completions;
use super::run::SteerInput;
use super::run::SteerMode;

/// The provider and model a turn runs on.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Route {
    pub provider: String,
    pub model: String,
}

impl Route {
    /// The route `header` stands on.
    pub(crate) fn of(header: &serde_json::Map<String, Value>) -> Self {
        let named = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        Self { provider: named("provider"), model: named("model") }
    }

    /// The pick `header` holds for the next turn; what it does not name stays the header's.
    pub(crate) fn picked(header: &serde_json::Map<String, Value>) -> Option<Self> {
        let pick = header.get("pendingRoute")?.as_object()?;
        let named = |key: &str| pick.get(key).and_then(Value::as_str).filter(|name| !name.is_empty()).map(str::to_owned);
        Some(Self { model: named("model")?, provider: named("provider").unwrap_or_else(|| Self::of(header).provider) })
    }
}

/// Where the core keeps the route a message waits for when the route of the turn running at its acceptance does not take it: on
/// the `turn/start` params the handle passes the actor (whatever a caller put there is replaced), and on the queue entry.
pub(crate) const WAITS_KEY: &str = "waitsForRoute";

pub(crate) fn record_wait(value: &mut Value, route: Option<&Route>) {
    if let Some(object) = value.as_object_mut() {
        object.shift_remove(WAITS_KEY);
        if let Some(Route { provider, model }) = route {
            object.insert(WAITS_KEY.into(), serde_json::json!({ "provider": provider, "model": model }));
        }
    }
}

pub(crate) fn waited_route(value: &Value) -> Option<Route> {
    value.get(WAITS_KEY)?.as_object().map(Route::of)
}

/// Delivery ids for a queued entry: any preserved ids from a durable dispatch intent, else its submission/queue id.
pub(crate) fn delivery_ids_of(qid: QueuedId, entry: &Value) -> Vec<QueuedId> {
    super::control::dispatch_delivery_ids(entry).unwrap_or_else(|| vec![submission_of(qid, entry)])
}

/// A steered entry as the host drain hands it over, alone and unmerged.
pub(crate) fn steered(qid: QueuedId, entry: &Value) -> SteerInput {
    SteerInput {
        queued_ids: delivery_ids_of(qid, entry),
        content: entry.get("message").cloned().unwrap_or(Value::Null),
        text: entry.get("text").and_then(Value::as_str).map(str::to_owned),
        mode: SteerMode::Prompt,
        execution: None,
        submitted_at: entry.get("submittedAt").and_then(Value::as_i64),
        message_id: entry.get("messageId").and_then(Value::as_str).map(str::to_owned),
        originals_missing: super::staged_originals::lost_in_entry(entry),
        transcript_meta: row_meta(entry),
        redelivery: super::control::is_delivery_uncertain(entry),
    }
}

/// The drain as the TUI's `drainPendingSteering` hands it over (`steering.mjs:204`): every
/// accepted entry is its own input, in queue order, a task notification carrying its
/// execution. Entries that carry no content are left out.
pub(crate) fn groups(entries: &[(QueuedId, Value)]) -> Vec<SteerInput> {
    let mut out = Vec::new();
    for (id, entry) in entries {
        let Some(merged) = normalize(entry).and_then(without_trailing_newlines) else {
            continue;
        };
        let queued_ids = delivery_ids_of(id.clone(), entry);
        out.push(if completions::is_notification(entry) {
            let meta = completions::card_meta(meta_of(entry).cloned(), std::slice::from_ref(entry));
            input(queued_ids, merged, SteerMode::TaskNotification, completions::execution(entry), 0, meta, false)
        } else {
            input(
                queued_ids,
                merged,
                SteerMode::Prompt,
                None,
                super::staged_originals::lost_in_entry(entry),
                row_meta(entry),
                super::control::is_delivery_uncertain(entry),
            )
        });
    }
    out
}

/// `STALE_USER_INJECTION_TTL_MS` (`pending-message-entry.mjs`).
const STALE_USER_INJECTION_TTL_MS: i64 = 30 * 60 * 1000;

/// `PENDING_PROCESS_START_MS`: when this process began owning sessions, read once from the first session's clock
/// (no entry of this process is queued before its first session exists).
pub(crate) fn owner_started_ms(now: i64) -> i64 {
    static STARTED: std::sync::OnceLock<i64> = std::sync::OnceLock::new();
    *STARTED.get_or_init(|| now)
}

/// `isStaleUserInjection`: an entry that is no completion, queued before this owner started and more than thirty
/// minutes ago.
fn is_stale_user_injection(entry: &Value, now: i64, owner_started: i64) -> bool {
    if entry.get("notificationKind").and_then(Value::as_str) == Some(completions::KIND) {
        return false;
    }
    let enqueued_at = entry.get("enqueuedAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
    if enqueued_at <= 0 || enqueued_at >= owner_started {
        return false;
    }
    now - enqueued_at > STALE_USER_INJECTION_TTL_MS
}

/// `lateDeliveryText`: the text under a header naming how long it waited; blank text is left as it is.
pub(crate) fn late_delivery_text(text: &str, enqueued_at: i64, now: i64) -> String {
    if mixdog_js::js_trim(text).is_empty() {
        return text.to_owned();
    }
    // `Math.round` of a positive quotient.
    let round = |num: i64, den: i64| ((num as f64 / den as f64) + 0.5).floor() as i64;
    let minutes = round(now - enqueued_at, 60_000).max(1);
    let age = if minutes >= 120 { format!("~{}h", round(minutes, 60)) } else { format!("~{minutes}m") };
    format!("[late delivery: queued {age} ago, before the current session owner started]\n{text}")
}

/// The entry as it is delivered (`hydratePendingMessages`): a stale user entry's string `message` carries the
/// late-delivery header instead of being dropped; structured content and completions are delivered as they are.
pub(crate) fn late_delivery(entry: &Value, now: i64, owner_started: i64) -> Value {
    let mut out = entry.clone();
    if !is_stale_user_injection(entry, now, owner_started) {
        return out;
    }
    if let Some(message) = entry.get("message").and_then(Value::as_str) {
        let enqueued_at = entry.get("enqueuedAt").and_then(Value::as_f64).unwrap_or(0.0) as i64;
        out["message"] = Value::String(late_delivery_text(message, enqueued_at, now));
    }
    out
}

/// `entry.transcriptMeta` when it is an object (`steeringEntryMetadata`, `steering.mjs:33`).
fn meta_of(entry: &Value) -> Option<&Value> {
    entry.get("transcriptMeta").filter(|meta| meta.is_object())
}

/// The id a delivered row names its entry by: the client's submission (`options.clientSubmissionId`, Node's `submissionIds`),
/// else the queue id.
fn submission_of(qid: QueuedId, entry: &Value) -> QueuedId {
    client_submission(entry).map_or(qid, QueuedId::from)
}

/// The `transcriptMeta` a steered prompt's row is stored with: the entry's own, plus the client submission it was sent with
/// as `clientSubmissionId` (as a turn-start row has it), so the row shows under the id the client holds. A notification, or
/// an entry that names no submission, keeps its own meta.
pub(crate) fn steered_meta(entry: &Value) -> Option<Value> {
    let mut meta = meta_of(entry).cloned();
    if let Some(submission) = client_submission(entry).filter(|_| super::control::is_user_prompt_entry(entry)) {
        let fields = meta.get_or_insert_with(|| Value::Object(Default::default())).as_object_mut().expect("an object");
        // The submission the entry was sent with wins over one its `transcriptMeta` already names.
        fields.insert("clientSubmissionId".into(), Value::String(submission.to_owned()));
    }
    // Whether a person typed it is the entry's own fact, never one its `transcriptMeta` claims.
    if let Some(fields) = meta.as_mut().and_then(Value::as_object_mut) {
        fields.shift_remove(mixdog_agent::message_row::TYPED);
    }
    if typed_entry(entry) {
        let fields = meta.get_or_insert_with(|| Value::Object(Default::default())).as_object_mut().expect("an object");
        fields.insert(mixdog_agent::message_row::TYPED.into(), Value::Bool(true));
    }
    meta
}

/// The `transcriptMeta` a steered prompt's row is stored with ([`steered_meta`]) and the stored attachments its prompt
/// names, which the row of a turn it starts records too: a later call forwards them by the names the model was shown.
fn row_meta(entry: &Value) -> Option<Value> {
    let mut meta = steered_meta(entry);
    let attachments = super::transcript::entry_attachments(entry);
    if !attachments.is_empty() {
        meta.get_or_insert_with(|| Value::Object(Default::default()))["attachments"] = Value::Array(attachments);
    }
    meta
}

/// A queued prompt a person typed, as its admission recorded on the entry (`typed`).
pub(crate) fn typed_entry(entry: &Value) -> bool {
    entry.get(mixdog_agent::message_row::TYPED) == Some(&Value::Bool(true))
}

/// Records on a prompt's row that a person typed it (`meta.transcript.typed`): the model projection reads that, never the
/// row's text, to tell the user's words from the runtime's.
pub(crate) fn record_typed(body: &mut Value) {
    body["meta"]["transcript"][mixdog_agent::message_row::TYPED] = Value::Bool(true);
}

/// The client submission an entry was sent with (`options.clientSubmissionId`), as the queue entry publishes it.
fn client_submission(entry: &Value) -> Option<&str> {
    entry.pointer("/options/clientSubmissionId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

/// The `transcriptMeta` of the steering inputs [`groups`] makes of `entries`, in the same order:
/// each entry's as its row is stored with, whether a person typed it included. An entry without one is absent.
pub(crate) fn group_metas(entries: &[(QueuedId, Value)]) -> Vec<Value> {
    entries.iter().filter(|(_, entry)| normalize(entry).is_some()).filter_map(|(_, entry)| steered_meta(entry)).collect()
}

fn input(
    queued_ids: Vec<QueuedId>,
    merged: Normalized,
    mode: SteerMode,
    execution: Option<Value>,
    originals_missing: u32,
    transcript_meta: Option<Value>,
    redelivery: bool,
) -> SteerInput {
    SteerInput {
        queued_ids,
        content: merged.content,
        text: Some(merged.text),
        mode,
        execution,
        submitted_at: None,
        message_id: None,
        originals_missing,
        transcript_meta,
        redelivery,
    }
}

pub(crate) struct Normalized {
    pub content: Value,
    pub text: String,
}

/// The names and aliases of the registered slash commands (`SLASH_COMMANDS`, `tui/app/slash-commands.mjs`).
const SLASH_TOKENS: &[&str] = &[
    "clear",
    "new",
    "project",
    "projects",
    "compact",
    "btw",
    "goal",
    "autoclear",
    "resume",
    "context",
    "shells",
    "stop",
    "fork",
    "inherit",
    "usage",
    "model",
    "websearch",
    "workflow",
    "outputstyle",
    "output-style",
    "style",
    "theme",
    "agents",
    "effort",
    "fast",
    "mcp",
    "skills",
    "memory",
    "plugins",
    "providers",
    "settings",
    "setting",
    "config",
    "profile",
    "update",
    "doctor",
    "quit",
    "exit",
    "q",
];

/// `isSlashQueuedEntry` (`queue-helpers.mjs`): the entry is not marked `skipSlashCommands` (JS truthiness) and its
/// text (`content ?? text`, a queued prompt's `message` here) begins with `/` and a registered command or alias
/// (`recognisedSlashToken`: `/^\s*\/(\S+)/`, lower-cased).
pub(crate) fn is_slash_entry(entry: &Value) -> bool {
    let skipped = match entry.get("skipSlashCommands") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    };
    if skipped {
        return false;
    }
    let content = ["content", "message", "text"].iter().find_map(|key| entry.get(*key).filter(|value| !value.is_null())).cloned().unwrap_or(Value::Null);
    recognised_slash_token(&content_text(&content)).is_some()
}

/// `recognisedSlashToken`: the lower-cased first token when it names a registered command or alias.
pub(crate) fn recognised_slash_token(text: &str) -> Option<String> {
    let rest = mixdog_js::js_trim_start(text).strip_prefix('/')?;
    let token = mixdog_js::js_to_lowercase(rest.split(mixdog_js::is_js_space).next().unwrap_or_default());
    (!token.is_empty() && SLASH_TOKENS.contains(&token.as_str())).then_some(token)
}

/// `promptContentText`.
pub(crate) fn content_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(parts) => parts
            .iter()
            .map(|part| match part {
                Value::String(text) => text.clone(),
                _ => match part.get("type").and_then(Value::as_str) {
                    Some("image") => "[Image]".to_owned(),
                    Some("file") => "[File]".to_owned(),
                    _ => part.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
                },
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        Value::Null => String::new(),
        Value::Object(_) => "[object Object]".to_owned(),
        other => other.to_string(),
    }
}

/// `normalizePendingMessageEntry`. A queued turn's prompt is its `message`, a string or an
/// array of parts (Node keeps parts under `content`).
pub(crate) fn normalize(entry: &Value) -> Option<Normalized> {
    let content = match (entry.get("content"), entry.get("message"), entry.get("text")) {
        (Some(content), _, _) => content.clone(),
        (None, Some(message @ (Value::String(_) | Value::Array(_))), _) => message.clone(),
        (None, _, Some(text @ Value::String(_))) => text.clone(),
        _ => return None,
    };
    let own_text = entry.get("text").and_then(Value::as_str);
    let text = match own_text {
        Some(text) => mixdog_js::js_trim(text).to_owned(),
        None => mixdog_js::js_trim(&content_text(&content)).to_owned(),
    };
    match content {
        Value::Array(parts) => (!parts.is_empty()).then(|| Normalized { content: Value::Array(parts), text }),
        Value::String(raw) => {
            let value = mixdog_js::js_trim(&raw).to_owned();
            if value.is_empty() {
                return None;
            }
            let text = if text.is_empty() { value.clone() } else { text };
            Some(Normalized { content: Value::String(value), text })
        }
        other => {
            let fallback = mixdog_js::js_trim(&content_text(&other)).to_owned();
            if fallback.is_empty() {
                return None;
            }
            let text = if text.is_empty() { fallback.clone() } else { text };
            Some(Normalized { content: Value::String(fallback), text })
        }
    }
}

/// `mergeNormalizedContentEntries(normalized, promptContentText)` over the one entry a drained input holds: string
/// content is delivered as it is, empty content not at all, its display text falling back to the content and blank
/// when only whitespace; a parts array goes without its trailing newline parts, a blank display text falling back to
/// the content's text.
fn without_trailing_newlines(normalized: Normalized) -> Option<Normalized> {
    let mut parts = match normalized.content {
        Value::Array(parts) => parts,
        Value::String(content) => {
            if content.is_empty() {
                return None;
            }
            let shown = if normalized.text.is_empty() { content.clone() } else { normalized.text };
            let text = if mixdog_js::js_trim(&shown).is_empty() { String::new() } else { shown };
            return Some(Normalized { content: Value::String(content), text });
        }
        content => return Some(Normalized { content, text: normalized.text }),
    };
    let shown = if normalized.text.is_empty() { content_text(&Value::Array(parts.clone())) } else { normalized.text };
    let newline = serde_json::json!({ "type": "text", "text": "\n" });
    while parts.last() == Some(&newline) {
        parts.pop();
    }
    let content = Value::Array(parts);
    let text = if mixdog_js::js_trim(&shown).is_empty() { content_text(&content) } else { shown };
    Some(Normalized { content, text })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn id(text: &str) -> QueuedId {
        QueuedId::from(text)
    }

    /// `pending-task-notification-mode.test.mjs` "a drain batch groups by mode: prompts merge
    /// into one turn, each notification stands alone".
    #[test]
    fn a_drain_batch_groups_by_mode() {
        let shell = json!({ "surface": "shell", "id": "job_recovery_1", "status": "failed", "resultType": "shell_task_result" });
        let agent = json!({ "surface": "agent", "id": "task_2", "status": "completed", "resultType": "agent_task_result" });
        let entries = [
            (id("u1"), json!({ "message": "먼저 이것", "enqueuedAt": 10 })),
            (id("n1"), json!({ "message": "Async shell task job_recovery_1 (failed, exit n/a) finished.", "mode": "task-notification", "execution": shell })),
            (id("u2"), json!({ "message": "그리고 저것", "enqueuedAt": 30 })),
            (
                id("n2"),
                json!({ "message": "Async agent task task_2 (completed) finished.\n\nResult:\n> done", "mode": "task-notification", "execution": agent }),
            ),
        ];
        let groups = groups(&entries);
        assert_eq!(groups.len(), 4);
        assert_eq!(groups[0].mode, SteerMode::Prompt);
        assert_eq!(groups[0].content, json!("먼저 이것"));
        assert_eq!(groups[0].queued_ids, [id("u1")]);
        assert_eq!(groups[1].mode, SteerMode::TaskNotification);
        assert_eq!(groups[1].execution, Some(shell));
        assert_eq!(groups[1].queued_ids, [id("n1")]);
        assert_eq!(groups[2].content, json!("그리고 저것"));
        assert_eq!(groups[2].queued_ids, [id("u2")]);
        assert_eq!(groups[3].execution, Some(agent));
    }

    /// Each entry is its own input; structured content stays one parts array, a blank entry
    /// is left out.
    #[test]
    fn structured_prompts_are_one_input_each() {
        let image = json!({ "type": "image", "data": "AA==", "mimeType": "image/png" });
        let entries = [
            (id("u1"), json!({ "message": "  look  " })),
            (id("u2"), json!({ "message": [{ "type": "text", "text": "at this" }, image] })),
            (id("u3"), json!({ "message": "   " })),
        ];
        let [first, second] = groups(&entries).try_into().expect("two inputs");
        assert_eq!(first.content, json!("look"));
        assert_eq!(first.queued_ids, [id("u1")]);
        assert_eq!(second.content, json!([{ "type": "text", "text": "at this" }, image]));
        assert_eq!(second.text.as_deref(), Some("at this\n[Image]"));
        assert_eq!(second.queued_ids, [id("u2")]);
        assert!(groups(&[(id("u4"), json!({ "message": " \n" }))]).is_empty());
    }

    /// `mergeNormalizedContentEntries` drops an entry whose string content is empty.
    #[test]
    fn an_empty_string_content_is_no_input() {
        assert!(without_trailing_newlines(Normalized { content: json!(""), text: "shown".into() }).is_none());
    }

    /// `mergeNormalizedContentEntries` over string content: an empty display text is the content's, one only of whitespace
    /// is blank.
    #[test]
    fn a_string_contents_display_text_falls_back_to_it_and_blanks_whitespace() {
        let text = |shown: &str| without_trailing_newlines(Normalized { content: json!("hi"), text: shown.into() }).map(|merged| merged.text);
        assert_eq!(text("").as_deref(), Some("hi"));
        assert_eq!(text(" \n ").as_deref(), Some(""));
        assert_eq!(text("kept").as_deref(), Some("kept"));
    }

    /// `isStaleUserInjection` and `lateDeliveryText` (`pending-message-entry.mjs`): only a user entry queued before
    /// the owner started and more than thirty minutes ago is headed; the age is minutes below two hours, hours from there.
    #[test]
    fn a_stale_user_entry_is_delivered_under_nodes_late_delivery_header() {
        const MIN: i64 = 60_000;
        let (start, now) = (1_000 * MIN, 1_010 * MIN);
        let late = |entry: Value| late_delivery(&entry, now, start)["message"].clone();
        let header = |age: &str| format!("[late delivery: queued {age} ago, before the current session owner started]\nhello");
        // 31 minutes before now, before the owner started.
        assert_eq!(late(json!({ "message": "hello", "enqueuedAt": now - 31 * MIN })), json!(header("~31m")));
        // 119.4 minutes rounds to 119m; 120 minutes is 2h; 150 minutes rounds to 3h (`Math.round(2.5)`).
        assert_eq!(late(json!({ "message": "hello", "enqueuedAt": now - 119 * MIN - 24_000 })), json!(header("~119m")));
        assert_eq!(late(json!({ "message": "hello", "enqueuedAt": now - 120 * MIN })), json!(header("~2h")));
        assert_eq!(late(json!({ "message": "hello", "enqueuedAt": now - 150 * MIN })), json!(header("~3h")));
        // Exactly thirty minutes is not stale, nor is an entry this owner queued, one without a stamp, or a completion.
        assert_eq!(late(json!({ "message": "hello", "enqueuedAt": now - 30 * MIN })), json!("hello"));
        assert_eq!(late_delivery(&json!({ "message": "hello", "enqueuedAt": start }), start + 90 * MIN, start)["message"], json!("hello"));
        assert_eq!(late(json!({ "message": "hello" })), json!("hello"));
        assert_eq!(late(json!({ "message": "hello", "notificationKind": "completion_notification", "enqueuedAt": 1 })), json!("hello"));
        // A channel notice that is no completion is headed; structured content is delivered as it is.
        assert_eq!(late(json!({ "message": "hello", "mode": "task-notification", "origin": "channel", "enqueuedAt": MIN })), json!(header("~17h")));
        let parts = json!([{ "type": "text", "text": "hello" }]);
        assert_eq!(late(json!({ "message": parts, "enqueuedAt": 1 })), parts);
        assert_eq!(late_delivery_text("  ", 1, now), "  ");
    }

    /// A delivered entry names the client's submission (Node's `submissionIds`), else its queue id.
    #[test]
    fn an_entry_is_named_by_its_client_submission() {
        let entries = [(id("q1"), json!({ "message": "a", "options": { "clientSubmissionId": "sub-1" } })), (id("q2"), json!({ "message": "b" }))];
        let [first, second] = groups(&entries).try_into().expect("two inputs");
        assert_eq!(first.queued_ids, [id("sub-1")]);
        assert_eq!(second.queued_ids, [id("q2")]);
    }

    /// An entry that lost originals hands over the core's count with the input, however it is delivered (steered, or at
    /// the turn's end) and under whichever id it is named (the client's submission or its queue id); an entry that lost
    /// none hands over none.
    #[test]
    fn an_input_carries_the_count_of_originals_its_entry_lost() {
        let (kept, gone) = ("a".repeat(64), "b".repeat(64));
        let image = |reference: &str| json!({ "type": "image", "originalRef": reference });
        let lost = json!({
            "message": "look",
            "options": { "clientSubmissionId": "sub-1", "pastedImages": { "1": image(&kept), "2": image(&gone), "3": image(&gone) } },
            "missingOriginals": [gone],
            "transcriptMeta": { "sender": "bot", "hop": 2 },
        });
        let whole = json!({ "message": "look", "options": { "pastedImages": { "1": image(&kept) } } });
        let steered = steered(id("q1"), &lost);
        assert_eq!((steered.queued_ids.clone(), steered.originals_missing), (vec![id("sub-1")], 2));
        assert_eq!(super::steered(id("q2"), &whole).originals_missing, 0);
        // The entry's `transcriptMeta` rides the same input, under the same id.
        let stored = json!({ "sender": "bot", "hop": 2, "clientSubmissionId": "sub-1" });
        assert_eq!(steered.transcript_meta, Some(stored.clone()));
        let inputs = groups(&[(id("q1"), lost), (id("q2"), whole)]);
        let counts: Vec<_> = inputs.iter().map(|input| input.originals_missing).collect();
        assert_eq!(counts, [2, 0]);
        assert_eq!((inputs[0].transcript_meta.clone(), inputs[1].transcript_meta.clone()), (Some(stored), None));
    }

    /// A steered prompt's stored row carries the submission it was sent with in `meta.transcript.clientSubmissionId`, so
    /// its row and item show under that id, and the record its admission made that a person typed it in
    /// `meta.transcript.typed`; a queue id never stands in for a submission, and a notification takes neither.
    #[test]
    fn a_steered_prompt_row_carries_its_client_submission() {
        let named = json!({ "message": "a", "options": { "clientSubmissionId": "sub-1" }, "transcriptMeta": { "device": "Desktop" }, "typed": true });
        let bare = json!({ "message": "b" });
        let note = json!({ "message": "done", "mode": "task-notification", "options": { "clientSubmissionId": "sub-2" } });
        let meta = |input: &SteerInput| input.transcript_meta.clone();
        let steered_named = steered(id("q1"), &named);
        assert_eq!(meta(&steered_named), Some(json!({ "device": "Desktop", "clientSubmissionId": "sub-1", "typed": true })));
        assert_eq!(meta(&steered(id("q2"), &bare)), None);
        let inputs = groups(&[(id("q1"), named), (id("q2"), bare), (id("q3"), note)]);
        assert_eq!(meta(&inputs[0]), Some(json!({ "device": "Desktop", "clientSubmissionId": "sub-1", "typed": true })));
        assert_eq!((meta(&inputs[1]), meta(&inputs[2])), (None, None));
        // Only a prompt the user typed takes it: not a pending resume, a Goal entry or a meta entry.
        for other in [json!({ "mode": "pending-resume" }), json!({ "mode": super::super::goal_lane::CONTINUATION_MODE }), json!({ "isMeta": true })] {
            let mut entry = json!({ "message": "x", "options": { "clientSubmissionId": "sub-3" } });
            entry.as_object_mut().unwrap().extend(other.as_object().unwrap().clone());
            assert_eq!(meta(&steered(id("q4"), &entry)), None, "{entry}");
            assert_eq!(meta(&groups(&[(id("q4"), entry)])[0]), None);
        }
        // A `transcriptMeta` that claims the entry was typed (a sender's own meta) claims nothing: only the admission records it.
        let claimed = json!({ "message": "x", "transcriptMeta": { "typed": true, "hop": 1 } });
        assert_eq!(meta(&groups(&[(id("q6"), claimed)])[0]), Some(json!({ "hop": 1 })));
        // The id is stored as the entry and the delivery name it, untrimmed; the entry's own submission wins over a stale one.
        let spaced = json!({ "message": "a", "options": { "clientSubmissionId": " sub-4 " }, "transcriptMeta": { "clientSubmissionId": "stale" } });
        let input = steered(id("q5"), &spaced);
        assert_eq!((meta(&input), input.queued_ids), (Some(json!({ "clientSubmissionId": " sub-4 " })), vec![id(" sub-4 ")]));
    }

    /// Each input carries its own entry's `transcriptMeta`; an entry that is no object has none.
    #[test]
    fn a_group_carries_its_own_entry_meta() {
        let shell = json!({ "surface": "shell", "id": "j1" });
        let entries = [
            (id("u1"), json!({ "message": "a" })),
            (id("u2"), json!({ "message": "b", "transcriptMeta": { "hop": 2, "botChain": ["x"] } })),
            (id("u3"), json!({ "message": "c", "transcriptMeta": { "hop": 5 } })),
            (id("n1"), json!({ "message": "done", "mode": "task-notification", "execution": shell, "transcriptMeta": { "hop": 1 } })),
            (id("n2"), json!({ "message": "done too", "mode": "task-notification", "transcriptMeta": "no" })),
            (id("p1"), json!({ "message": "typed", "typed": true })),
        ];
        let metas = group_metas(&entries);
        assert_eq!(metas, [json!({ "hop": 2, "botChain": ["x"] }), json!({ "hop": 5 }), json!({ "hop": 1 }), json!({ "typed": true })]);
        assert_eq!(steered_meta(&entries[2].1), Some(json!({ "hop": 5 })));
        assert_eq!(steered_meta(&entries[0].1), None);
        assert_eq!(steered_meta(&entries[5].1), Some(json!({ "typed": true })), "a person's message tells the turn's chain they typed it");
    }

    /// The row a steered input is stored as: the drain's entry, normalized and injected as the run does.
    fn injected_row(input: SteerInput) -> Value {
        let entry = mixdog_agent::env::SteerEntry {
            content: mixdog_agent::message_row::content_from_value(&input.content).expect("parts decode"),
            text: input.text,
            ids: input.queued_ids.iter().map(|id| id.as_str().to_owned()).collect(),
            submitted_at: input.submitted_at,
            message_id: input.message_id,
            originals_missing: input.originals_missing,
            transcript_meta: input.transcript_meta,
            mode: input.mode,
            execution: input.execution,
        };
        let merged = mixdog_agent::steer::normalize(&entry).expect("content");
        mixdog_agent::message_row::row_of(&mixdog_agent::steer::inject(merged, mixdog_agent::env::DrainStage::PreSend, 1, || "m1".into()).0)
    }

    /// `attachments` of a `agent` call resolved against `messages`, in a folder that holds no file of those names.
    fn forwarded(messages: Vec<Value>, refs: Value) -> Result<Vec<Value>, String> {
        use mixdog_rt::LaneToken;
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let outside: mixdog_services::task_reports::collect::OutsideReads =
            refs.as_array().into_iter().flatten().filter_map(Value::as_str).map(|name| (name.to_owned(), Ok(()))).collect();
        let lanes = mixdog_rt::testing::tokens();
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let job = move |lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>| {
            let options = mixdog_services::task_reports::collect::Options { cwd, roots: Vec::new(), scopes: Vec::new() };
            let (messages, never) = (Value::Array(messages), |_: &[u8]| Err::<String, String>("nothing is read".to_owned()));
            mixdog_services::task_reports::collect::resolve_handoff_attachments(lane, &refs, &messages, &options, &outside, "agent", &|_| Some(7), &never)
        };
        runtime.block_on(async { lanes.durability_io.submit(&mixdog_rt::CancellationToken::new(), job).unwrap().await.unwrap() }).map(|found| found.parts)
    }

    /// A prompt sent into a running turn is forwarded by the name its prompt showed the model, as one that starts a turn is:
    /// an image from the phone or pasted in the composer (named by its pasted entry), and a file the composer attached
    /// (named by its part), whether drained alone or in a group and with a task notification stored after it.
    #[test]
    fn a_steered_prompts_attachments_are_forwarded_by_the_names_the_model_saw() {
        let (phone, pasted, file, image) = ("1".repeat(64), "2".repeat(64), "3".repeat(64), "4".repeat(64));
        let caption = "[Image: source: image.jpg, 1080x2284, displayed at 741x1567. Multiply coordinates by 1.46 to map to the original image.]";
        // As the phone's message was queued in the live session.
        let from_phone = json!({
            "message": [
                { "type": "text", "text": "모바일 버튼표기가 이상" },
                { "type": "text", "text": caption },
                { "type": "image", "mimeType": "image/webp", "attachmentRef": phone, "sizeBytes": 40196 },
            ],
            "options": {
                "clientSubmissionId": "desktop-submit-1", "submittedAt": 1, "displayText": "모바일 버튼표기가 이상",
                "pastedImages": { "4": {
                    "id": 4, "type": "image", "attachmentRef": phone, "sizeBytes": 40196, "mediaType": "image/webp", "filename": "image.jpg",
                    "metadataText": caption, "originalRef": "5".repeat(64), "originalMediaType": "image/jpeg",
                } },
            },
            "transcriptMeta": { "device": "SM-F966N · Mixdog App" },
            "typed": true,
        });
        let from_composer = json!({
            "message": [
                { "type": "text", "text": "these" },
                { "type": "image", "mimeType": "image/png", "attachmentRef": pasted, "sizeBytes": 7 },
                { "type": "image", "mimeType": "image/png", "attachmentRef": image, "sizeBytes": 7, "filename": "screen.png" },
                { "type": "text", "textKind": "file", "attachmentRef": file, "sizeBytes": 5, "mimeType": "text/markdown", "filename": "notes.md" },
            ],
            "options": {
                "clientSubmissionId": "desktop-submit-2",
                "pastedImages": { "1": { "id": 1, "type": "image", "attachmentRef": pasted, "sizeBytes": 7, "mediaType": "image/png", "filename": "image.png" } },
            },
            "typed": true,
        });
        let notification = json!({ "role": "user", "content": "<task-notification>done</task-notification>", "meta": { "source": "task-notification" } });
        let part = |kind: &str, id: &str, mime: &str, name: &str, extra: Value| {
            let mut part = json!({ "type": kind, "attachmentRef": id, "sizeBytes": 7, "mimeType": mime, "filename": name });
            part.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            part
        };
        for input in [steered(id("q1"), &from_phone), groups(&[(id("q1"), from_phone.clone())]).remove(0)] {
            let messages = vec![injected_row(input), notification.clone()];
            assert_eq!(forwarded(messages, json!(["image.jpg"])), Ok(vec![part("image", &phone, "image/webp", "image.jpg", json!({}))]));
        }
        for input in [steered(id("q2"), &from_composer), groups(&[(id("q2"), from_composer.clone())]).remove(0)] {
            let messages = vec![injected_row(input), notification.clone()];
            assert_eq!(
                forwarded(messages, json!(["image.png", "screen.png", "notes.md"])),
                Ok(vec![
                    part("image", &pasted, "image/png", "image.png", json!({})),
                    part("image", &image, "image/png", "screen.png", json!({})),
                    part("text", &file, "text/markdown", "notes.md", json!({ "textKind": "file" })),
                ])
            );
        }
        // The row the live session stored for the phone's message records no attachment names: the name the model saw is
        // refused, and the refusal names the id to pass instead of saying no such file exists.
        let unnamed = json!({
            "role": "user",
            "content": [{ "type": "text", "text": caption }, { "type": "image", "attachmentRef": phone, "mimeType": "image/webp" }],
            "meta": { "source": "steering", "transcript": { "messageId": "m0", "typed": true } },
        });
        assert_eq!(
            forwarded(vec![unnamed.clone(), notification.clone()], json!(["image.jpg"])),
            Err(format!(
                "agent: attachment \"image.jpg\" is no file and names no attachment of this conversation; pass the id of the one meant (name id, newest first): \"attachment\" {phone}"
            ))
        );
        // The id that refusal names forwards that row's image.
        assert_eq!(forwarded(vec![unnamed, notification.clone()], json!([phone])), Ok(vec![part("image", &phone, "image/webp", "attachment", json!({}))]));
        // A conversation that shows no attachment refuses a missing name as before.
        assert_eq!(forwarded(vec![notification], json!(["image.jpg"])), Err("agent: attachment \"image.jpg\" does not exist".to_owned()));
    }

    /// The row a turn the queued `entry` starts is stored as.
    fn started_row(entry: &Value) -> Value {
        use super::super::seams::Transcript;
        let input = serde_json::from_value(json!({ "prompt": entry["message"], "options": entry["options"] })).expect("turn input");
        super::super::transcript::RecordTranscript.user_message(&input, 0)
    }

    /// A name finds the newest bytes shown under it, whatever other names share those bytes, on a row that started a turn
    /// and on a steered one alike.
    #[test]
    fn a_name_finds_the_newest_bytes_shown_under_it_whatever_names_share_them() {
        let (old, new) = ("6".repeat(64), "7".repeat(64));
        let file = |id: &str, name: &str| json!({ "type": "text", "textKind": "file", "attachmentRef": id, "sizeBytes": 7, "mimeType": "text/markdown", "filename": name });
        let first = json!({ "message": [{ "type": "text", "text": "old" }, file(&old, "b.md")], "options": { "clientSubmissionId": "s1" }, "typed": true });
        let later = json!({ "message": [{ "type": "text", "text": "new" }, file(&new, "a.md"), file(&new, "b.md")], "options": { "clientSubmissionId": "s2" }, "typed": true });
        let wanted = json!({ "type": "text", "textKind": "file", "attachmentRef": new, "sizeBytes": 7, "mimeType": "text/markdown", "filename": "b.md" });
        for row in [started_row(&later), injected_row(steered(id("q2"), &later))] {
            assert_eq!(forwarded(vec![started_row(&first), row], json!(["b.md"])), Ok(vec![wanted.clone()]));
        }
    }

    /// How a message is stored: as the row of a turn it started, as a steered row, or as a steered row stored before rows
    /// recorded the names of their attachments.
    #[derive(Clone, Copy, Debug)]
    enum Origin {
        Started,
        Steered,
        Legacy,
    }

    /// The stored bytes a symbol stands for.
    fn bytes(symbol: &str) -> String {
        match symbol {
            "X" => "8",
            "Y" => "9",
            _ => "a",
        }
        .repeat(64)
    }

    /// An upload: its image parts (bytes, the file name the part carries), and the names its pasted entries give bytes.
    fn upload(parts: &[(&str, Option<&str>)], pasted: &[(&str, &str)]) -> Value {
        let message: Vec<Value> = parts
            .iter()
            .map(|(symbol, name)| {
                let mut part = json!({ "type": "image", "mimeType": "image/png", "attachmentRef": bytes(symbol), "sizeBytes": 7 });
                if let Some(name) = name {
                    part["filename"] = json!(name);
                }
                part
            })
            .collect();
        let images: serde_json::Map<String, Value> = pasted
            .iter()
            .enumerate()
            .map(|(n, (symbol, name))| {
                let image = json!({ "id": n + 1, "type": "image", "attachmentRef": bytes(symbol), "sizeBytes": 7, "mediaType": "image/png", "filename": name });
                ((n + 1).to_string(), image)
            })
            .collect();
        json!({ "message": message, "options": { "clientSubmissionId": "s", "pastedImages": images }, "typed": true })
    }

    fn stored_as(origin: Origin, entry: &Value) -> Value {
        match origin {
            Origin::Started => started_row(entry),
            Origin::Steered => injected_row(steered(id("q"), entry)),
            Origin::Legacy => {
                let mut row = injected_row(steered(id("q"), entry));
                if let Some(transcript) = row["meta"]["transcript"].as_object_mut() {
                    transcript.shift_remove("attachments");
                }
                row
            }
        }
    }

    /// The resolution rule of `collect::conversation_attachments`, case by case: by name and by id (`#X`), on rows that
    /// started a turn, steered rows and steered rows stored before rows recorded names, with bytes shared by names or not
    /// and parts that name their file or not. `<generic>` is the name bytes shown under no name go by on that row: the
    /// record of an unnamed image part (`image`), or, on a row with no records, `attachment`. `None`: the name is refused.
    #[test]
    fn a_reference_resolves_by_the_rule_on_every_kind_of_row() {
        type Expect = Option<(&'static str, &'static str)>;
        let all = |expect: Expect| [expect; 3];
        let named = |name: &'static str| [Some(("X", name)), Some(("X", name)), None];
        let cases: Vec<(&str, Vec<Value>, &str, [Expect; 3])> = vec![
            (
                "distinct bytes, named parts: the older name",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("b.png"))], &[])],
                "a.png",
                all(Some(("X", "a.png"))),
            ),
            (
                "distinct bytes, named parts: the newer name",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("b.png"))], &[])],
                "b.png",
                all(Some(("Y", "b.png"))),
            ),
            (
                "distinct bytes, named parts: by id",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("b.png"))], &[])],
                "#X",
                all(Some(("X", "a.png"))),
            ),
            (
                "shared bytes, named parts: a name another name shares bytes with",
                vec![upload(&[("X", Some("b.png"))], &[]), upload(&[("Y", Some("a.png")), ("Y", Some("b.png"))], &[])],
                "b.png",
                all(Some(("Y", "b.png"))),
            ),
            (
                "shared bytes, named parts: the other name",
                vec![upload(&[("X", Some("b.png"))], &[]), upload(&[("Y", Some("a.png")), ("Y", Some("b.png"))], &[])],
                "a.png",
                all(Some(("Y", "a.png"))),
            ),
            (
                "shared bytes, named parts: by id, under its newest name",
                vec![upload(&[("X", Some("b.png"))], &[]), upload(&[("Y", Some("a.png")), ("Y", Some("b.png"))], &[])],
                "#Y",
                all(Some(("Y", "b.png"))),
            ),
            (
                "a name given newer bytes, then its old bytes unnamed: the name keeps the newer bytes",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("a.png"))], &[]), upload(&[("X", None)], &[])],
                "a.png",
                all(Some(("Y", "a.png"))),
            ),
            (
                "a name given newer bytes, then its old bytes unnamed: by id, under the generic name",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("a.png"))], &[]), upload(&[("X", None)], &[])],
                "#X",
                all(Some(("X", "<generic>"))),
            ),
            (
                "a name given newer bytes, then its old bytes unnamed: the generic name",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("a.png"))], &[]), upload(&[("X", None)], &[])],
                "<generic>",
                all(Some(("X", "<generic>"))),
            ),
            (
                "a name given newer bytes, then its old bytes named again by a pasted entry",
                vec![upload(&[("X", Some("a.png"))], &[]), upload(&[("Y", Some("a.png"))], &[]), upload(&[("X", None)], &[("X", "a.png")])],
                "a.png",
                [Some(("X", "a.png")), Some(("X", "a.png")), Some(("Y", "a.png"))],
            ),
            ("an unnamed part named by its pasted entry (the phone's)", vec![upload(&[("X", None)], &[("X", "image.jpg")])], "image.jpg", named("image.jpg")),
            (
                "an unnamed part named by its pasted entry: by id",
                vec![upload(&[("X", None)], &[("X", "image.jpg")])],
                "#X",
                [Some(("X", "image.jpg")), Some(("X", "image.jpg")), Some(("X", "attachment"))],
            ),
            (
                "pasted aliases of shared bytes: the alias an older upload had",
                vec![upload(&[("Z", None)], &[("Z", "y.png")]), upload(&[("X", None), ("X", None)], &[("X", "x.png"), ("X", "y.png")])],
                "y.png",
                [Some(("X", "y.png")), Some(("X", "y.png")), None],
            ),
            (
                "pasted aliases of shared bytes: the other alias",
                vec![upload(&[("Z", None)], &[("Z", "y.png")]), upload(&[("X", None), ("X", None)], &[("X", "x.png"), ("X", "y.png")])],
                "x.png",
                named("x.png"),
            ),
            ("two pasted names for one unnamed part: the second", vec![upload(&[("X", None)], &[("X", "x.png"), ("X", "y.png")])], "y.png", named("y.png")),
            (
                "a named part and a pasted entry naming its bytes otherwise: the part's name",
                vec![upload(&[("X", Some("scan.png"))], &[("X", "image.png")])],
                "scan.png",
                all(Some(("X", "scan.png"))),
            ),
            (
                "a named part and a pasted entry naming its bytes otherwise: the pasted name",
                vec![upload(&[("X", Some("scan.png"))], &[("X", "image.png")])],
                "image.png",
                named("image.png"),
            ),
            ("bytes never named: the generic name", vec![upload(&[("X", None)], &[])], "<generic>", all(Some(("X", "<generic>")))),
            ("bytes never named: by id", vec![upload(&[("X", None)], &[])], "#X", all(Some(("X", "<generic>")))),
            ("a name nothing was shown under", vec![upload(&[("X", Some("a.png"))], &[])], "missing.png", all(None)),
        ];
        for (case, uploads, reference, expected) in cases {
            for (origin, expect) in [Origin::Started, Origin::Steered, Origin::Legacy].into_iter().zip(expected) {
                let generic = if matches!(origin, Origin::Legacy) { "attachment" } else { "image" };
                let reference = match reference {
                    "<generic>" => generic.to_owned(),
                    id if id.starts_with('#') => bytes(&id[1..]),
                    name => name.to_owned(),
                };
                let messages = uploads.iter().map(|entry| stored_as(origin, entry)).collect();
                let got = forwarded(messages, json!([reference]));
                match expect {
                    Some((symbol, name)) => {
                        let name = if name == "<generic>" { generic } else { name };
                        let found = got.as_ref().map(|parts| (parts[0]["attachmentRef"].clone(), parts[0]["filename"].clone()));
                        assert_eq!(found, Ok((json!(bytes(symbol)), json!(name))), "{case} ({origin:?})");
                    }
                    None => assert!(
                        got.as_ref().is_err_and(|why| why.starts_with(&format!("agent: attachment \"{reference}\" is no file and names no attachment"))),
                        "{case} ({origin:?}): {got:?}"
                    ),
                }
            }
        }
    }

    /// A prompt store in memory that takes any image in as its bytes, holding what it saved and what it held before.
    #[derive(Default)]
    struct Held(std::cell::RefCell<Vec<(String, u64)>>);

    impl super::super::prompt_submission::PromptStore for Held {
        fn save(&self, bytes: &[u8]) -> Result<serde_json::Map<String, Value>, String> {
            let reference = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
            self.0.borrow_mut().push((reference.clone(), bytes.len() as u64));
            Ok(super::super::prompt_submission::saved(&reference, bytes.len()))
        }

        fn stored_len(&self, reference: &str) -> Result<Option<u64>, String> {
            Ok(self.0.borrow().iter().find(|(held, _)| held == reference).map(|(_, len)| *len))
        }

        fn import_image(&self, bytes: &[u8], _: Option<&str>) -> Result<serde_json::Map<String, Value>, String> {
            let mut part = self.save(bytes)?;
            part.insert("mimeType".into(), json!("image/png"));
            Ok(part)
        }
    }

    /// Images sent together in one message, as `(file name, bytes, composer id)` in the order sent: as the composer sends them
    /// (desktop and phone alike: inline bytes, the names in `pastedImages` beside them) and with both sides already stored (a
    /// retried or restored prompt), each with the image parts tied to their entries by `pasteId` (`tie`) or, as a 1.5.5 client
    /// sends them, by nothing. Taken in by the real intake and stored as the row of the turn it starts and as a steered row,
    /// each name must resolve to the bytes of the newest image sent under it.
    fn sent_together(images: &[(&str, &[u8], usize)], ties: &[bool]) {
        use base64::Engine;
        let sha = |bytes: &[u8]| format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
        let caption = |name: &str| json!({ "type": "text", "text": format!("[Image: source: {name}, 2x2]") });
        for &tie in ties {
            let shape = |stored: bool| {
                let store = Held::default();
                if stored {
                    store.0.borrow_mut().extend(images.iter().map(|(_, bytes, _)| (sha(bytes), bytes.len() as u64)));
                }
                let mut prompt = vec![json!({ "type": "text", "text": "look" })];
                let mut pasted = serde_json::Map::new();
                for (name, bytes, id) in images {
                    prompt.push(caption(name));
                    let mut part = if stored {
                        json!({ "type": "image", "mimeType": "image/png", "attachmentRef": sha(bytes), "sizeBytes": bytes.len() })
                    } else {
                        json!({ "type": "image", "data": base64::engine::general_purpose::STANDARD.encode(bytes), "mimeType": "image/png" })
                    };
                    if tie {
                        part["pasteId"] = json!(id);
                    }
                    prompt.push(part);
                    let mut entry = json!({ "id": id, "type": "image", "sizeBytes": bytes.len(), "mediaType": "image/png", "filename": name });
                    if stored {
                        entry["attachmentRef"] = json!(sha(bytes));
                    }
                    pasted.insert(id.to_string(), entry);
                }
                (store, Value::Array(prompt), json!({ "clientSubmissionId": "desktop-submit-1", "pastedImages": pasted }))
            };
            for (origin, (store, prompt, options)) in [("the composer", shape(false)), ("stored references", shape(true))] {
                let taken = super::super::prompt_submission::materialize_prompt_submission(
                    &store,
                    &prompt,
                    &options,
                    super::super::prompt_submission::LongText::Inline,
                )
                .expect("the submission is taken in");
                let entry = json!({ "message": taken.prompt, "options": taken.options, "typed": true });
                for (row, stored) in [(started_row(&entry), "started"), (injected_row(steered(id("q"), &entry)), "steered")] {
                    for (name, ..) in images {
                        let newest = images.iter().rev().find(|(sent, ..)| sent == name).map(|(_, bytes, _)| sha(bytes));
                        let found = forwarded(vec![row.clone()], json!([name])).map(|parts| (parts[0]["attachmentRef"].clone(), parts[0]["filename"].clone()));
                        assert_eq!(found, Ok((json!(newest), json!(name))), "{name} from {origin}, {stored}, tied: {tie}: {images:?}");
                    }
                }
            }
        }
    }

    /// The first two images the same bytes: each name keeps its own image, the repeat shifting no later name.
    #[test]
    fn each_name_sent_is_paired_with_its_own_image_duplicates_included() {
        let (same, other): (&[u8], &[u8]) = (b"same picture", b"other picture");
        sent_together(&[("a.png", same, 1), ("b.png", same, 2), ("c.png", other, 3)], &[true, false]);
    }

    /// A name sent again resolves to the newest image sent under it, whatever repeats of a name and bytes came before.
    #[test]
    fn a_name_sent_again_resolves_to_its_newest_image() {
        let (x, y): (&[u8], &[u8]) = (b"picture x", b"picture y");
        sent_together(&[("a.png", x, 1), ("b.png", x, 2), ("b.png", y, 3), ("b.png", x, 4)], &[true, false]);
    }

    /// Ids that sort otherwise as text (8, 9, 10) change nothing.
    #[test]
    fn names_pair_with_images_in_the_order_sent_whatever_the_ids_sort_as() {
        let (x, y): (&[u8], &[u8]) = (b"picture x", b"picture y");
        sent_together(&[("a.png", x, 8), ("b.png", y, 9), ("b.png", x, 10)], &[true, false]);
    }

    /// A queued a.png (id 1) restored behind b.png (id 2) already in the composer goes out as [b, a]: the paste id each part
    /// carries ties it to its own entry, though the ids run the other way.
    #[test]
    fn each_image_is_tied_to_its_entry_by_its_paste_id_whatever_order_the_ids_are_in() {
        let (a, b): (&[u8], &[u8]) = (b"picture a", b"picture b");
        sent_together(&[("b.png", b, 2), ("a.png", a, 1)], &[true]);
        let (same, other): (&[u8], &[u8]) = (b"same picture", b"other picture");
        sent_together(&[("b.png", same, 3), ("b.png", other, 2), ("a.png", same, 1)], &[true]);
    }

    /// Two different pastes of the same length (ids 9 and 10) are recorded where their placeholders stood, whatever order the
    /// pasted table holds them in: the records a reload pairs the chips with in order.
    #[test]
    fn pasted_texts_are_recorded_in_the_order_their_placeholders_stand() {
        let sha = |bytes: &[u8]| format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(bytes));
        let (nine, ten) = ("one\ntwo\nthree", "uno\ndos\ntres");
        let prompt = json!("see [Pasted text #9 +3 lines] and [Pasted text #10 +3 lines]");
        let options = json!({
            "clientSubmissionId": "desktop-submit-3",
            "pastedTexts": {
                "10": { "id": 10, "text": ten, "mimeType": "text/plain", "source": "paste" },
                "9": { "id": 9, "text": nine, "mimeType": "text/plain", "source": "paste" },
            },
        });
        let taken = super::super::prompt_submission::materialize_prompt_submission(
            &Held::default(),
            &prompt,
            &options,
            super::super::prompt_submission::LongText::Inline,
        )
        .expect("the submission is taken in");
        let entry = json!({ "message": taken.prompt, "options": taken.options, "typed": true });
        for (row, stored) in [(started_row(&entry), "started"), (injected_row(steered(id("q"), &entry)), "steered")] {
            let records: Vec<Value> = row["meta"]["transcript"]["attachments"].as_array().expect("records").iter().map(|r| r["id"].clone()).collect();
            assert_eq!(records, [json!(sha(nine.as_bytes())), json!(sha(ten.as_bytes()))], "{stored}");
        }
    }

    /// A missing name's refusal names every attachment the conversation shows, newest first, however many there are.
    #[test]
    fn a_missing_names_refusal_lists_every_attachment_shown() {
        let ids: Vec<String> = (0..12).map(|n| format!("{n:064x}")).collect();
        let mut messages: Vec<Value> = vec![json!({ "role": "user", "content": [{ "type": "image", "attachmentRef": ids[0], "mimeType": "image/webp" }] })];
        for (n, id) in ids.iter().enumerate().skip(1) {
            let entry = json!({
                "message": [{ "type": "image", "mimeType": "image/png", "attachmentRef": id, "sizeBytes": 7 }],
                "options": { "pastedImages": { "1": { "id": 1, "type": "image", "attachmentRef": id, "sizeBytes": 7, "mediaType": "image/png", "filename": format!("shot{n}.png") } } },
            });
            messages.push(started_row(&entry));
        }
        let listed: Vec<String> =
            ids.iter().enumerate().rev().map(|(n, id)| if n == 0 { format!("\"attachment\" {id}") } else { format!("\"shot{n}.png\" {id}") }).collect();
        assert_eq!(
            forwarded(messages, json!(["missing.png"])),
            Err(format!(
                "agent: attachment \"missing.png\" is no file and names no attachment of this conversation; pass the id of the one meant (name id, newest first): {}",
                listed.join(", ")
            ))
        );
    }
}
