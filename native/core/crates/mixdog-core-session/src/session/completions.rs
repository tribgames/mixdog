//! Background-job completions in the thread's queue, as today's pending-message entries
//! (`pending-message-entry.mjs`): a completion is queued like any input, a running turn takes
//! it at its next model-call boundary, and what no turn took starts its own turn.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// `PENDING_MODE_TASK_NOTIFICATION`.
pub const MODE: &str = "task-notification";
/// `COMPLETION_NOTIFICATION_KIND`.
pub(crate) const KIND: &str = "completion_notification";

/// `pendingEntryMode(entry) === PENDING_MODE_TASK_NOTIFICATION`.
pub fn is_notification(entry: &Value) -> bool {
    entry.get("mode").and_then(Value::as_str) == Some(MODE) || entry.get("notificationKind").and_then(Value::as_str) == Some(KIND)
}

/// A queued completion: its id and the persisted entry without it (`markCompletionEntry`
/// through `normalizePersistedEntryBase`, with `meta: {execution_surface, execution_id,
/// status}`). The id is addressed by the execution, so the same completion queued twice is
/// one entry. `None` for blank text, which Node never queues.
pub fn entry(surface: &str, task_id: &str, status: &str, text: &str, now: i64, hop: u32) -> Option<(String, Value)> {
    let message = mixdog_js::js_trim(text);
    if message.is_empty() {
        return None;
    }
    let execution_id = mixdog_js::js_trim(task_id);
    let id = mixdog_store::completion_receipts::queue_id(execution_id, text);
    let mut execution = Map::new();
    let surface = mixdog_js::js_trim(surface);
    if !surface.is_empty() {
        execution.insert("surface".into(), Value::String(surface.to_owned()));
    }
    if !execution_id.is_empty() {
        execution.insert("id".into(), Value::String(execution_id.to_owned()));
    }
    let status = mixdog_js::js_trim(status);
    if !status.is_empty() {
        execution.insert("status".into(), Value::String(status.to_owned()));
    }
    let mut entry = json!({ "message": message, "notificationKind": KIND, "mode": MODE, (mixdog_agent::message_row::TYPED): false });
    if !execution_id.is_empty() {
        entry["executionId"] = Value::String(execution_id.to_owned());
    }
    if !execution.is_empty() {
        entry["execution"] = Value::Object(execution);
    }
    entry["enqueuedAt"] = json!(now);
    // The turn that started the job: its completion returns at that bot-chain hop (`transcriptMeta.hop`, as a bot's send carries it).
    if hop > 0 {
        entry["transcriptMeta"] = json!({ "hop": hop });
    }
    Some((id, entry))
}

/// The member that keeps a queued completion from starting a turn of its own.
const UNWOKEN: &str = "unwoken";

/// Keeps `entry` for the next turn, whatever starts it: no turn starts for it, now or once reopened.
pub fn keep_unwoken(entry: &mut Value) {
    entry[UNWOKEN] = Value::Bool(true);
}

/// Whether the entry waits for a turn something else starts ([`keep_unwoken`]).
pub fn is_unwoken(entry: &Value) -> bool {
    entry.get(UNWOKEN) == Some(&Value::Bool(true))
}

/// The member with a generation's place in the order its set was started ([`in_start_order`]).
pub(crate) const START_ORDER: &str = "startOrder";

/// Puts the generations among `batch` in the order they were started, in the places generations hold.
pub(crate) fn in_start_order<T: Clone>(batch: &mut [T], entry: impl Fn(&T) -> &Value) {
    let order = |one: &T| entry(one).get(START_ORDER).and_then(Value::as_u64);
    let places: Vec<usize> = (0..batch.len()).filter(|&at| order(&batch[at]).is_some()).collect();
    let mut generations: Vec<T> = places.iter().map(|&at| batch[at].clone()).collect();
    generations.sort_by_key(order);
    for (at, generation) in places.into_iter().zip(generations) {
        batch[at] = generation;
    }
}

