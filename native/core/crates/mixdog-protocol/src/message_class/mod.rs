//! The one per-message classification of 1.4.5 user-role rows that Node recognised only by
//! their text (`transcript-restore/restore.mjs` `restoredUserTranscriptItems`, room rows from
//! `agent-room.mjs` `roomRowItem`): what the transcript shows for the message, and with which
//! display text. The migration writes the answer as typed facts (`visible`, `prompt`,
//! `meta.taskCard`, `meta.turnEnd`); the core reads those facts and never matches text. A
//! caller holding raw messages (compaction deciding whether dropped rows show anything) asks
//! this function directly, so the rule has one home.
//!
//! | Node restores | [`Shown`] |
//! |---|---|
//! | nothing (`meta:'skill'\|'hook'`, internal display text, empty text) | `Nothing` |
//! | a notice (`schedule-result`, `held-request` with an id) | `Notice` |
//! | a tool card (task notification, completion wrapper, synthetic agent message) | `Card` |
//! | the cancel line (`turndone` cancelled) | `TurnEnd` |
//! | a user bubble | `User(text)` |

pub mod envelope;
pub mod js;
pub mod presence;
pub mod user_text;

pub use presence::message_shown;
pub use presence::messages_shown;

use std::sync::LazyLock;

use mixdog_js::JsRegex;
use mixdog_js::js_trim;
use serde_json::Value;

use crate::text_class::completion_card_text;
use crate::text_class::is_internal_transcript_display_text;
use crate::text_class::is_transcript_cancelled_status_text;
use envelope::card;
use envelope::completion_card_from_execution;
use envelope::parse_model_visible_completion_wrapper;
use envelope::parse_synthetic_agent_message;
use js::re;
use js::str_of;
use js::truthy;
use user_text::UserText;
use user_text::tool_result_text;

static COMPLETION_ERROR_LABEL: LazyLock<JsRegex> = LazyLock::new(|| re(r"^(failed|error|timeout|killed|cancelled)$", "i"));
static SYNTHETIC_ERROR_LABEL: LazyLock<JsRegex> = LazyLock::new(|| re(r"^(failed|error|killed|cancelled)$", "i"));

/// What Node's restore shows for one user-role message.
#[derive(Debug, Clone, PartialEq)]
pub enum Shown {
    Nothing,
    Notice,
    Card(Value),
    TurnEnd,
    /// A user bubble with this text.
    User(String),
}

impl Shown {
    /// Whether the transcript shows anything for the message.
    pub fn is_visible(&self) -> bool {
        !matches!(self, Shown::Nothing)
    }
}

fn source(message: &Value) -> Option<&str> {
    message.get("meta").and_then(|meta| str_of(meta, "source"))
}

/// The source a row's `meta` names, in either of its stored forms: the bare name (`"meta": "skill"`) or `meta.source`
/// (the form a row takes once anything else is recorded beside its source).
pub fn meta_source(message: &Value) -> Option<&str> {
    match message.get("meta") {
        Some(Value::String(name)) => Some(name.as_str()),
        _ => source(message),
    }
}

/// `meta.transcript` key of a user row a person typed: its submission recorded it, and the row is read by that record,
/// never by its text.
pub const TYPED: &str = "typed";

/// Whether a person typed `message`, as its submission recorded (`meta.transcript.typed`).
pub fn is_typed(message: &Value) -> bool {
    message.get("meta").and_then(|meta| meta.get("transcript")).and_then(|transcript| transcript.get(TYPED)) == Some(&Value::Bool(true))
}

/// `isRoomRowMessage(message)`.
pub fn is_room_row(message: &Value) -> bool {
    source(message) == Some("agent-room") && truthy(message.get("meta").and_then(|m| m.get("room")).and_then(|r| r.get("kind")))
}

