use mixdog_protocol::HeldRequest;
use mixdog_protocol::ImageRef;
use mixdog_protocol::ImportedToolRun;
use mixdog_protocol::ItemId;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::ItemStatus;
use mixdog_protocol::MaybeBlob;
use mixdog_protocol::MessageAttachment;
use mixdog_protocol::MessageReaction;
use mixdog_protocol::MessageSource;
use mixdog_protocol::RoomLine;
use mixdog_protocol::RoomRowKind;
use mixdog_protocol::RoutineTrigger;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ToolMeta;
use mixdog_protocol::ToolRun;
use mixdog_protocol::TurnEndStatus;
use mixdog_protocol::TurnId;
use mixdog_protocol::UserInput;
use mixdog_protocol::UserRowDetails;
use mixdog_store::schema::record::ItemRecord;
use mixdog_store::schema::record::TurnEndForm;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;

use super::transcript_rows::Restored;
use super::transcript_rows::ResultFact;
use super::transcript_rows::Row;
use super::transcript_rows::call_item_id;
use super::transcript_rows::metadata;
use super::transcript_rows::normalize_attachments;
use super::transcript_rows::normalize_reactions;
use super::transcript_rows::text_field;
use crate::session::seams::Shown;

/// What a row's conversion needs beyond the row.
pub(in crate::session) struct Ctx<'a> {
    pub turn: Option<&'a str>,
    /// The stored message, for the facts its row does not carry (sender chain, held request).
    pub message: Option<&'a Value>,
    /// The record counts for prompt history.
    pub counts_prompt: bool,
    /// The message's `meta.source`.
    pub source: Option<&'a str>,
}

fn take_str(row: &mut Row, key: &str) -> Option<String> {
    match row.shift_remove(key) {
        Some(Value::String(text)) => Some(text),
        Some(other) => {
            row.insert(key.to_owned(), other);
            None
        }
        None => None,
    }
}

fn take_bool(row: &mut Row, key: &str) -> Option<bool> {
    match row.shift_remove(key) {
        Some(Value::Bool(b)) => Some(b),
        Some(other) => {
            row.insert(key.to_owned(), other);
            None
        }
        None => None,
    }
}

fn take_int(row: &mut Row, key: &str) -> Option<i64> {
    let value = row.get(key)?.as_f64().filter(|f| f.is_finite() && f.fract() == 0.0)?;
    row.shift_remove(key);
    Some(value as i64)
}

/// Moves `key` out of the row as `T`; a value of another shape stays in the row.
fn take_as<T: DeserializeOwned>(row: &mut Row, key: &str) -> Option<T> {
    let value = row.shift_remove(key)?;
    match serde_json::from_value::<T>(value.clone()) {
        Ok(typed) => Some(typed),
        Err(_) => {
            row.insert(key.to_owned(), value);
            None
        }
    }
}

fn item_id(id: &str) -> ItemId {
    ItemId::from(id)
}

/// The meta every row shares: time, route, message id and posted mark; `ext` is filled last
/// with whatever the row still holds.
fn meta_of(row: &mut Row, ctx: &Ctx<'_>) -> ItemMeta {
    ItemMeta {
        turn_id: ctx.turn.map(TurnId::from),
        at: take_int(row, "at"),
        status: None,
        label: None,
        detail: None,
        model: take_str(row, "model"),
        model_id: take_str(row, "modelId"),
        provider: take_str(row, "provider"),
        agent: take_str(row, "agent"),
        message_id: take_str(row, "messageId"),
        posted: take_bool(row, "posted"),
        ext: Default::default(),
    }
}

fn finish(mut meta: ItemMeta, mut row: Row) -> ItemMeta {
    row.shift_remove("kind");
    row.shift_remove("id");
    meta.ext = row;
    meta
}

fn id_of(row: &mut Row) -> String {
    take_str(row, "id").unwrap_or_default()
}

type StoredDetails = (Vec<String>, Vec<Option<String>>, Option<u32>, Vec<String>, Option<String>);