/// The member with the notice a command's end would have had, had no earlier result given any of its output.
const WHOLE: &str = "whole";

/// Keeps `whole` beside the message of `entry`, which leaves out what earlier results gave.
pub(crate) fn keep_whole(entry: &mut Value, whole: String) {
    entry[WHOLE] = Value::String(whole);
}

/// `entry` as it is delivered: with its whole notice for its message unless `stands` says of its execution that the
/// conversation still holds what the message leaves out.
pub(crate) fn settled_whole(mut entry: Value, stands: impl Fn(&str) -> bool) -> Value {
    if let Some(whole) = entry.as_object_mut().and_then(|entry| entry.shift_remove(WHOLE))
        && !entry.get("executionId").and_then(Value::as_str).is_some_and(stands)
    {
        entry["message"] = whole;
    }
    entry
}

/// `PROMPT_ORIGIN_CHANNEL` (`shared/prompt-origin.mjs:8`).
pub const ORIGIN_CHANNEL: &str = "channel";

/// `PROMPT_ORIGIN_AGENT_REPORT` (`shared/prompt-origin.mjs`).
pub const ORIGIN_AGENT_REPORT: &str = "agent-report";

/// `promptOriginOf(entry.origin)` (`prompt-origin.mjs:16-21`): a known origin, else none.
pub fn prompt_origin(entry: &Value) -> Option<&'static str> {
    match entry.get("origin").and_then(Value::as_str) {
        Some(ORIGIN_CHANNEL) => Some(ORIGIN_CHANNEL),
        Some(ORIGIN_AGENT_REPORT) => Some(ORIGIN_AGENT_REPORT),
        _ => None,
    }
}

/// Whether the entry is an inbound channel message, which `submitSession` starts a turn for whatever
/// `autoWakeCompletions` says (that flag gates only `wakeQueuedCompletion`, `infrastructure.mjs:154`).
pub fn is_channel(entry: &Value) -> bool {
    prompt_origin(entry) == Some(ORIGIN_CHANNEL)
}

/// A channel notification queued as a task notification that is not a completion
/// (`channel-session-router.mjs:23-28`; the entry `explicitModeField` keeps,
/// `pending-message-entry.mjs:176-183`): `mode` and `origin`, no execution. `None` for blank text.
pub fn channel_entry(text: &str, now: i64) -> Option<Value> {
    let message = mixdog_js::js_trim(text);
    if message.is_empty() {
        return None;
    }
    Some(json!({ "message": message, "mode": MODE, "origin": ORIGIN_CHANNEL, "priority": "later", "enqueuedAt": now }))
}