/// The text a delivered completion's card shows where the facts beside it ([`completion_card_text`]) say more than the note
/// the model reads, and where each completion of a batch then sits in it. `None`: the text shows as it is.
pub fn shown_completions(message: &Value) -> Option<(String, Vec<Value>)> {
    let content = message.get("content")?.as_str()?;
    let meta = message.get("meta")?;
    let Some(batch) = meta.pointer("/transcript/completions").and_then(Value::as_array).filter(|batch| !batch.is_empty()) else {
        return Some((completion_card_text(content, meta.pointer("/execution/card")?)?, Vec::new()));
    };
    if !batch.iter().any(|one| one.get("card").is_some()) {
        return None;
    }
    let units: Vec<u16> = content.encode_utf16().collect();
    let mut shown = String::new();
    let mut at = 0;
    let mut entries = Vec::new();
    for one in batch {
        let offset = |key: &str| one.get(key).and_then(Value::as_u64).and_then(|at| usize::try_from(at).ok());
        let own = String::from_utf16(units.get(offset("start")?..offset("end")?)?).ok()?;
        let own = one.get("card").and_then(|card| completion_card_text(&own, card)).unwrap_or(own);
        if !entries.is_empty() {
            shown.push('\n');
        }
        let end = at + mixdog_js::utf16_len(&own);
        let mut entry = one.clone();
        entry.as_object_mut()?.shift_remove("card");
        entry["start"] = at.into();
        entry["end"] = end.into();
        entries.push(entry);
        shown.push_str(&own);
        at = end + 1;
    }
    Some((shown, entries))
}

/// `restoredUserTranscriptItems(message, …, userText)`. A message a person typed ([`is_typed`]) is their bubble whatever its
/// text looks like.
pub fn user_row(message: &Value, text: &mut UserText<'_>) -> Shown {
    let meta = message.get("meta");
    if matches!(meta_source(message), Some("skill" | "hook")) {
        return Shown::Nothing;
    }
    let source = source(message);
    let held = source == Some("held-request") && truthy(meta.and_then(|m| m.get("heldRequest")).and_then(|h| h.get("id")));
    if source == Some("schedule-result") || held {
        return Shown::Notice;
    }
    if source == Some("import") {
        let content = message.get("content");
        let text = match content {
            Some(Value::String(text)) => text.clone(),
            other => tool_result_text(other),
        };
        let text = js_trim(&text);
        return if text.is_empty() { Shown::Nothing } else { Shown::User(text.to_owned()) };
    }
    let text = js_trim(&text.text(message.get("content"))).to_owned();
    if is_typed(message) {
        return if text.is_empty() { Shown::Nothing } else { Shown::User(text) };
    }
    let text = if source == Some("task-notification") { shown_completions(message).map_or(text, |(shown, _)| shown) } else { text };
    let completion = if source == Some("task-notification") {
        completion_card_from_execution(meta.and_then(|m| m.get("execution")), &text)
    } else {
        parse_model_visible_completion_wrapper(&text)
    };
    if let Some(parsed) = completion {
        return Shown::Card(card(parsed, &text, &COMPLETION_ERROR_LABEL));
    }
    if text.is_empty() || is_internal_transcript_display_text(&text) {
        return Shown::Nothing;
    }
    if is_transcript_cancelled_status_text(&text) {
        return Shown::TurnEnd;
    }
    match parse_synthetic_agent_message(&text) {
        Some(parsed) => Shown::Card(card(parsed, &text, &SYNTHETIC_ERROR_LABEL)),
        None => Shown::User(text),
    }
}

/// `meta.source` of an automatic Goal turn's prompt.
pub const GOAL_CONTINUATION_SOURCE: &str = "goal-continuation";
/// `meta.source` of the prompt that closes a Goal which reached its duration.
pub const GOAL_CLOSEOUT_SOURCE: &str = "goal-closeout";

/// Whether a message is the prompt of a Goal entry's turn: the runtime's text, shown as no row of its own, but listed by history
/// pages, where the failed end of a turn that stopped before any output is recorded on it.
pub fn is_goal_prompt(message: &Value) -> bool {
    matches!(message.pointer("/meta/source").and_then(Value::as_str), Some(GOAL_CONTINUATION_SOURCE | GOAL_CLOSEOUT_SOURCE))
}

/// The typed fact of a tool card row (`meta.taskCard`).
pub const TASK_CARD: &str = "taskCard";
/// The members of a row's card that its own text gives back: a row whose `content` is that text stores them once, as the
/// content, and [`task_card`] builds them again on read.
const CONTENT_CARD_FIELDS: [&str; 2] = ["result", "rawResult"];