/// A stored message's own facts for the user row's details (`persistedUserTranscriptMetadata`).
fn stored_details(message: &Value) -> StoredDetails {
    let stored = message.pointer("/meta/transcript").unwrap_or(&Value::Null);
    let strings = |key: &str| -> Vec<String> {
        stored
            .get(key)
            .and_then(Value::as_array)
            .map(|list| list.iter().filter_map(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default()
    };
    let consumed = stored
        .get("consumedExecutionIds")
        .and_then(Value::as_array)
        .map(|list| list.iter().map(|id| id.as_str().filter(|s| !s.is_empty()).map(str::to_owned)).collect())
        .unwrap_or_default();
    let hop = stored.get("hop").and_then(Value::as_u64).filter(|h| *h > 0).and_then(|h| u32::try_from(h).ok());
    let room_row = Some(text_field(stored, "roomRow")).filter(|s| !s.is_empty()).map(str::to_owned);
    (strings("submissionIds"), consumed, hop, strings("botChain"), room_row)
}

/// The id a client holds for a row: a user row shows its submission id, every other row its item id.
pub(in crate::session) fn displayed_id(item: &ThreadItem) -> &str {
    match item {
        ThreadItem::UserMessage { client_submission_id: Some(id), .. } if !id.is_empty() => id,
        _ => item.id().as_str(),
    }
}

/// The position of the row a client's id names: by displayed
/// id, then by the internal item id for a caller that read the id from the item itself.
pub(in crate::session) fn position_of_id<'a>(mut items: impl Iterator<Item = &'a ThreadItem> + Clone, wanted: &str) -> Option<usize> {
    items.clone().position(|item| displayed_id(item) == wanted).or_else(|| items.position(|item| item.id().as_str() == wanted))
}

fn user_item(mut row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    let id = id_of(&mut row);
    let mut text = mixdog_protocol::SharedText::from(take_str(&mut row, "text").unwrap_or_default());
    let mut meta = meta_of(&mut row, ctx);
    let mut details = UserRowDetails {
        source: ctx.source.and_then(|s| serde_json::from_value::<MessageSource>(json!(s)).ok()),
        routine_trigger: take_as::<RoutineTrigger>(&mut row, "routineTrigger"),
        sender: take_str(&mut row, "sender"),
        from_agent: take_str(&mut row, "fromAgent"),
        from_session: take_str(&mut row, "fromSession"),
        from_name: take_str(&mut row, "fromName"),
        steered: take_bool(&mut row, "steered"),
        attachments: take_as::<Vec<MessageAttachment>>(&mut row, "attachments").unwrap_or_default(),
        image_refs: take_as::<Vec<ImageRef>>(&mut row, "imageRefs").unwrap_or_default(),
        reactions: take_as::<Vec<MessageReaction>>(&mut row, "reactions").unwrap_or_default(),
        ..Default::default()
    };
    // A display row's own key claims nothing: only the stored message's record says a person typed it.
    row.shift_remove(mixdog_protocol::message_class::TYPED);
    if let Some(message) = ctx.message {
        details.typed = mixdog_protocol::message_class::is_typed(message).then_some(true);
        let (submission_ids, consumed, hop, bot_chain, room_row) = stored_details(message);
        details.submission_ids = submission_ids;
        details.consumed_execution_ids = consumed;
        details.completions = message
            .pointer("/meta/transcript/completions")
            .and_then(|stored| serde_json::from_value::<Vec<mixdog_protocol::DeliveredCompletion>>(stored.clone()).ok())
            .unwrap_or_default();
        if ctx.source == Some(crate::session::completions::MODE)
            && let Some((shown, located)) = mixdog_protocol::message_class::shown_completions(message)
        {
            text = mixdog_protocol::SharedText::from(shown);
            details.completions = serde_json::from_value(Value::Array(located)).unwrap_or_default();
        }
        details.hop = hop;
        details.bot_chain = bot_chain;
        details.room_row = room_row;
        if details.source == Some(MessageSource::HeldRequest) {
            details.held_request = message.pointer("/meta/heldRequest").and_then(|held| serde_json::from_value::<HeldRequest>(held.clone()).ok());
        }
    }
    let device = take_str(&mut row, "device");
    let client_submission_id = take_str(&mut row, "clientSubmissionId");
    let checkpoint_id = take_str(&mut row, "checkpointId");
    let applied_skills = row.shift_remove("appliedSkills").and_then(|skills| serde_json::from_value::<Vec<String>>(skills).ok());
    row.shift_remove("expanded");
    meta = finish(meta, row);
    ThreadItem::UserMessage {
        id: item_id(&id),
        content: vec![UserInput::Text { text: text.clone() }],
        device,
        client_submission_id,
        checkpoint_id,
        applied_skills,
        display_text: text,
        counts_for_prompt_history: ctx.counts_prompt,
        details: Box::new(details),
        meta,
    }
}

fn assistant_item(mut row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    let id = id_of(&mut row);
    let text = take_str(&mut row, "text").unwrap_or_default();
    let imported_tool_runs = take_as::<Vec<ImportedToolRun>>(&mut row, "importedToolRuns").unwrap_or_default();
    let meta = meta_of(&mut row, ctx);
    ThreadItem::AgentMessage { id: item_id(&id), text: MaybeBlob::Inline(text), imported_tool_runs, meta: finish(meta, row) }
}

/// A finished thinking row, stored as a display record of its turn: `{kind: 'reasoning', id, content, startedAt, at}`.
fn reasoning_item(mut row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    let id = id_of(&mut row);
    let content = take_as::<Vec<String>>(&mut row, "content").unwrap_or_default();
    let meta = meta_of(&mut row, ctx);
    ThreadItem::Reasoning { id: item_id(&id), summary: Vec::new(), content, meta: finish(meta, row) }
}

fn blob_text(row: &mut Row, key: &str) -> Option<MaybeBlob<String>> {
    take_str(row, key).map(MaybeBlob::Inline)
}

fn tool_item(mut row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    let id = id_of(&mut row);
    let name = take_str(&mut row, "name").unwrap_or_default();
    let input = row.shift_remove("args").unwrap_or(Value::Null);
    // The item id is opaque; the provider's call id rides `run.callId`, which a result's update finds the card by.
    let call_id = take_str(&mut row, "callId");
    let shared = |text: Option<MaybeBlob<String>>| match text? {
        MaybeBlob::Inline(text) => Some(MaybeBlob::Inline(mixdog_protocol::SharedText::from(text))),
        MaybeBlob::Blob(blob) => Some(MaybeBlob::Blob(blob)),
    };
    let result = shared(blob_text(&mut row, "result"));
    let is_error = take_bool(&mut row, "isError");
    let completed_count = take_int(&mut row, "completedCount").and_then(|n| u32::try_from(n).ok());
    let mut run = ToolRun {
        call_id,
        result,
        raw_result: shared(blob_text(&mut row, "rawResult")),
        is_error,
        started_at: take_int(&mut row, "startedAt"),
        completed_at: take_int(&mut row, "completedAt"),
        ui_diff: blob_text(&mut row, "uiDiff"),
        tool_meta: take_as::<ToolMeta>(&mut row, "toolMeta"),
        count: take_int(&mut row, "count").and_then(|n| u32::try_from(n).ok()),
        completed_count,
        aggregate: None,
        live: None,
    };
    run.share_equal_results();
    row.shift_remove("expanded");
    // A stored call is restored as ended, and the record that stores its result says how ([`result_update`]). One no
    // record answers ended with its turn, unanswered: it did not complete, and has no time it completed at.
    let unanswered = run.call_id.is_some() && run.result.is_none() && is_error != Some(true) && completed_count.unwrap_or(0) > 0;
    if unanswered {
        run.completed_at = None;
    }
    let mut meta = meta_of(&mut row, ctx);
    meta.status = if is_error == Some(true) {
        Some(ItemStatus::Failed)
    } else if unanswered {
        Some(ItemStatus::Interrupted)
    } else if completed_count.unwrap_or(0) > 0 {
        Some(ItemStatus::Completed)
    } else {
        None
    };
    ThreadItem::ToolCall {
        id: item_id(&id),
        name,
        input,
        // The result is the run's (`run.result`): a stored card states it once. `output` repeated the same text, so every
        // tool row of a snapshot or a history page carried its output twice; a client reads the run's when there is no
        // `output` (protocol-client `rowOf`, the CLI's feed).
        output: None,
        run: Box::new(run),
        meta: finish(meta, row),
    }
}

fn turn_end_status(status: &str) -> Option<TurnEndStatus> {
    match status {
        "done" => Some(TurnEndStatus::Done),
        "failed" => Some(TurnEndStatus::Failed),
        "cancelled" => Some(TurnEndStatus::Cancelled),
        _ => None,
    }
}

/// Normalise display-name `quota.model` once where a turn end is read so core (compaction gate,
/// settlement) and clients read the canonical model id from the same item.
fn normalize_quota_model(quota: Option<&mut serde_json::Map<String, Value>>, meta: &ItemMeta) {
    let Some(quota) = quota else {
        return;
    };
    let Some(model_id) = meta.model_id.as_deref().filter(|id| !id.is_empty()) else {
        return;
    };
    let quota_provider = quota.get("provider").and_then(Value::as_str).unwrap_or_default();
    if !quota_provider.is_empty() && meta.provider.as_deref().is_some_and(|provider| !provider.is_empty() && provider != quota_provider) {
        return;
    }
    let raw_model = quota.get("model").and_then(Value::as_str).unwrap_or_default();
    if raw_model.is_empty() || meta.model.as_deref() == Some(raw_model) {
        quota.insert("model".into(), Value::String(model_id.to_owned()));
    }
}

/// `None` for a turn end the typed variant cannot state exactly (another status, a fractional
/// elapsed time): the caller keeps the row whole as a status row.
fn turn_end_item(row: &Row, ctx: &Ctx<'_>) -> Option<ThreadItem> {
    let status = turn_end_status(text_field_of(row, "status"))?;
    let elapsed = row.get("elapsedMs").and_then(Value::as_f64).filter(|f| f.is_finite() && f.fract() == 0.0 && *f >= 0.0)?;
    let mut row = row.clone();
    let id = id_of(&mut row);
    row.shift_remove("status");
    row.shift_remove("elapsedMs");
    let verb = take_str(&mut row, "verb");
    let checkpoint_id = take_str(&mut row, "checkpointId");
    let final_assistant_id = take_str(&mut row, "finalAssistantId").map(|id| item_id(&id));
    let detail = take_str(&mut row, "detail");
    let error_details = take_str(&mut row, "errorDetails");
    let error_kind = take_as::<serde_json::Map<String, Value>>(&mut row, "errorKind");
    let mut quota = take_as::<serde_json::Map<String, Value>>(&mut row, "quota");
    let skipped_fallbacks = take_as::<Vec<mixdog_protocol::SkippedFallback>>(&mut row, "skippedFallbacks").filter(|list| !list.is_empty());
    let changes = take_as::<mixdog_protocol::TurnEndChanges>(&mut row, "changes").filter(|changes| !changes.files.is_empty());
    let meta = meta_of(&mut row, ctx);
    normalize_quota_model(quota.as_mut(), &meta);
    Some(ThreadItem::TurnEnd {
        id: item_id(&id),
        status,
        elapsed_ms: elapsed as u64,
        verb,
        checkpoint_id,
        final_assistant_id,
        detail,
        error_details,
        error_kind,
        quota,
        skipped_fallbacks,
        changes,
        meta: finish(meta, row),
    })
}

fn text_field_of<'a>(row: &'a Row, key: &str) -> &'a str {
    row.get(key).and_then(Value::as_str).unwrap_or_default()
}