/// The text a queued completion delivers.
pub fn text(entry: &Value) -> String {
    entry.get("message").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The entry's execution provenance (`group.execution`).
pub fn execution(entry: &Value) -> Option<Value> {
    entry.get("execution").filter(|e| e.is_object()).cloned()
}

/// `meta` (a row's `meta.transcript`) naming the card that stands for the completions `entries` deliver (`cardId`, the
/// first one's): only when a card stands for every one of them, so the row they are stored as shows nothing beside it.
pub fn card_meta(meta: Option<Value>, entries: &[Value]) -> Option<Value> {
    let card = |entry: &Value| entry.get("cardId").and_then(Value::as_str).filter(|card| !card.is_empty()).map(str::to_owned);
    let delivered: Vec<&Value> = entries.iter().filter(|entry| !mixdog_js::js_trim(&text(entry)).is_empty()).collect();
    let cards: Vec<String> = delivered.iter().filter_map(|entry| card(entry)).collect();
    if cards.is_empty() || cards.len() != delivered.len() {
        return meta;
    }
    let mut meta = meta.filter(Value::is_object).unwrap_or_else(|| json!({}));
    meta["cardId"] = Value::String(cards[0].clone());
    Some(meta)
}

/// The input row of the turn a completion starts: stored as a task notification with its
/// execution, never as the user speaking (`ask-queue.mjs` `tailTurnFor`/`queuedTurnInput`).
pub fn input_row(entry: &Value) -> Value {
    let mut meta = json!({ "source": MODE, mixdog_protocol::short_note::SENT_SHORT: true });
    if let Some(execution) = execution(entry) {
        meta["execution"] = execution;
    }
    // The turn's prompt origin rides its input row's meta beside `source` (`turnPromptSourceFor`,
    // `ask-turn-execute.mjs:27-34`, spread into `userTurnMeta` at `ask-turn-prepare.mjs:223-225`): the
    // warmer's `cacheWarmTurnKind` reads it back (`cache-warm.mjs:541-545,563-571`; `warmer/plan.rs`).
    if let Some(origin) = prompt_origin(entry) {
        meta["origin"] = Value::String(origin.to_owned());
    }
    json!({ "role": "user", "content": text(entry), "meta": meta })
}

fn consumed_execution_ids(entries: &[Value]) -> Vec<Value> {
    entries
        .iter()
        .map(|entry| {
            execution(entry)
                .and_then(|execution| execution.get("id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(|id| json!(id)))
                .unwrap_or(Value::Null)
        })
        .collect()
}

/// Where each non-blank entry sits in the batch's joined text, in UTF-16 offsets (the unit a JavaScript client slices by), so a
/// client shows one card per completion without cutting the text: a result may quote an envelope.
fn completion_spans(entries: &[Value]) -> Vec<Value> {
    let mut at = 0usize;
    let mut delivered: Vec<Value> = Vec::new();
    for entry in entries {
        let own = text(entry);
        if mixdog_js::js_trim(&own).is_empty() {
            continue;
        }
        let end = at + mixdog_js::utf16_len(&own);
        let execution = execution(entry);
        let field = |key: &str| execution.as_ref().and_then(|e| e.get(key)).and_then(Value::as_str).filter(|v| !v.is_empty()).map(|v| json!(v));
        let mut one = Map::new();
        for (key, value) in [("executionId", field("id")), ("surface", field("surface")), ("status", field("status"))] {
            if let Some(value) = value {
                one.insert(key.into(), value);
            }
        }
        if let Some(card) = execution.as_ref().and_then(|e| e.get("card")) {
            one.insert("card".into(), card.clone());
        }
        one.insert("start".into(), json!(at));
        one.insert("end".into(), json!(end));
        delivered.push(Value::Object(one));
        at = end + 1;
    }
    delivered
}

/// The input row of the one turn a batch of queued completions starts (`drain.mjs` `presentBatch`): the texts merged in queue order,
/// the row's own execution the first one's. A batch of several also records every execution it delivers, `null` for an entry that
/// names none (`consumedExecutionIds`, `completionWakeTranscriptMeta`), which the task reports read to account for consumed results.
pub fn batch_row(entries: &[Value]) -> Value {
    let mut row = input_row(&entries[0]);
    let merged: Vec<String> = entries.iter().map(text).filter(|text| !mixdog_js::js_trim(text).is_empty()).collect();
    row["content"] = Value::String(merged.join("\n"));
    let mut transcript = Map::new();
    transcript.insert("messageId".into(), json!(format!("msg_{}", uuid::Uuid::new_v4().simple())));
    if let Some(first) = entries[0].get("transcriptMeta").filter(|meta| meta.is_object()) {
        for key in ["sender", "fromAgent", "hop", "botChain", "roomRow"] {
            if let Some(value) = first.get(key) {
                transcript.insert(key.to_owned(), value.clone());
            }
        }
    }
    if let Some(Value::Object(carded)) = card_meta(None, entries) {
        transcript.extend(carded);
    }
    // Always, one entry included (`{ ...meta, consumedExecutionIds }` for every task-notification batch): the turn's input row then
    // carries `meta.transcript`, which the turn's assistant rows take their message id, time and route from (`TurnStamp::of`).
    transcript.insert("consumedExecutionIds".into(), json!(consumed_execution_ids(entries)));
    if entries.len() > 1 {
        transcript.insert("completions".into(), Value::Array(completion_spans(entries)));
    }
    // `userTurnMeta` (`ask-turn-prepare.mjs`) lists `transcript` before the prompt source and its execution.
    let mut meta = Map::new();
    meta.insert("transcript".into(), Value::Object(transcript));
    if let Value::Object(mut rest) = row["meta"].take() {
        meta.append(&mut rest);
    }
    row["meta"] = Value::Object(meta);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The turn a batch of completions starts takes the hop of the batch's FIRST entry (`completionWakeTranscriptMeta`,
    /// `drain.mjs:99`: `batch[0]?.transcriptMeta`), read off the input row exactly as the turn start stamps it
    /// (`TurnState::stamp(body.pointer("/meta/transcript"))`, `actor.rs`), beside the executions the batch consumed.
    #[test]
    fn a_batch_of_completions_starts_its_turn_at_the_first_ones_hop() {
        let queued = |task: &str, hop: u32| entry("agent", task, "completed", &format!("{task} done"), 1, hop).unwrap().1;
        let stamped = |entries: &[Value]| {
            let row = batch_row(entries);
            let turn = crate::session::delegation::TurnState::default();
            turn.stamp(row.pointer("/meta/transcript"));
            (turn.hop(), row.pointer("/meta/transcript/consumedExecutionIds").cloned())
        };
        assert_eq!(stamped(&[queued("t1", 2), queued("t2", 5)]), (2, Some(json!(["t1", "t2"]))));
        assert_eq!(stamped(&[queued("t1", 0), queued("t2", 5)]), (0, Some(json!(["t1", "t2"]))));
        assert_eq!(stamped(&[queued("t1", 4)]), (4, Some(json!(["t1"]))));
        assert_eq!(stamped(&[queued("t1", 0)]), (0, Some(json!(["t1"]))));
    }

    /// A woken turn's input row carries `meta.transcript` whatever the batch's size, so the turn's assistant rows are stamped with a
    /// message id and time (the installed app stored every tool-call message of a one-completion wake without them).
    #[test]
    fn a_completion_wake_stores_the_input_row_meta_node_stores() {
        let queued = |task: &str, hop: u32| entry("agent", task, "completed", &format!("{task} done"), 1, hop).unwrap().1;
        // The whole meta, its fields in `userTurnMeta` order: `transcript` (`messageId` first) before `source` and `execution`.
        let pinned = |entries: &[Value], transcript: Value, execution: Value| {
            let mut meta = batch_row(entries)["meta"].clone();
            let id = meta["transcript"]["messageId"].as_str().expect("a message id").to_owned();
            assert!(id.strip_prefix("msg_").is_some_and(|hex| hex.len() == 32 && hex.chars().all(|c| c.is_ascii_hexdigit())), "{id}");
            meta["transcript"]["messageId"] = json!("ID");
            assert_eq!(meta.as_object().unwrap().keys().collect::<Vec<_>>(), ["transcript", "source", "short", "execution"]);
            assert_eq!(meta, json!({ "transcript": transcript, "source": "task-notification", "short": true, "execution": execution }));
            assert_eq!(meta["transcript"].as_object().unwrap().keys().next().map(String::as_str), Some("messageId"));
        };
        let one = json!({ "surface": "agent", "id": "t1", "status": "completed" });
        pinned(&[queued("t1", 0)], json!({ "messageId": "ID", "consumedExecutionIds": ["t1"] }), one.clone());
        pinned(&[queued("t1", 3)], json!({ "messageId": "ID", "hop": 3, "consumedExecutionIds": ["t1"] }), one.clone());
        pinned(
            &[queued("t1", 2), queued("t2", 5)],
            json!({
                "messageId": "ID", "hop": 2, "consumedExecutionIds": ["t1", "t2"],
                "completions": [
                    { "executionId": "t1", "surface": "agent", "status": "completed", "start": 0, "end": 7 },
                    { "executionId": "t2", "surface": "agent", "status": "completed", "start": 8, "end": 15 },
                ],
            }),
            one,
        );
    }
}