/// The card fact `row_facts` stores for `message`: without the members its string `content` gives back.
fn stored_card(mut card: Value, message: &Value) -> Value {
    if message.get("content").is_some_and(Value::is_string)
        && let Some(fields) = card.as_object_mut()
    {
        for key in CONTENT_CARD_FIELDS {
            fields.shift_remove(key);
        }
    }
    card
}

/// A row's content that is plain text reads no stored part.
struct NoParts;

impl user_text::Blobs for NoParts {
    fn text_within(&self, _hex: &str, _max_bytes: u64) -> Result<Option<String>, user_text::ReadError> {
        Ok(None)
    }
}

/// The card a stored row's `meta.taskCard` stands for. A card that holds its `rawResult` is read as stored (every card
/// written before its texts were left to the content, and one of a row whose content is no plain text); one without it
/// takes `result` and `rawResult` from the row's own content, by the classification that wrote it ([`user_row`]). A card
/// named `tool` (a detached tool call's notification, stored before it was named by its tool) takes the name and
/// arguments the classification gives it now.
pub fn task_card(message: &Value) -> Option<Value> {
    let mut card = message.get("meta")?.get(TASK_CARD).filter(|card| card.is_object())?.clone();
    let has_texts = card.get("rawResult").is_some();
    let unnamed = card.get("name").and_then(Value::as_str) == Some("tool");
    if has_texts && !unnamed {
        return Some(card);
    }
    if let Shown::Card(built) = user_row(message, &mut UserText::new(&NoParts)) {
        let keys: &[&str] = if has_texts { &[] } else { &CONTENT_CARD_FIELDS };
        let renamed: &[&str] = if unnamed { &["name", "args"] } else { &[] };
        for key in keys.iter().chain(renamed).copied() {
            if let Some(value) = built.get(key) {
                card[key] = value.clone();
            }
        }
    }
    Some(card)
}

/// `meta.turnEnd.cause` / a turn-end row's `cause` when a restart or crash cut the turn, not a user's stop.
pub const RESTART_CAUSE: &str = "restart";
/// The typed fact of an interrupted turn end (`meta.turnEnd`).
pub const TURN_END: &str = "turnEnd";

/// What a stored row carries besides its body.
#[derive(Debug, Clone, PartialEq)]
pub struct RowFacts {
    /// False when the transcript shows nothing for the message.
    pub visible: bool,
    /// The display text when the row counts for prompt history (`ItemRecord.prompt`).
    pub prompt: Option<String>,
}

/// The typed facts of a room row or a user-role message, as both the migration and the live
/// writer store them: [`room_prompt`] for a room row, else [`user_row`], with a card or a
/// cancel line written into `meta` (`meta.taskCard`, `meta.turnEnd`). `None` for any other
/// message, which keeps its row as is.
pub fn row_facts(message: &mut Value, text: &mut UserText<'_>) -> Option<RowFacts> {
    if is_room_row(message) {
        return Some(RowFacts { visible: true, prompt: room_prompt(message) });
    }
    if str_of(message, "role") != Some("user") {
        return None;
    }
    let mut facts = RowFacts { visible: true, prompt: None };
    match user_row(message, text) {
        // A Goal entry's prompt shows nothing but stays listed (see [`is_goal_prompt`]), as the live writer lists it.
        Shown::Nothing => facts.visible = is_goal_prompt(message),
        Shown::Notice => {}
        Shown::Card(card) => {
            let card = stored_card(card, message);
            set_meta(message, TASK_CARD, card)
        }
        Shown::TurnEnd => {
            // The end stays a cancelled one; the restart cause rides beside it and only changes what the row says.
            let mut end = serde_json::json!({ "status": "cancelled", "elapsedMs": 0 });
            if crate::text_class::is_process_restart_status_text(&text.text(message.get("content"))) {
                end["cause"] = serde_json::json!(RESTART_CAUSE);
            }
            set_meta(message, TURN_END, end)
        }
        Shown::User(text) => facts.prompt = Some(text),
    }
    Some(facts)
}

/// What a card shows beside a row's text, in the row's `toolMeta`, in `meta.execution` and in each of
/// `meta.transcript.completions`.
const CARD: &str = "card";