/// Every other row (`statusdone`, `notice`, an unknown display kind): the row's own kind with
/// its label, detail, route and time typed and the rest in `ext`.
fn status_item(mut row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    let id = id_of(&mut row);
    let kind = take_str(&mut row, "kind").unwrap_or_default();
    let label = take_str(&mut row, "label");
    let detail = take_str(&mut row, "detail");
    let mut meta = meta_of(&mut row, ctx);
    meta.label = label;
    meta.detail = detail;
    if kind == "statusdone" && text_field_of(&row, "status") == "compacted" {
        row.shift_remove("status");
        return ThreadItem::ContextCompaction {
            id: item_id(&id),
            summary: None,
            status: Some(mixdog_protocol::CompactionStatus::Compacted),
            meta: finish(meta, row),
        };
    }
    ThreadItem::StatusRow { id: item_id(&id), kind, meta: finish(meta, row) }
}

/// The item of one row.
pub(in crate::session) fn item_of(row: Row, ctx: &Ctx<'_>) -> ThreadItem {
    match text_field_of(&row, "kind") {
        "user" => user_item(row, ctx),
        "notice" if ctx.source.is_some() && ctx.message.is_some() => user_item(row, ctx),
        "assistant" => assistant_item(row, ctx),
        "tool" => tool_item(row, ctx),
        "reasoning" => reasoning_item(row, ctx),
        "turndone" => {
            let end = turn_end_item(&row, ctx);
            end.unwrap_or_else(|| status_item(row, ctx))
        }
        _ => status_item(row, ctx),
    }
}

/// The update a tool result gives the item of its call.
fn result_update(fact: ResultFact, ctx: &Ctx<'_>) -> ThreadItem {
    // The update states its text as the call's `output` and as the run's `result`: one text, held once.
    let text = mixdog_protocol::SharedText::from(fact.text);
    let status = if fact.is_error == Some(true) { ItemStatus::Failed } else { ItemStatus::Completed };
    ThreadItem::ToolCall {
        id: item_id(&call_item_id(&fact.call_id)),
        name: String::new(),
        input: Value::Null,
        output: Some(MaybeBlob::Inline(mixdog_protocol::ToolOutput::Text(text.clone()))),
        run: Box::new(ToolRun {
            call_id: Some(fact.call_id),
            result: Some(MaybeBlob::Inline(text)),
            is_error: fact.is_error,
            ui_diff: fact.ui_diff.map(MaybeBlob::Inline),
            tool_meta: fact.tool_meta.and_then(|m| serde_json::from_value::<ToolMeta>(m).ok()),
            ..Default::default()
        }),
        meta: ItemMeta { turn_id: ctx.turn.map(TurnId::from), status: Some(status), ..Default::default() },
    }
}

/// Projects a stored `role: "tool"` message body into the `ThreadItem::ToolCall` update that settles its call card.
pub(in crate::session) fn tool_result_update(body: &Value) -> Option<ThreadItem> {
    let fact = super::transcript_rows::result_fact(body)?;
    let ctx = Ctx { turn: None, message: Some(body), counts_prompt: false, source: None };
    Some(result_update(fact, &ctx))
}

/// `roomRowTargets`: a row's addressees as ids and names, from lists or the single strings
/// older rows were stored with.
fn room_targets(room: &Value) -> Vec<(String, String)> {
    let listed = |key: &str| -> Vec<Value> {
        match room.get(key) {
            Some(Value::Array(list)) => list.clone(),
            Some(other) => vec![other.clone()],
            None => vec![Value::Null],
        }
    };
    let names = listed("toName");
    listed("to")
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let id = id.as_str().filter(|s| !s.is_empty())?;
            let name = names.get(index).and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(id);
            Some((id.to_owned(), name.to_owned()))
        })
        .collect()
}