/// The message without the display facts [`row_facts`] wrote into its `meta` (`taskCard`, `turnEnd`) and without the facts
/// only its card shows ([`CARD`]): the conversation message as the model context holds it (today's `session.messages`,
/// which never carried them). A `meta` left empty is the one [`set_meta`] created, so it goes too.
pub fn without_display_facts(message: &mut Value) {
    let Some(row) = message.as_object_mut() else {
        return;
    };
    let no_card = |holder: Option<&mut Value>| {
        if let Some(holder) = holder.and_then(Value::as_object_mut) {
            holder.shift_remove(CARD);
        }
    };
    no_card(row.get_mut("toolMeta"));
    let Some(meta) = row.get_mut("meta").and_then(Value::as_object_mut) else {
        return;
    };
    no_card(meta.get_mut("execution"));
    let completions = meta.get_mut("transcript").and_then(|transcript| transcript.get_mut("completions")).and_then(Value::as_array_mut);
    completions.into_iter().flatten().for_each(|one| no_card(Some(one)));
    let had = meta.shift_remove(TASK_CARD).is_some() | meta.shift_remove(TURN_END).is_some();
    if had && meta.is_empty() {
        row.shift_remove("meta");
    }
}

fn set_meta(message: &mut Value, key: &str, fact: Value) {
    let Some(message) = message.as_object_mut() else {
        return;
    };
    let meta = message.entry("meta").or_insert(Value::Null);
    if meta.is_null() {
        *meta = Value::Object(serde_json::Map::new());
    }
    if let Some(meta) = meta.as_object_mut() {
        meta.insert(key.to_owned(), fact);
    }
}

/// `promptHistoryKey(text)` is not empty.
fn counts(text: &str) -> bool {
    !js_trim(text).is_empty()
}

/// The room line's prompt: a user line's text (`roomRowItem`), when it counts.
pub fn room_prompt(message: &Value) -> Option<String> {
    let room = message.get("meta")?.get("room")?;
    if str_of(room, "kind") != Some("user") {
        return None;
    }
    let text = message.get("content").and_then(Value::as_str).unwrap_or("");
    counts(text).then(|| text.to_owned())
}

#[cfg(test)]
mod skill_row_tests {
    use serde_json::json;

    use super::NoParts;
    use super::row_facts;
    use super::user_text::UserText;

    /// A skill body or a hook row shows nothing whichever form its `meta` takes (the bare source, or the object a sent-tail
    /// stamp makes of it) and whatever its text says; the same text with no such source is a user bubble.
    #[test]
    fn a_skill_or_hook_row_shows_nothing_in_either_meta_form() {
        for source in ["skill", "hook"] {
            for meta in [json!(source), json!({ "source": source, "sentRequestTail": true })] {
                for content in ["<skill>\n<name>demo</name>\nSteps.\n</skill>", "Steps."] {
                    let mut row = json!({ "role": "user", "content": content, "meta": meta });
                    assert_eq!(row_facts(&mut row, &mut UserText::new(&NoParts)).map(|facts| facts.visible), Some(false), "{row}");
                }
            }
        }
        let mut typed = json!({ "role": "user", "content": "Steps." });
        assert_eq!(row_facts(&mut typed, &mut UserText::new(&NoParts)).map(|facts| facts.visible), Some(true));
    }