/// The group-room line a stored room message shows (`roomRowItem`).
fn room_item(id: &str, message: &Value, ctx: &Ctx<'_>) -> Option<ThreadItem> {
    let stored = message.pointer("/meta/room")?;
    let mut room = stored.as_object()?.clone();
    let images = room.shift_remove("images");
    let targets = room_targets(stored);
    room.shift_remove("to");
    room.shift_remove("toName");
    if !targets.is_empty() {
        room.insert("to".into(), json!(targets.iter().map(|t| &t.0).collect::<Vec<_>>()));
        room.insert("toName".into(), json!(targets.iter().map(|t| &t.1).collect::<Vec<_>>()));
    }
    room.shift_remove("id");
    room.shift_remove("text");
    let transcript = metadata(message).fields;
    let at = transcript.get("at").and_then(Value::as_f64).filter(|f| f.is_finite());
    if let Some(at) = at {
        room.insert("at".into(), json!(at as i64));
    }
    let line = serde_json::from_value::<RoomLine>(Value::Object(room)).ok()?;
    let carries_text = matches!(line.kind, RoomRowKind::User | RoomRowKind::Speech);
    let text = if carries_text { message.get("content").and_then(Value::as_str).unwrap_or_default().to_owned() } else { String::new() };
    let files = carries_text.then(|| normalize_attachments(message.pointer("/meta/transcript/attachments")));
    let user = line.kind == RoomRowKind::User;
    let mut meta = ItemMeta { turn_id: ctx.turn.map(TurnId::from), at: at.map(|a| a as i64), ..Default::default() };
    meta.message_id = transcript.get("messageId").and_then(Value::as_str).map(str::to_owned);
    Some(ThreadItem::RoomRow {
        id: item_id(id),
        room: Box::new(line),
        text: MaybeBlob::Inline(text),
        attachments: files.and_then(|f| serde_json::from_value(Value::Array(f)).ok()).unwrap_or_default(),
        images: if user { images.and_then(|i| serde_json::from_value(i).ok()).unwrap_or_default() } else { Vec::new() },
        reactions: if user {
            serde_json::from_value(Value::Array(normalize_reactions(message.pointer("/meta/transcript/reactions")))).unwrap_or_default()
        } else {
            Vec::new()
        },
        meta,
    })
}

/// The items a stored message record shows, in order.
pub fn message_items(record: &ItemRecord, message: &Value) -> Vec<Shown> {
    message_items_as(record, message, None)
}

/// [`message_items`] of a record whose turn stores its end as `end` ([`message_shown_as`]).
pub fn message_items_as(record: &ItemRecord, message: &Value, end: Option<TurnEndForm>) -> Vec<Shown> {
    message_projected_as(record, message, end, false).into_iter().map(|(shown, _)| shown).collect()
}

/// The item of a turn's live end row, the row the transcript holds when the turn closes. Not
/// the restore of a completion: history shows that through [`message_items`].
pub fn live_end(row: serde_json::Map<String, Value>, turn: &str) -> ThreadItem {
    item_of(row, &Ctx { turn: Some(turn), message: None, counts_prompt: false, source: None })
}

/// The items a stored message record shows, each with the byte length of the display row it
/// stands for (`JSON.stringify(row)` in bytes, what the page budget counts); `None`
/// for a result update, which is no row. A group-room line is built straight from the message,
/// with no display row: its length is its typed item's. The record's turn stores its end as `end`
/// ([`super::transcript_rows::restore_as`]).
pub fn message_shown_as(record: &ItemRecord, message: &Value, end: Option<TurnEndForm>) -> Vec<(Shown, Option<usize>)> {
    message_projected_as(record, message, end, true)
}

fn message_projected_as(record: &ItemRecord, message: &Value, end: Option<TurnEndForm>, measure: bool) -> Vec<(Shown, Option<usize>)> {
    let mut shown = Vec::new();
    let turn = record.turn.as_ref().map(|t| t.as_str());
    for restored in super::transcript_rows::restore_as(record, message, end) {
        match restored {
            Restored::Row { row, source } => {
                let ctx = Ctx {
                    turn,
                    message: Some(message),
                    counts_prompt: record.prompt.is_some() && text_field_of(&row, "kind") == "user",
                    source: source.as_deref(),
                };
                let bytes = measure.then(|| row_bytes(&row));
                shown.push((Shown::Item(item_of(row, &ctx)), bytes));
            }
            Restored::Result(fact) => {
                let ctx = Ctx { turn, message: Some(message), counts_prompt: false, source: None };
                shown.push((Shown::Update(result_update(fact, &ctx)), None));
            }
            Restored::Room { id } => {
                let ctx = Ctx { turn, message: Some(message), counts_prompt: false, source: None };
                shown.extend(room_item(&id, message, &ctx).map(|item| {
                    let bytes = measure.then(|| super::super::reads::json_bytes(&item));
                    (Shown::Item(item), bytes)
                }));
            }
        }
    }
    for (row, item) in shown
        .iter_mut()
        .filter_map(|(shown, _)| match shown {
            Shown::Item(item) => Some(item),
            Shown::Update(_) => None,
        })
        .enumerate()
    {
        super::super::reads::mark_history_position(item, record.iid.as_str(), row);
    }
    shown
}

fn row_bytes(row: &Row) -> usize {
    super::super::reads::json_bytes(row)
}

/// The row an imported display record shows: its body, or the completion its card stores, with the id the item carries.
fn display_row(record: &ItemRecord, body: &Value) -> Option<Row> {
    let stored = super::transcript_response::stored_row(record.iid.as_str(), body);
    let mut row = stored.as_ref().unwrap_or(body).as_object()?.clone();
    if !row.get("id").is_some_and(Value::is_string) {
        row.insert("id".into(), json!(record.iid.as_str()));
    }
    Some(row)
}

fn display_item_from_row(record: &ItemRecord, row: Row) -> ThreadItem {
    let ctx = Ctx { turn: record.turn.as_ref().map(|t| t.as_str()), message: None, counts_prompt: record.prompt.is_some(), source: None };
    let mut item = item_of(row, &ctx);
    super::super::reads::mark_history_position(&mut item, record.iid.as_str(), 0);
    item
}

/// The item and display-row byte length of a display record, built from one row copy.
pub fn display_shown(record: &ItemRecord, body: &Value) -> Option<(ThreadItem, usize)> {
    let row = display_row(record, body)?;
    let bytes = row_bytes(&row);
    Some((display_item_from_row(record, row), bytes))
}

/// The item of a display record: its body is the row shown, verbatim, or a completion's card stored as the completion it
/// shows ([`super::transcript_response::stored_row`]). A turn's end stored as a display item ([`TurnEndForm::Display`]) is
/// one: the end row the transcript holds when the turn closes ([`live_end`]), under the record's turn.
pub fn display_item(record: &ItemRecord, body: &Value) -> Option<ThreadItem> {
    Some(display_item_from_row(record, display_row(record, body)?))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;

    use super::*;
    use crate::session::state::Change;
    use crate::session::state::Display;
    use crate::session::state::SessionState;

    fn commit(state: &mut SessionState, iid: &str, body: Value) -> Vec<Shown> {
        let mut record: ItemRecord = serde_json::from_value(json!({
            "iid": iid, "form": "message", "model": true, "visible": true,
            "refs": [], "body": { "inline": {} },
        }))
        .expect("record shape");
        record.body = Slot::Inline(body.clone());
        // A user record carries its prompt text (a row shows none without it).
        if let Some(text) = body.get("content").and_then(Value::as_str).filter(|_| body["role"] == "user") {
            record.prompt = Some(Slot::Inline(text.to_owned()));
        }
        let shown = message_items(&record, &body);
        let change = Change::Record { record: Arc::new(Record::Item(record)), display: Display::Items(shown.clone()) };
        state.apply(&change, Some(1));
        shown
    }

    /// A turn cut by a restart is still a typed cancelled turn end; only a `cause` beside it says why. The stored fact decides,
    /// and the marker text only for a row stored without one.
    #[test]
    fn a_restart_cut_stays_a_typed_cancelled_end_with_its_cause() {
        let end_of = |meta: Value, content: &str| {
            let mut state = SessionState::new(16);
            let shown = commit(&mut state, "u1", json!({ "role": "user", "content": content, "meta": meta }));
            let ends: Vec<ThreadItem> = shown
                .into_iter()
                .filter_map(|s| match s {
                    Shown::Item(i @ ThreadItem::TurnEnd { .. }) => Some(i),
                    _ => None,
                })
                .collect();
            assert_eq!(ends.len(), 1, "one typed turn end: {ends:?}");
            let ThreadItem::TurnEnd { status, meta, .. } = &ends[0] else { unreachable!() };
            (*status, meta.ext.get("cause").and_then(Value::as_str).map(str::to_owned))
        };
        let stored = json!({ "turnEnd": { "status": "cancelled", "elapsedMs": 0, "cause": "restart" } });
        let legacy = json!({ "turnEnd": { "status": "cancelled", "elapsedMs": 0 } });
        let by_user = json!({ "turnEnd": { "status": "cancelled", "elapsedMs": 0 } });
        let marker = "[Request interrupted by process restart]";
        assert_eq!(end_of(stored, "[attachment]"), (TurnEndStatus::Cancelled, Some("restart".into())));
        assert_eq!(end_of(legacy, marker), (TurnEndStatus::Cancelled, Some("restart".into())));
        assert_eq!(end_of(by_user, "[Request interrupted]"), (TurnEndStatus::Cancelled, None));
    }

    /// A shell card shows the facts stored beside its text, and what another session reads of it is the text alone, as the
    /// model that ran the command got it.
    #[test]
    fn a_shell_card_shows_facts_that_a_read_of_the_session_does_not_hand_over() {
        let text_of = |item: &ThreadItem| {
            let ThreadItem::ToolCall { run, .. } = item else { panic!("{item:?}") };
            let Some(MaybeBlob::Inline(text)) = run.raw_result.as_ref().or(run.result.as_ref()) else { panic!("{item:?}") };
            text.as_str().to_owned()
        };
        let read = |item: &ThreadItem| {
            let row = crate::session::transcript_row(item);
            row.get("rawResult").or_else(|| row.get("result")).cloned().unwrap_or_default()
        };
        let command = format!("npm test {}", "a".repeat(80));
        let note = format!(
            "<task-notification>\n<task-id>t1</task-id>\n<status>completed</status>\n<summary>Shell task \"{}…\"</summary>\n<result>\nduration: 2m 5s\nok\n</result>\n</task-notification>",
            &command[..60]
        );
        let card = json!({ "summary": format!("Shell task completed (exit 0): {command}"), "exitCode": "0", "outputFile": "L", "lead": "exit code: 0, duration: 2m 5s" });
        let body = json!({ "role": "user", "content": note, "meta": { "source": "task-notification",
            "execution": { "surface": "shell", "id": "t1", "status": "completed", "card": card },
            "taskCard": { "name": "shell", "args": { "type": "result", "status": "completed", "task_id": "t1", "surface": "shell" }, "isError": false } } });
        let shown = commit(&mut SessionState::new(16), "u1", body);
        let [Shown::Item(item)] = &shown[..] else { panic!("one card: {shown:?}") };
        assert!(text_of(item).contains(&command) && text_of(item).contains("exit code: 0, duration: 2m 5s\nok"), "{}", text_of(item));
        assert_eq!(read(item), "<task id=\"t1\" status=\"completed\" duration=\"2m 5s\">\nok\n</task>");

        let block =
            |label: &str, started: &str, told: &str| format!("a guard note\nbackground task\ntask_id: t1\n{label}status: running\n{started}logs: L\n{told}");
        let (label, started) = ("label: npm test\n", "started: 2026-01-02T03:04:06.678Z\n");
        let moved = "moved to background after the 1s hold";
        let queued = "shell admission wait exceeded 20ms; queued as background task [task_id: t1] that starts when an execution slot frees.";
        for (told, whole, short) in [
            (moved, "moved to background after the 1s hold; still running. Its result is delivered automatically when it finishes.", "in background after 1s"),
            (queued, queued, "queued, starts when a slot frees"),
        ] {
            let text = block("", "", told);
            let body = json!({ "role": "tool", "toolCallId": "c1", "content": text,
                "toolMeta": { "code": "shell-report", "executionId": "t1", "card": { "label": "npm test", "started": "2026-01-02T03:04:06.678Z" } } });
            let item = tool_result_update(&body).expect("the call's result");
            assert_eq!(text_of(&item), block(label, started, whole));
            assert_eq!(read(&item), json!(format!("a guard note\ntask t1: {short}")));
        }
    }

    /// The roster account that served an answer is stored on the row (`providerMetadata.accountRouting`) and rides only the
    /// model proxy's history; the items a phone or remote peer is sent from that row carry none of it.
    #[test]
    fn the_account_that_served_an_answer_is_not_in_the_items_a_peer_gets() {
        let mut state = SessionState::new(16);
        let row = json!({
            "role": "assistant", "content": "ok",
            "providerMetadata": { "accountRouting": { "provider": "custom-x", "accountId": "k2", "sessionAccountId": "k1" } },
        });
        let shown = commit(&mut state, "a1", row);
        assert!(!shown.is_empty(), "the answer is shown");
        let wire = serde_json::to_string(
            &shown
                .iter()
                .map(|s| match s {
                    Shown::Item(i) | Shown::Update(i) => i,
                })
                .collect::<Vec<_>>(),
        )
        .unwrap();
        assert!(wire.contains("ok"), "{wire}");
        assert!(!wire.contains("accountRouting") && !wire.contains("k2") && !wire.contains("k1"), "{wire}");
    }

    #[test]
    fn user_and_display_projections_preserve_exact_wire_fields_and_row_byte_counts() {
        let make_user = |iid: &str, body: Value, prompt: &str| {
            let mut record: ItemRecord = serde_json::from_value(json!({
                "iid": iid, "turn": "t1", "role": "user", "form": "message",
                "model": true, "visible": true, "refs": [], "body": { "inline": {} },
            }))
            .expect("record shape");
            record.body = Slot::Inline(body);
            record.prompt = Some(Slot::Inline(prompt.to_owned()));
            record
        };

        let digest = "a".repeat(64);
        let rich_body = json!({
            "role": "user",
            "content": [
                { "type": "text", "text": "check this\n[Image: source: pic.png, 10x10, displayed at 10x10]" },
                { "type": "image", "attachmentRef": digest, "mimeType": "image/png" },
            ],
            "meta": {
                "source": "steering",
                "transcript": {
                    "messageId": "m_rich",
                    "at": 1234,
                    "device": "desktop",
                    "clientSubmissionId": "sub_rich",
                    "checkpointId": "cp_rich",
                    "appliedSkills": ["pdf"],
                    "typed": true,
                    "attachments": [{ "id": digest, "kind": "image", "name": "pic.png", "mimeType": "image/png", "size": 42 }],
                    "reactions": [{ "agentId": "bot1", "emoji": "👍", "at": 1235 }],
                }
            }
        });
        let rich_prompt = "check this\n[Image: source: pic.png, 10x10, displayed at 10x10]";

        let long = "한글\n\"row\" ".repeat(128);
        for (iid, body, prompt) in [
            ("u_plain", json!({ "role": "user", "content": long, "meta": { "transcript": { "messageId": "m1", "checkpointId": "cp1" } } }), long.as_str()),
            ("u_empty", json!({ "role": "user", "content": "", "meta": { "transcript": { "messageId": "m2" } } }), ""),
            ("u_rich", rich_body, rich_prompt),
        ] {
            let record = make_user(iid, body.clone(), prompt);
            let measured = message_shown_as(&record, &body, Some(TurnEndForm::Display));
            let unmeasured = message_items_as(&record, &body, Some(TurnEndForm::Display));
            assert!(unmeasured.iter().eq(measured.iter().map(|(shown, _)| shown)), "{iid}: unmeasured and measured projections match");
            let restored = super::super::transcript_rows::restore_as(&record, &body, Some(TurnEndForm::Display));
            let [Restored::Row { row, .. }] = restored.as_slice() else { panic!("{iid}: one user row") };
            let expected_bytes = serde_json::to_vec(row).expect("row json").len();
            assert_eq!(measured[0].1, Some(expected_bytes), "{iid}: zero-alloc json_bytes matches to_vec");
            let Shown::Item(item) = &unmeasured[0] else { panic!("{iid}: user item") };
            if iid == "u_plain" {
                let ThreadItem::UserMessage { content, display_text, .. } = item else { panic!("user row") };
                let [UserInput::Text { text }] = content.as_slice() else { panic!("text input") };
                let Shown::Item(ThreadItem::UserMessage { display_text: stored, .. }) = &measured[0].0 else { panic!("stored user row") };
                assert_eq!(text.as_ptr(), display_text.as_ptr(), "content and display share the same user text");
                assert_eq!(text.as_ptr(), stored.as_ptr(), "independent projections share identical long text");
            }
            let wire = serde_json::to_value(item).expect("item wire");
            assert_eq!(wire["displayText"], json!(prompt));
            assert_eq!(wire["content"], json!([{ "type": "text", "text": prompt }]));
            assert_eq!(wire["meta"]["ext"]["historyPosition"], json!(format!("h1:0:{iid}")));
            if iid == "u_rich" {
                assert_eq!(displayed_id(item), "sub_rich");
                assert_eq!(position_of_id(std::iter::once(item), "sub_rich"), Some(0));
                assert_eq!(position_of_id(std::iter::once(item), "u_rich"), Some(0));
                let keys: Vec<&str> = wire.as_object().expect("object").keys().map(String::as_str).collect();
                assert_eq!(
                    keys,
                    vec![
                        "type",
                        "id",
                        "content",
                        "device",
                        "clientSubmissionId",
                        "checkpointId",
                        "appliedSkills",
                        "displayText",
                        "countsForPromptHistory",
                        "details",
                        "meta",
                    ]
                );
            }
        }

        let display_body = json!({ "kind": "notice", "text": "saved", "tone": "info" });
        let mut display_rec: ItemRecord = serde_json::from_value(json!({
            "iid": "d_row", "form": "display", "model": false, "visible": true, "refs": [], "body": { "inline": {} },
        }))
        .expect("display record");
        display_rec.body = Slot::Inline(display_body.clone());
        let (shown_item, shown_bytes) = display_shown(&display_rec, &display_body).expect("display_shown");
        assert_eq!(Some(shown_item), display_item(&display_rec, &display_body));
        let mut expected_row = display_body.as_object().cloned().unwrap();
        expected_row.insert("id".into(), json!("d_row"));
        assert_eq!(shown_bytes, serde_json::to_vec(&expected_row).expect("display row json").len());
    }
}