    /// The card of a delivered shell completion shows the facts stored beside its text, alone and in a batch; the text the
    /// model reads is not touched.
    #[test]
    fn a_completion_card_shows_the_facts_beside_its_text() {
        let note = |id: &str| {
            format!(
                "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<summary>Shell task \"npm…\"</summary>\n<result>\nok 😀\n</result>\n</task-notification>"
            )
        };
        let whole = |id: &str| {
            format!(
                "<task-notification>\n<task-id>{id}</task-id>\n<status>completed</status>\n<exit-code>0</exit-code>\n<summary>Shell task completed (exit 0): npm test</summary>\n<output-file>L</output-file>\n<result>\nexit code: 0, duration: 3s\nok 😀\n</result>\n</task-notification>"
            )
        };
        let card = json!({ "summary": "Shell task completed (exit 0): npm test", "exitCode": "0", "outputFile": "L", "lead": "exit code: 0, duration: 3s" });
        let mut row = json!({ "role": "user", "content": note("t1"), "meta": { "source": "task-notification", "execution": { "surface": "shell", "id": "t1", "status": "completed", "card": card } } });
        row_facts(&mut row, &mut UserText::new(&NoParts));
        let shown = super::task_card(&row).expect("a card");
        assert_eq!(shown["rawResult"], json!(whole("t1")));
        assert!(shown["result"].as_str().unwrap().contains("duration: 3s"), "{shown}");
        assert_eq!(row["content"], json!(note("t1")));

        let len = mixdog_js::utf16_len(&note("t1"));
        let mut batch = json!({ "role": "user", "content": format!("{}\n{}", note("t1"), note("t2")), "meta": { "source": "task-notification", "transcript": { "completions": [
            { "executionId": "t1", "start": 0, "end": len, "card": card }, { "executionId": "t2", "start": len + 1, "end": 2 * len + 1 }
        ] } } });
        let (text, entries) = super::shown_completions(&batch).expect("facts beside it");
        assert_eq!(text, format!("{}\n{}", whole("t1"), note("t2")));
        let first = mixdog_js::utf16_len(&whole("t1"));
        assert_eq!(
            entries,
            [json!({ "executionId": "t1", "start": 0, "end": first }), json!({ "executionId": "t2", "start": first + 1, "end": first + 1 + len })]
        );
        batch["meta"]["transcript"]["completions"][0].as_object_mut().unwrap().shift_remove("card");
        assert!(super::shown_completions(&batch).is_none(), "an older row shows as it did");
    }

    /// What a card shows beside a text is no part of the message the model context holds, wherever it is stored.
    #[test]
    fn the_model_context_holds_no_fact_that_only_a_card_shows() {
        let card = json!({ "summary": "Shell task completed (exit 0): npm test" });
        let mut note = json!({ "role": "user", "content": "n", "meta": { "source": "task-notification",
            "execution": { "id": "t1", "card": card }, "taskCard": { "name": "shell" },
            "transcript": { "completions": [{ "executionId": "t1", "card": card }, { "executionId": "t2" }] } } });
        super::without_display_facts(&mut note);
        assert_eq!(
            note,
            json!({ "role": "user", "content": "n", "meta": { "source": "task-notification", "execution": { "id": "t1" },
                "transcript": { "completions": [{ "executionId": "t1" }, { "executionId": "t2" }] } } })
        );
        let mut start = json!({ "role": "tool", "content": "s", "toolMeta": { "code": "shell-report", "executionId": "t1", "card": { "label": "npm test" } } });
        super::without_display_facts(&mut start);
        assert_eq!(start, json!({ "role": "tool", "content": "s", "toolMeta": { "code": "shell-report", "executionId": "t1" } }));
    }

    /// A card stored named `tool` (a detached tool call's notification, before such cards were named) reads as the card the
    /// row's text gives now; its other stored members stay.
    #[test]
    fn a_stored_card_named_tool_takes_its_name_from_its_text() {
        let content = "<task-notification>\n<task-id>task_call_1</task-id>\n<status>completed</status>\n<summary>Tool call \"web_search\" completed</summary>\n<result>\nfound\n</result>\n</task-notification>";
        let stored =
            json!({ "name": "tool", "args": { "type": "result", "status": "completed", "task_id": "task_call_1", "surface": "tool" }, "isError": false });
        let execution = json!({ "surface": "tool", "id": "task_call_1", "status": "completed" });
        let row = json!({ "role": "user", "content": content, "meta": { "source": "task-notification", "execution": execution, "taskCard": stored } });
        let card = super::task_card(&row).expect("a card");
        assert_eq!(
            (card["name"].as_str(), card["result"].as_str(), card["args"]["task_id"].as_str(), card["args"]["tool"].as_str()),
            (Some("web_search"), Some("found"), Some("task_call_1"), Some("web_search"))
        );
        let mut with_texts = row.clone();
        with_texts["meta"]["taskCard"]["rawResult"] = json!(content);
        with_texts["meta"]["taskCard"]["result"] = json!("kept");
        let card = super::task_card(&with_texts).expect("a card");
        assert_eq!((card["name"].as_str(), card["result"].as_str()), (Some("web_search"), Some("kept")));
    }
}
