//! The stored Node-shaped row of a model message (FORMAT.md §5.2 `item.body`) and the agent's
//! typed message, both ways.
//!
//! Reading keeps the row it came from (`AgentMessage::stored`). Writing a message that has one
//! starts from that row and writes over it only what the run changed against what the row itself
//! parses to, so a message nobody touched is written back byte for byte, key order included, and
//! what the typed fields do not hold (timings, usage counters, a replay envelope's account, a
//! call's thought signature, an image reference's size) is never dropped. A message without a
//! stored row is written in Node's key order for its role.
//!
//! The typed fields: role, text/file/image-reference content (and a tool result's `{content}`
//! envelope), `toolCalls`, `toolCallId`, `isError`, `toolKind`, `toolTiming` (all five marks), `stopReason`, `turnReminder`,
//! `cacheTier`, `providerReplay`, `providerMetadata`, `nativeToolSearch`, `scopedCacheSource`, `thinkingBlocks`,
//! `assistantBlocks`, `uiDiff`, and from `meta`: `source` (a string `meta` is a bare source),
//! `attempt`, `submissionIds`, `transcript.messageId`, `transcript.typed`, `effortConfiguration`.

use std::sync::Arc;

use crate::effort::EffortSnapshot;
use crate::message::{AgentMessage, CompactStub, Source, StoredRow, ToolKind, ToolTiming};
use mixdog_core_api::domain::provider::{
    BinarySource, CacheTier, Content, ContentPart, ImageSource, ProviderReplay, Role, ScopedCacheSource, StopReason, TextAttachment, ToolCall,
};
use mixdog_protocol::ProviderId;
use serde_json::{Map, Value, json};

type Row = Map<String, Value>;

pub use mixdog_protocol::message_class::TYPED;

const SOURCES: [(&str, Source); 28] = [
    ("steering", Source::Steering),
    ("task-notification", Source::TaskNotification),
    ("turn-limit", Source::TurnLimit),
    ("max-output-recovery", Source::MaxOutputRecovery),
    ("stream-cut-recovery", Source::StreamCutRecovery),
    ("refusal-recovery", Source::RefusalRecovery),
    ("content-filter-recovery", Source::ContentFilterRecovery),
    ("hook", Source::Hook),
    ("skill", Source::Skill),
    ("import", Source::Import),
    ("compact-summary", Source::CompactSummary),
    ("compact-context", Source::CompactContext),
    ("compact-active-turn-continuation", Source::ActiveTurnContinuation),
    ("compact-execution-recovery", Source::CompactExecutionRecovery),
    ("compact-skill-window", Source::CompactSkillWindow),
    ("compact-skill-reload", Source::CompactSkillReload),
    ("compact-skill-restore", Source::CompactSkillRestore),
    ("compact-file-restore", Source::CompactFileRestore),
    ("skill-context", Source::SkillContext),
    ("skill-selection", Source::SkillSelection),
    ("skill-update-notice", Source::SkillUpdateNotice),
    ("held-request", Source::HeldRequest),
    ("agent-room", Source::AgentRoom),
    ("compact-execution-text", Source::CompactExecutionText),
    ("goal-continuation", Source::GoalContinuation),
    ("goal-closeout", Source::GoalCloseout),
    ("schedule-result", Source::ScheduleResult),
    ("context-ack", Source::ContextAck),
];

fn source_of(name: &str) -> Option<Source> {
    SOURCES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
}

fn source_name(source: Source) -> &'static str {
    SOURCES.iter().find(|(_, s)| *s == source).map_or("", |(n, _)| n)
}

pub(crate) fn role_name(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::Developer => "developer",
    }
}

fn role_of(name: &str) -> Option<Role> {
    Some(match name {
        "system" => Role::System,
        "user" => Role::User,
        "assistant" => Role::Assistant,
        "tool" => Role::Tool,
        "developer" => Role::Developer,
        _ => return None,
    })
}

/// Node's `stopReason` spelling.
pub fn stop_name(stop: &StopReason) -> String {
    match stop {
        StopReason::EndTurn => "end_turn".to_owned(),
        StopReason::ToolUse => "tool_use".to_owned(),
        StopReason::MaxTokens => "max_tokens".to_owned(),
        StopReason::StopSequence => "stop_sequence".to_owned(),
        StopReason::ContentFilter => "content_filter".to_owned(),
        StopReason::Refusal => "refusal".to_owned(),
        StopReason::ContinueTurn => "end_turn_false".to_owned(),
        StopReason::Other(value) => value.clone(),
    }
}

fn stop_of(name: &str) -> StopReason {
    match name {
        "end_turn" => StopReason::EndTurn,
        "tool_use" => StopReason::ToolUse,
        "max_tokens" => StopReason::MaxTokens,
        "stop_sequence" => StopReason::StopSequence,
        "content_filter" => StopReason::ContentFilter,
        "refusal" => StopReason::Refusal,
        "end_turn_false" => StopReason::ContinueTurn,
        other => StopReason::Other(other.to_owned()),
    }
}

fn kind_name(kind: ToolKind) -> &'static str {
    match kind {
        ToolKind::Normal => "normal",
        ToolKind::CacheHit => "cache-hit",
        ToolKind::Error => "error",
        ToolKind::Skipped => "skipped",
    }
}

fn kind_of(name: &str) -> Option<ToolKind> {
    Some(match name {
        "normal" => ToolKind::Normal,
        "cache-hit" => ToolKind::CacheHit,
        "error" => ToolKind::Error,
        "skipped" => ToolKind::Skipped,
        _ => return None,
    })
}

/// A row's `toolTiming` when it holds all five marks (a partial one stays as stored).
fn timing_of(value: Option<&Value>) -> Option<ToolTiming> {
    let mark = |key: &str| -> Option<i64> { value?.get(key)?.as_i64() };
    Some(ToolTiming {
        dispatch_started_at: mark("dispatchStartedAt")?,
        execution_started_at: mark("executionStartedAt")?,
        execution_completed_at: mark("executionCompletedAt")?,
        postprocess_started_at: mark("postprocessStartedAt")?,
        result_completed_at: mark("resultCompletedAt")?,
    })
}

fn timing_row(timing: &ToolTiming) -> Value {
    json!({
        "dispatchStartedAt": timing.dispatch_started_at,
        "executionStartedAt": timing.execution_started_at,
        "executionCompletedAt": timing.execution_completed_at,
        "postprocessStartedAt": timing.postprocess_started_at,
        "resultCompletedAt": timing.result_completed_at,
    })
}

fn str_of<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// A stored pixel size (`width`/`height` of an image block), when it is one.
fn pixels(row: &Value, key: &str) -> Option<u32> {
    row.get(key).and_then(Value::as_u64).and_then(|value| u32::try_from(value).ok())
}

/// The text the model gets in the place of an attached file's content (`mixdog-core-host-media` `attachment_placement`).
const REFERENCE: &str = "reference";

fn part_of(part: &Value) -> Result<ContentPart, String> {
    let text = |key: &str| str_of(part, key).map(str::to_owned);
    let kind = str_of(part, "type").unwrap_or_default();
    // The part itself rides on the text, so a message written back is the file it was sent with.
    if let (Some(reference), Some(_), Value::Object(fields)) = (text(REFERENCE), str_of(part, "attachmentRef"), part) {
        let mut file = fields.clone();
        file.shift_remove(REFERENCE);
        return Ok(ContentPart::Text(reference, Some(file)));
    }
    match kind {
        "text" => match text("text") {
            Some(body) => Ok(ContentPart::Text(body, part.get("attachmentReference").and_then(Value::as_object).cloned())),
            None => match text("attachmentRef") {
                Some(reference) => Ok(ContentPart::File {
                    source: BinarySource::AttachmentRef(reference),
                    mime_type: "text/plain".to_owned(),
                    filename: text("filename"),
                    text: Some(TextAttachment { kind: text("textKind") }),
                }),
                None => Err("a text part with neither text nor attachmentRef".to_owned()),
            },
        },
        "image" | "file" => {
            let mime_type = text("mimeType").or_else(|| text("mediaType")).unwrap_or_default();
            match (text("data"), text("attachmentRef"), text("url"), kind) {
                (Some(data), _, _, "image") => {
                    Ok(ContentPart::Image(ImageSource::Base64 { data, mime_type, width: pixels(part, "width"), height: pixels(part, "height") }))
                }
                (None, None, Some(url), "image") => Ok(ContentPart::Image(ImageSource::Url(url))),
                (Some(data), _, _, _) => Ok(ContentPart::File { source: BinarySource::Base64(data), mime_type, filename: text("filename"), text: None }),
                (None, Some(reference), _, _) => {
                    Ok(ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type, filename: text("filename"), text: None })
                }
                _ => Err(format!("a {kind} part with no data, attachmentRef or url")),
            }
        }
        other => Err(format!("a content part of type {other:?}")),
    }
}

fn is_envelope(envelope: &Map<String, Value>) -> bool {
    envelope.get("content").is_some_and(|c| c.is_array() || c.is_string())
}

/// `content` written into a tool result's envelope, in the shape the envelope already has: a
/// text body stays a string in a string envelope and is a one-part list in a list envelope (what
/// Node's compaction rewrites write).
fn envelope_body(content: &Content, was: &Value) -> Value {
    match (content, was) {
        (Content::Text(_), Value::String(_)) => content_row(content),
        (Content::Text(text), _) => json!([{ "type": "text", "text": text }]),
        (Content::Parts(_), _) => content_row(content),
    }
}

fn content_of(content: Option<&Value>) -> Result<Content, String> {
    match content {
        Some(Value::String(text)) => Ok(Content::Text(text.clone().into())),
        None | Some(Value::Null) => Ok(Content::Text(String::new().into())),
        Some(Value::Array(parts)) => Ok(Content::Parts(parts.iter().map(part_of).collect::<Result<_, _>>()?)),
        // A tool result's envelope: `{content: [parts]}`, or `{content: "text"}`.
        Some(Value::Object(envelope)) if is_envelope(envelope) => content_of(envelope.get("content")),
        Some(other) => Err(format!("content of shape {other}")),
    }
}

/// The content a row's `content` value holds (a string or a list of parts), as a stored row decodes it.
pub fn content_from_value(content: &Value) -> Result<Content, String> {
    content_of(Some(content))
}

pub fn part_row(part: &ContentPart) -> Value {
    match part {
        // Only an attached file's own part has a type; a note's object has a kind.
        ContentPart::Text(text, Some(file)) if file.contains_key("type") => {
            let mut row = file.clone();
            row.insert(REFERENCE.into(), json!(text));
            Value::Object(row)
        }
        ContentPart::Text(text, reference) => {
            let mut row = json!({ "type": "text", "text": text });
            if let Some(meta) = reference {
                row["attachmentReference"] = Value::Object(meta.clone());
            }
            row
        }
        ContentPart::Image(ImageSource::Base64 { data, mime_type, width, height }) => {
            // The size a tool reported stays on the stored block, as on Node's (`{ type: 'image', width, height, source }`): without it
            // the message the next turn rebuilds from the row is not the one this turn sent, and the prefix guard refuses that turn.
            let mut row = json!({ "type": "image", "data": data, "mimeType": mime_type });
            if let Some(width) = width {
                row["width"] = json!(width);
            }
            if let Some(height) = height {
                row["height"] = json!(height);
            }
            row
        }
        ContentPart::Image(ImageSource::Url(url)) => json!({ "type": "image", "url": url }),
        ContentPart::Image(ImageSource::FileId(id)) => json!({ "type": "image", "fileId": id }),
        ContentPart::File { source, mime_type, filename, text } => {
            let mut row = Map::new();
            let image_ref = mime_type.starts_with("image/") && matches!(source, BinarySource::AttachmentRef(_));
            row.insert(
                "type".into(),
                json!(if text.is_some() {
                    "text"
                } else if image_ref {
                    "image"
                } else {
                    "file"
                }),
            );
            match source {
                BinarySource::Base64(data) => row.insert("data".into(), json!(data)),
                BinarySource::AttachmentRef(reference) => row.insert("attachmentRef".into(), json!(reference)),
            };
            if text.is_none() && !mime_type.is_empty() {
                row.insert("mimeType".into(), json!(mime_type));
            }
            if let Some(name) = filename {
                row.insert("filename".into(), json!(name));
            }
            if let Some(kind) = text.as_ref().and_then(|t| t.kind.as_ref()) {
                row.insert("textKind".into(), json!(kind));
            }
            Value::Object(row)
        }
        ContentPart::Document { .. } => json!({ "type": "document" }),
    }
}

/// `row` with what the typed parts of its content do not hold of a stored attachment, where it was picked and its size, as
/// the parts it was made of (`sent`) carry them: a message put together from its content alone keeps them.
pub fn keep_file_fields(row: &mut Value, sent: &Value) {
    let Some(parts) = row.get_mut("content").and_then(Value::as_array_mut) else { return };
    let mut sent: Vec<&Value> = sent.as_array().into_iter().flatten().filter(|part| str_of(part, "attachmentRef").is_some()).collect();
    for part in parts.iter_mut().filter(|part| str_of(part, "attachmentRef").is_some()) {
        let same = |key: &str, other: &Value| str_of(part, key) == str_of(other, key);
        let Some(at) = sent.iter().position(|other| same("attachmentRef", other) && same("filename", other)) else { continue };
        let from = sent.remove(at);
        for key in ["sourcePath", "sizeBytes"] {
            if let (None, Some(value)) = (part.get(key), from.get(key)) {
                part[key] = value.clone();
            }
        }
    }
}

fn content_row(content: &Content) -> Value {
    match content {
        Content::Text(text) => json!(text),
        Content::Parts(parts) => Value::Array(parts.iter().map(part_row).collect()),
    }
}

fn tier_of(name: &str) -> Option<CacheTier> {
    match name {
        "tier3" => Some(CacheTier::Tier3),
        "env" => Some(CacheTier::Env),
        _ => None,
    }
}

fn tier_name(tier: CacheTier) -> &'static str {
    match tier {
        CacheTier::Tier3 => "tier3",
        CacheTier::Env => "env",
    }
}

fn calls_of(calls: Option<&Value>) -> Result<Vec<ToolCall>, String> {
    calls
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|call| {
            Ok(ToolCall {
                id: str_of(call, "id").ok_or("a tool call without an id")?.to_owned(),
                name: str_of(call, "name").ok_or("a tool call without a name")?.to_owned(),
                arguments: call.get("arguments").cloned().unwrap_or(Value::Null),
                native_type: None,
            })
        })
        .collect()
}

fn call_rows(calls: &[ToolCall], base: Option<&Value>) -> Value {
    Value::Array(
        calls
            .iter()
            .map(|c| {
                let mut row = Map::new();
                // What the call carried beyond its three fields (a Gemini thought signature) stays.
                let stored = base.and_then(Value::as_array).and_then(|b| b.iter().find(|s| str_of(s, "id") == Some(c.id.as_str())));
                row.insert("id".into(), json!(c.id));
                row.insert("name".into(), json!(c.name));
                row.insert("arguments".into(), c.arguments.clone());
                for (key, value) in stored.and_then(Value::as_object).into_iter().flatten() {
                    if !row.contains_key(key) {
                        row.insert(key.clone(), value.clone());
                    }
                }
                Value::Object(row)
            })
            .collect(),
    )
}

/// The message a row holds, without keeping the row.
fn typed_of(stored: &StoredRow) -> Result<AgentMessage, String> {
    let (row, held) = stored.parts();
    typed_fields(row, held)
}

fn compact_stub_of(value: &Value) -> Option<CompactStub> {
    let kind = value.get("kind").and_then(Value::as_str)?;
    match kind {
        "archived-group" => Some(CompactStub::ArchivedGroup),
        "archived-tool-result" => Some(CompactStub::ArchivedToolResult),
        "archived-tool-args" => {
            let ids = value.get("callIds").and_then(Value::as_array)?.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            Some(CompactStub::ArchivedToolArgs(ids))
        }
        "superseded-observation" => {
            let without_archive = value.get("withoutArchive").and_then(Value::as_str)?.to_owned();
            Some(CompactStub::SupersededObservation { without_archive })
        }
        _ => None,
    }
}

fn compact_stub_value(stub: &CompactStub) -> Value {
    match stub {
        CompactStub::ArchivedGroup => json!({ "kind": "archived-group" }),
        CompactStub::ArchivedToolResult => json!({ "kind": "archived-tool-result" }),
        CompactStub::ArchivedToolArgs(ids) => json!({ "kind": "archived-tool-args", "callIds": ids }),
        CompactStub::SupersededObservation { without_archive } => {
            json!({ "kind": "superseded-observation", "withoutArchive": without_archive })
        }
    }
}

/// The message of `row`, its content `held` when the row's own is held as that text.
fn typed_fields(row: &Map<String, Value>, held: Option<&mixdog_protocol::SharedText>) -> Result<AgentMessage, String> {
    let text = |key: &str| row.get(key).and_then(Value::as_str);
    let role = role_of(text("role").ok_or("a row without a role")?).ok_or_else(|| format!("a row of role {:?}", row.get("role").unwrap_or(&Value::Null)))?;
    let content = match held {
        Some(held) => Content::Text(held.clone()),
        None => content_of(row.get("content"))?,
    };
    let mut message = AgentMessage::user_content(content);
    message.message.role = role;
    message.message.tool_calls = calls_of(row.get("toolCalls"))?;
    message.message.tool_call_id = text("toolCallId").map(str::to_owned);
    // Node's tool result states a failure by its `toolKind` alone (`finalize.mjs`); an older row by `isError`.
    message.message.is_error = row.get("isError").and_then(Value::as_bool) == Some(true) || (role == Role::Tool && text("toolKind") == Some("error"));
    message.message.cache_tier = text("cacheTier").and_then(tier_of);
    message.message.thinking_blocks = row.get("thinkingBlocks").cloned();
    message.message.assistant_blocks = row.get("assistantBlocks").cloned();
    message.message.native_tool_search = row.get("nativeToolSearch").cloned();
    message.message.turn_reminder = text("turnReminder").map(str::to_owned);
    if let Some(replay) = row.get("providerReplay").filter(|r| r.is_object()) {
        message.message.push_replay(ProviderReplay {
            owner: ProviderId::from(str_of(replay, "provider").unwrap_or_default()),
            items: replay.get("items").cloned().unwrap_or(Value::Null),
        });
    }
    // `replayAccount`: `providerReplay.accountId ?? providerAccountId`.
    let replay_account = row.get("providerReplay").and_then(|replay| replay.get("accountId")).or_else(|| row.get("providerAccountId"));
    message.message.replay_account = replay_account.and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_owned);
    message.turn_reminder = message.message.turn_reminder.clone();
    message.stop_reason = text("stopReason").map(stop_of);
    message.tool_kind = text("toolKind").and_then(kind_of);
    if role == Role::Tool && message.tool_kind == Some(ToolKind::CacheHit) {
        message.message.scoped_cache_source = row.get("scopedCacheSource").and_then(|source| {
            Some(ScopedCacheSource { call_id: str_of(source, "callId")?.to_owned(), body_sha256: str_of(source, "bodySha256")?.to_owned() })
        });
    }
    message.tool_timing = timing_of(row.get("toolTiming"));
    message.provider_metadata = row.get("providerMetadata").cloned();
    message.ui_diff = text("uiDiff").map(str::to_owned);
    message.tool_meta = row.get("toolMeta").filter(|m| m.is_object()).cloned();
    message.agent_task_ids = row.get("agentTaskIds").and_then(Value::as_array).map(|ids| ids.iter().filter_map(|id| id.as_str().map(str::to_owned)).collect());
    match row.get("meta") {
        Some(Value::String(name)) => message.source = Some(source_of(name).ok_or_else(|| format!("meta source {name:?}"))?),
        Some(meta @ Value::Object(_)) => {
            if let Some(name) = str_of(meta, "source") {
                message.source = Some(source_of(name).ok_or_else(|| format!("meta.source {name:?}"))?);
            }
            message.attempt = meta.get("attempt").and_then(Value::as_u64).map(|n| n as u32);
            message.submission_ids =
                meta.get("submissionIds").and_then(Value::as_array).into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            message.message_id = meta.pointer("/transcript/messageId").and_then(Value::as_str).map(str::to_owned);
            message.originals_missing = meta.pointer("/transcript/originalImagesMissing").and_then(Value::as_u64).map_or(0, |n| n as u32);
            message.typed = meta.get("transcript").and_then(|transcript| transcript.get(TYPED)) == Some(&Value::Bool(true));
            message.effort = meta.get("effortConfiguration").and_then(EffortSnapshot::from_value);
            message.compact_stub = meta.get("compactStub").and_then(compact_stub_of);
        }
        _ => {}
    }
    Ok(message)
}

/// The message a stored row holds, with the row kept for writing it back.
pub fn message_of(row: &Value) -> Result<AgentMessage, String> {
    let stored = StoredRow::new(row.as_object().ok_or("a row without a role")?.clone());
    let mut message = typed_of(&stored)?;
    message.stored = Some(Arc::new(stored));
    Ok(message)
}

/// The message of a row [`message_of_owned`] read before, from the `stored` row it kept: the same message, its `stored`
/// the same row (shared). What a holder of the rows only (not their messages) reads them back with.
pub fn message_of_stored(stored: &Arc<StoredRow>) -> Result<AgentMessage, String> {
    let mut message = typed_of(stored)?;
    message.stored = Some(stored.clone());
    Ok(message)
}

/// [`message_of`] taking the row: the row becomes the message's `stored` as it is, with no copy (a turn reads its whole
/// context this way). A row that is not a message is handed back with the error.
pub fn message_of_owned(row: Value) -> Result<AgentMessage, (String, Value)> {
    let Value::Object(map) = row else { return Err(("a row without a role".to_owned(), row)) };
    // The row is read where it lies, so one that is no message goes back as it came; a text content cannot fail the
    // read, and is taken out of the row only once the rest of it has been read.
    let text = map.get("content").is_some_and(Value::is_string);
    match typed_fields(&map, text.then(mixdog_protocol::SharedText::default).as_ref()) {
        Ok(mut message) => {
            let stored = StoredRow::new(map);
            if let (_, Some(held)) = stored.parts() {
                message.message.content = Content::Text(held.clone());
            }
            message.stored = Some(Arc::new(stored));
            Ok(message)
        }
        Err(error) => Err((error, Value::Object(map))),
    }
}

fn set_or_remove(row: &mut Row, key: &str, value: Option<Value>) {
    match value {
        Some(value) => {
            row.insert(key.to_owned(), value);
        }
        None => {
            row.shift_remove(key);
        }
    }
}

/// The `meta` of `m` over the stored `base`, rewriting only the parts that differ from `was` (the row's own reading); `None`
/// when no part differs, so the stored `meta` stays as it is.
fn meta_row(m: &AgentMessage, base: Option<&Value>, was: Option<&AgentMessage>) -> Option<Option<Value>> {
    let mut meta = match base {
        Some(Value::Object(o)) => o.clone(),
        // A string `meta` is a bare source: the object form keeps it.
        Some(Value::String(source)) => Map::from_iter([("source".to_owned(), json!(source))]),
        _ => Map::new(),
    };
    let mut any = false;
    let mut changed = |same: &dyn Fn(&AgentMessage) -> bool| {
        let differs = was.is_none_or(|w| !same(w));
        any |= differs;
        differs
    };
    if changed(&|w| w.source == m.source) {
        set_or_remove(&mut meta, "source", m.source.map(|s| json!(source_name(s))));
        // The rows Compact writes in the runtime's name are marked synthetic, as Node marks them.
        if matches!(
            m.source,
            Some(
                Source::CompactContext
                    | Source::ActiveTurnContinuation
                    | Source::CompactExecutionRecovery
                    | Source::CompactSkillWindow
                    | Source::CompactSkillReload
                    | Source::CompactSkillRestore
                    | Source::CompactFileRestore
            )
        ) {
            meta.insert("synthetic".into(), json!(true));
        }
    }
    if changed(&|w| w.attempt == m.attempt) {
        set_or_remove(&mut meta, "attempt", m.attempt.map(|n| json!(n)));
    }
    if changed(&|w| w.submission_ids == m.submission_ids) {
        set_or_remove(&mut meta, "submissionIds", (!m.submission_ids.is_empty()).then(|| json!(m.submission_ids)));
    }
    if changed(&|w| w.message_id == m.message_id && w.originals_missing == m.originals_missing && w.transcript_meta == m.transcript_meta && w.typed == m.typed)
    {
        let mut transcript = meta.get("transcript").and_then(Value::as_object).cloned().unwrap_or_default();
        set_or_remove(&mut transcript, "messageId", m.message_id.as_ref().map(|id| json!(id)));
        set_or_remove(&mut transcript, "originalImagesMissing", (m.originals_missing != 0).then(|| json!(m.originals_missing)));
        for (key, value) in m.transcript_meta.as_ref().and_then(Value::as_object).into_iter().flatten() {
            transcript.entry(key.clone()).or_insert_with(|| value.clone());
        }
        set_or_remove(&mut transcript, TYPED, m.typed.then(|| json!(true)));
        set_or_remove(&mut meta, "transcript", (!transcript.is_empty()).then(|| Value::Object(transcript)));
    }
    if changed(&|w| w.effort == m.effort) {
        set_or_remove(&mut meta, "effortConfiguration", m.effort.as_ref().map(EffortSnapshot::to_value));
    }
    if changed(&|w| w.compact_stub == m.compact_stub) {
        set_or_remove(&mut meta, "compactStub", m.compact_stub.as_ref().map(compact_stub_value));
    }
    if !any {
        return None;
    }
    // A bare `hook` / `skill` source with nothing else is the string form.
    if base.is_none_or(Value::is_string) && meta.len() == 1 && matches!(m.source, Some(Source::Hook | Source::Skill)) {
        return Some(Some(json!(source_name(m.source.unwrap_or(Source::Hook)))));
    }
    Some((!meta.is_empty()).then_some(Value::Object(meta)))
}

fn replay_value(m: &AgentMessage, base: Option<&Value>) -> Option<Value> {
    let replay = m.message.provider_replay().first()?;
    let mut row = Map::new();
    row.insert("version".into(), json!(1));
    row.insert("provider".into(), json!(replay.owner.to_string()));
    row.insert("items".into(), replay.items.clone());
    for (key, value) in base.and_then(Value::as_object).into_iter().flatten() {
        if !row.contains_key(key) {
            row.insert(key.clone(), value.clone());
        }
    }
    Some(Value::Object(row))
}

/// A message without a stored row, in Node's key order for its role.
fn fresh_row(m: &AgentMessage) -> Row {
    let mut row = Map::new();
    row.insert("role".into(), json!(role_name(m.message.role)));
    row.insert("content".into(), content_row(&m.message.content));
    if !m.message.tool_calls.is_empty() {
        row.insert("toolCalls".into(), call_rows(&m.message.tool_calls, None));
    }
    set_or_remove(&mut row, "toolCallId", m.message.tool_call_id.as_ref().map(|v| json!(v)));
    if m.message.is_error && !(m.message.role == Role::Tool && m.tool_kind == Some(ToolKind::Error)) {
        row.insert("isError".into(), json!(true));
    }
    set_or_remove(&mut row, "cacheTier", m.message.cache_tier.map(|t| json!(tier_name(t))));
    set_or_remove(&mut row, "thinkingBlocks", m.message.thinking_blocks.clone());
    set_or_remove(&mut row, "assistantBlocks", m.message.assistant_blocks.clone());
    set_or_remove(&mut row, "providerReplay", replay_value(m, None));
    set_or_remove(&mut row, "providerMetadata", m.provider_metadata.clone());
    set_or_remove(&mut row, "nativeToolSearch", m.message.native_tool_search.clone());
    // The run sets the agent message's own field; the provider message carries it only once sent (`wire`).
    set_or_remove(&mut row, "turnReminder", m.turn_reminder.as_ref().filter(|t| !t.is_empty()).map(|v| json!(v)));
    set_or_remove(&mut row, "stopReason", m.stop_reason.as_ref().map(|s| json!(stop_name(s))));
    set_or_remove(&mut row, "toolKind", m.tool_kind.map(|k| json!(kind_name(k))));
    set_or_remove(&mut row, "scopedCacheSource", scoped_cache_source_row(&m.message.scoped_cache_source));
    set_or_remove(&mut row, "toolTiming", m.tool_timing.as_ref().map(timing_row));
    set_or_remove(&mut row, "uiDiff", m.ui_diff.as_ref().map(|v| json!(v)));
    set_or_remove(&mut row, "toolMeta", m.tool_meta.clone());
    set_or_remove(&mut row, "agentTaskIds", m.agent_task_ids.as_ref().map(|ids| json!(ids)));
    set_or_remove(&mut row, "meta", meta_row(m, None, None).flatten());
    row
}

fn scoped_cache_source_row(source: &Option<ScopedCacheSource>) -> Option<Value> {
    source.as_ref().map(|s| json!({ "callId": s.call_id, "bodySha256": s.body_sha256 }))
}

/// The row of `message`: its stored row with what the run changed written over it, or a fresh
/// row.
pub fn row_of(message: &AgentMessage) -> Value {
    let Some(base) = &message.stored else { return Value::Object(fresh_row(message)) };
    let Ok(was) = typed_of(base) else { return Value::Object(fresh_row(message)) };
    let (m, w) = (&message.message, &was.message);
    let (stored, held) = base.parts();
    let mut row = stored.clone();
    if m.role != w.role {
        row.insert("role".into(), json!(role_name(m.role)));
    }
    if m.content != w.content {
        match row.get_mut("content") {
            Some(Value::Object(envelope)) if is_envelope(envelope) => {
                let was = envelope.get("content").cloned().unwrap_or(Value::Null);
                envelope.insert("content".into(), envelope_body(&m.content, &was));
            }
            _ => {
                row.insert("content".into(), content_row(&m.content));
            }
        }
    } else if let Some(held) = held {
        row.insert("content".into(), Value::String(held.to_string()));
    }
    if m.tool_calls != w.tool_calls {
        set_or_remove(&mut row, "toolCalls", (!m.tool_calls.is_empty()).then(|| call_rows(&m.tool_calls, base.get("toolCalls"))));
    }
    if m.tool_call_id != w.tool_call_id {
        set_or_remove(&mut row, "toolCallId", m.tool_call_id.as_ref().map(|v| json!(v)));
    }
    if m.is_error != w.is_error {
        set_or_remove(&mut row, "isError", m.is_error.then(|| json!(true)));
    }
    if m.cache_tier != w.cache_tier {
        set_or_remove(&mut row, "cacheTier", m.cache_tier.map(|t| json!(tier_name(t))));
    }
    if m.thinking_blocks != w.thinking_blocks {
        set_or_remove(&mut row, "thinkingBlocks", m.thinking_blocks.clone());
    }
    if m.assistant_blocks != w.assistant_blocks {
        set_or_remove(&mut row, "assistantBlocks", m.assistant_blocks.clone());
    }
    if m.native_tool_search != w.native_tool_search {
        set_or_remove(&mut row, "nativeToolSearch", m.native_tool_search.clone());
    }
    if m.provider_replay() != w.provider_replay() {
        set_or_remove(&mut row, "providerReplay", replay_value(message, base.get("providerReplay")));
    }
    if message.turn_reminder != was.turn_reminder {
        set_or_remove(&mut row, "turnReminder", message.turn_reminder.as_ref().filter(|t| !t.is_empty()).map(|v| json!(v)));
    }
    if message.stop_reason != was.stop_reason {
        set_or_remove(&mut row, "stopReason", message.stop_reason.as_ref().map(|s| json!(stop_name(s))));
    }
    if message.tool_kind != was.tool_kind {
        set_or_remove(&mut row, "toolKind", message.tool_kind.map(|k| json!(kind_name(k))));
    }
    if m.scoped_cache_source != w.scoped_cache_source {
        set_or_remove(&mut row, "scopedCacheSource", scoped_cache_source_row(&m.scoped_cache_source));
    }
    if message.tool_timing != was.tool_timing {
        set_or_remove(&mut row, "toolTiming", message.tool_timing.as_ref().map(timing_row));
    }
    if message.provider_metadata != was.provider_metadata {
        set_or_remove(&mut row, "providerMetadata", message.provider_metadata.clone());
    }
    if message.ui_diff != was.ui_diff {
        set_or_remove(&mut row, "uiDiff", message.ui_diff.as_ref().map(|v| json!(v)));
    }
    if message.tool_meta != was.tool_meta {
        set_or_remove(&mut row, "toolMeta", message.tool_meta.clone());
    }
    if message.agent_task_ids != was.agent_task_ids {
        set_or_remove(&mut row, "agentTaskIds", message.agent_task_ids.as_ref().map(|ids| json!(ids)));
    }
    if let Some(meta) = meta_row(message, base.get("meta"), Some(&was)) {
        set_or_remove(&mut row, "meta", meta);
    }
    Value::Object(row)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup builds fixture trees")]
mod tests {
    use std::path::{Path, PathBuf};

    use super::*;

    fn rows_of(path: &Path) -> Option<(String, Vec<Value>)> {
        let text = std::fs::read_to_string(path).ok()?;
        let session: Value = serde_json::from_str(&text).ok()?;
        let rows = session.get("messages")?.as_array()?.clone();
        Some((text, rows))
    }

    /// The restart recovery's stored mark (`meta.restartRecovery`, FORMAT.md §5.2) comes back byte for byte, and no field of the
    /// provider's message carries it.
    #[test]
    fn the_recovery_mark_round_trips_and_stays_off_the_wire() {
        let row = json!({ "role": "tool", "content": "Cancelled", "toolCallId": "c1", "toolKind": "error", "meta": { "sentRequestTail": true, "restartRecovery": true } });
        let message = message_of(&row).unwrap();
        assert_eq!(row_of(&message), row);
        let sent = format!("{:?}", message.wire());
        assert!(!sent.contains("restartRecovery"), "{sent}");
    }

    /// A row read back from the `stored` row it kept is the message read from the row at first, and shares that row.
    #[test]
    fn a_message_read_back_from_its_stored_row_is_the_same_message() {
        let rows = [
            json!({ "role": "user", "content": "hi", "meta": { "transcript": { "messageId": "m1", "at": 1 } } }),
            json!({ "role": "assistant", "content": "looking", "toolCalls": [{ "id": "c1", "name": "read", "arguments": { "path": "x" } }], "stopReason": "tool_use", "extra": { "kept": [1, 2] } }),
            json!({ "role": "tool", "content": "Cancelled", "toolCallId": "c1", "toolKind": "error", "meta": { "sentRequestTail": true } }),
        ];
        for row in rows {
            let first = message_of_owned(row).expect("a message row");
            let stored = first.stored.clone().expect("the row is kept");
            let again = message_of_stored(&stored).expect("reads again");
            assert_eq!(again, first);
            assert!(Arc::ptr_eq(again.stored.as_ref().unwrap(), &stored), "the row is shared, not copied");
        }
    }

    /// A row's text is held once, whatever its length: the string of the row read is the message's content (moved, not
    /// copied), the kept row refers to it, and the row written back is the row read, key order included. A row that is no
    /// message is handed back as it came, its strings where they were.
    #[test]
    fn a_rows_text_is_held_once_by_the_message_and_its_kept_row() {
        for text in ["continue".to_owned(), "a long result ".repeat(100)] {
            let row = json!({ "role": "tool", "content": text, "toolCallId": "c1", "toolKind": "normal", "meta": { "sentRequestTail": true } });
            let (written, at) = (serde_json::to_string(&row).unwrap(), row["content"].as_str().unwrap().as_ptr());
            let message = message_of_owned(row).expect("a message row");
            let Content::Text(content) = &message.message.content else { panic!("text content") };
            let stored = message.stored.as_ref().expect("the row is kept");
            let (fields, held) = stored.parts();
            assert_eq!(content.as_str().as_ptr(), at, "the row's string is the content");
            assert!(held.is_some_and(|held| held.shares(content)), "the kept row holds no second copy");
            assert_eq!(fields.get("content"), Some(&Value::Null));
            assert!(message_of_stored(stored).is_ok_and(|again| again == message));
            assert_eq!(serde_json::to_string(&row_of(&message)).unwrap(), written);
        }
        let refused = json!({ "role": "narrator", "content": "a row of no known role" });
        let at = refused["content"].as_str().unwrap().as_ptr();
        let (_, back) = message_of_owned(refused.clone()).expect_err("not a message");
        assert_eq!(back, refused);
        let (_, back) = message_of_owned(refused).expect_err("not a message");
        assert_eq!(back["content"].as_str().unwrap().as_ptr(), at, "the refused row is the one handed in");
    }

    #[test]
    fn rows_round_trip_through_the_message() {
        let mut call =
            AgentMessage::assistant("looking", vec![ToolCall { id: "c1".into(), name: "echo".into(), arguments: json!({"a": 1}), native_type: None }]);
        call.stop_reason = Some(StopReason::ToolUse);
        call.message_id = Some("msg_1".into());
        let result = AgentMessage::tool_text("c1", "echo:{}", ToolKind::Normal);
        let user = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("see".into(), None)]));
        // A tool image with the size its tool reported (a capture, a rendered PDF page) and one without.
        let sized = |width, height| ContentPart::Image(ImageSource::Base64 { data: "iVBO".into(), mime_type: "image/png".into(), width, height });
        let mut image = AgentMessage::tool_text("c1", "", ToolKind::Normal);
        image.message.content = Content::Parts(vec![ContentPart::Text("page".into(), None), sized(Some(800), Some(600)), sized(None, None)]);
        for message in [call, result, image, user, AgentMessage::user("hi")] {
            let row = row_of(&message);
            let back = message_of(&row).expect("row");
            assert_eq!(row_of(&back), row);
            assert_eq!(back.message.role, message.message.role);
            assert_eq!(back.message.content, message.message.content);
            assert_eq!(back.message.tool_calls, message.message.tool_calls);
            assert_eq!(back.stop_reason, message.stop_reason);
        }
    }

    #[test]
    fn a_row_of_an_unknown_shape_is_an_error_not_a_dropped_message() {
        assert!(message_of(&json!({ "role": "narrator", "content": "x" })).is_err());
        assert!(message_of(&json!({ "role": "user", "content": [{ "type": "hologram" }] })).is_err());
    }

    /// A tool result's card diff is written into its row as Node's `uiDiff`, and read back.
    #[test]
    fn a_tool_rows_ui_diff_is_stored_in_its_body() {
        let mut message = AgentMessage::user_content(Content::Text("done".into()));
        message.message.role = Role::Tool;
        message.message.tool_call_id = Some("c1".into());
        message.ui_diff = Some("@@ -1 +1 @@".into());
        let row = row_of(&message);
        assert_eq!(row["uiDiff"], "@@ -1 +1 @@");
        assert_eq!(message_of(&row).unwrap().ui_diff.as_deref(), Some("@@ -1 +1 @@"));
    }

    /// A tool result's `toolMeta` is written into its row and read back.
    #[test]
    fn a_tool_rows_tool_meta_is_stored_in_its_body() {
        let mut message = AgentMessage::user_content(Content::Text("done".into()));
        message.message.role = Role::Tool;
        message.message.tool_call_id = Some("c1".into());
        let meta = json!({ "code": "visualize_owner", "missing": [], "ownerSessionId": "s1" });
        message.tool_meta = Some(meta.clone());
        let row = row_of(&message);
        assert_eq!(row["toolMeta"], meta);
        assert_eq!(message_of(&row).unwrap().tool_meta, Some(meta));
    }

    #[test]
    fn an_edited_tool_envelope_keeps_a_shape_the_reader_takes() {
        for (stored, want) in [
            (json!({ "content": [{ "type": "text", "text": "old" }] }), json!({ "content": [{ "type": "text", "text": "new" }] })),
            (json!({ "content": "old" }), json!({ "content": "new" })),
        ] {
            let row = json!({ "role": "tool", "toolCallId": "c1", "content": stored });
            let mut message = message_of(&row).unwrap();
            message.message.content = Content::Text("new".into());
            let back = row_of(&message);
            assert_eq!(back["content"], want);
            // A list envelope reads back as its one text part; a string envelope as text.
            let read = message_of(&back).unwrap().message.content;
            assert_eq!(
                read,
                if want["content"].is_array() { Content::Parts(vec![ContentPart::Text("new".into(), None)]) } else { Content::Text("new".into()) }
            );
        }
    }

    #[test]
    fn changing_one_meta_field_keeps_the_rest_as_stored() {
        let row = json!({ "role": "user", "content": "hi", "meta": { "attempt": 1, "submissionIds": [] } });
        let mut message = message_of(&row).unwrap();
        message.attempt = Some(2);
        assert_eq!(row_of(&message)["meta"], json!({ "attempt": 2, "submissionIds": [] }));
    }

    #[test]
    fn clearing_the_message_id_removes_it_from_the_row() {
        let row = json!({ "role": "user", "content": "hi", "meta": { "transcript": { "messageId": "m1", "appliedSkills": ["a"] } } });
        let mut message = message_of(&row).unwrap();
        message.message_id = None;
        let back = row_of(&message);
        assert_eq!(back["meta"], json!({ "transcript": { "appliedSkills": ["a"] } }));
        assert_eq!(message_of(&back).unwrap().message_id, None);
    }

    /// A message whose only change is whether a person typed it writes that into `meta.transcript`, the rest as stored.
    #[test]
    fn changing_only_typed_rewrites_the_transcript_mark() {
        let row = json!({ "role": "user", "content": "hi", "meta": { "transcript": { "messageId": "m1", "typed": true } } });
        let mut message = message_of(&row).unwrap();
        assert!(message.typed);
        message.typed = false;
        let back = row_of(&message);
        assert_eq!(back["meta"], json!({ "transcript": { "messageId": "m1" } }));
        assert!(!message_of(&back).unwrap().typed);

        let row = json!({ "role": "user", "content": "hi", "meta": { "attempt": 1 } });
        let mut message = message_of(&row).unwrap();
        message.typed = true;
        let back = row_of(&message);
        assert_eq!(back["meta"], json!({ "attempt": 1, "transcript": { "typed": true } }));
        assert!(message_of(&back).unwrap().typed);

        // A string `meta` is the bare source: the mark is added beside it, for the sources the string form shortens too.
        for source in ["steering", "hook", "skill"] {
            let row = json!({ "role": "user", "content": "hi", "meta": source });
            let mut message = message_of(&row).unwrap();
            message.typed = true;
            let back = row_of(&message);
            assert_eq!(back["meta"], json!({ "source": source, "transcript": { "typed": true } }), "{source}");
            let again = message_of(&back).unwrap();
            assert!(again.typed, "{source}");
            assert_eq!(again.source, message.source, "{source}");
        }
    }

    fn corpus() -> PathBuf {
        std::env::var_os("MIXDOG_MIGRATION_CORPUS").map(PathBuf::from).expect("MIXDOG_MIGRATION_CORPUS names the migration corpus")
    }
    /// Session files of the real corpus (v145 and dev146): `sess_*.json`, not the archived,
    /// deleted or backup copies.
    fn sessions() -> Vec<PathBuf> {
        let mut out = Vec::new();
        for dir in ["v145", "dev146"] {
            let Ok(entries) = std::fs::read_dir(corpus().join(dir).join("sessions")) else { continue };
            for entry in entries.flatten() {
                let name = entry.file_name().to_string_lossy().into_owned();
                if name.starts_with("sess_") && name.ends_with(".json") && !name.contains(".log.") && !name.contains(".compaction") {
                    out.push(entry.path());
                }
            }
        }
        out.sort();
        out
    }
    #[test]
    #[ignore = "release gate over the migration corpus (MIXDOG_MIGRATION_CORPUS)"]
    fn the_migration_corpus_round_trips_byte_for_byte() {
        let (mut files, mut messages) = (0, 0);
        for path in sessions() {
            let Some((text, rows)) = rows_of(&path) else { continue };
            // The row bytes are Node's only where this serializer writes what JSON.stringify did.
            let session: Value = serde_json::from_str(&text).unwrap();
            let compact = serde_json::to_string(&session).unwrap();
            let pretty = serde_json::to_string_pretty(&session).unwrap();
            assert!(compact == text.trim_end() || pretty == text.trim_end(), "{}: the file is not in a form this serializer reproduces", path.display());
            files += 1;
            for row in rows {
                let message = message_of(&row).unwrap_or_else(|e| panic!("{}: {e}: {row}", path.display()));
                let back = row_of(&message);
                assert_eq!(serde_json::to_string(&back).unwrap(), serde_json::to_string(&row).unwrap(), "{}", path.display());
                let mut edited = message.clone();
                edited.message.content = Content::Text("edited".into());
                let rewritten = row_of(&edited);
                // A tool result in its `{content}` envelope keeps the envelope.
                let mut want = row.as_object().unwrap().clone();
                match want.get_mut("content") {
                    Some(Value::Object(envelope)) => {
                        let text = envelope.get("content").is_some_and(Value::is_string);
                        envelope.insert("content".into(), if text { json!("edited") } else { json!([{ "type": "text", "text": "edited" }]) });
                    }
                    _ => {
                        want.insert("content".into(), json!("edited"));
                    }
                }
                assert_eq!(rewritten, Value::Object(want), "{}", path.display());
                messages += 1;
            }
        }
        assert!(files > 0 && messages > 0, "no corpus at {}", corpus().display());
        eprintln!("round-tripped {messages} messages of {files} sessions");
    }
    #[test]
    #[ignore = "release gate over the migration corpus (MIXDOG_MIGRATION_CORPUS)"]
    fn the_typed_fields_hold_everything_but_the_named_extras() {
        const EXTRAS: [&str; 10] =
            ["createdAt", "iterations", "toolCallsTotal", "usage", "emptyFinal", "hasThinkingContent", "contentBlockTypes", "ts", "toolTiming", "agentTaskIds"];
        let project = |row: &Value| -> Value {
            let mut row = row.as_object().unwrap().clone();
            for key in EXTRAS {
                row.shift_remove(key);
            }
            // An empty list of calls is the same as none.
            if row.get("toolCalls").is_some_and(|c| c.as_array().is_some_and(Vec::is_empty)) {
                row.shift_remove("toolCalls");
            }
            for call in row.get_mut("toolCalls").and_then(Value::as_array_mut).into_iter().flatten() {
                call.as_object_mut().unwrap().shift_remove("thoughtSignature");
            }
            if let Some(Value::Object(replay)) = row.get_mut("providerReplay") {
                replay.shift_remove("accountId");
                replay.shift_remove("requestContext");
            }
            if let Some(meta) = row.get_mut("meta") {
                if let Some(m) = meta.as_object() {
                    let mut kept = Map::new();
                    for key in ["source", "attempt", "submissionIds", "effortConfiguration"] {
                        if let Some(v) = m.get(key) {
                            kept.insert(key.into(), v.clone());
                        }
                    }
                    if let Some(id) = m.get("transcript").and_then(|t| t.get("messageId")) {
                        kept.insert("transcript".into(), json!({ "messageId": id }));
                    }
                    *meta = Value::Object(kept);
                }
            }
            // Content: a reference part's size and mime live in the store's facts.
            let strip = |parts: &mut Value| {
                for part in parts.as_array_mut().into_iter().flatten() {
                    if let Some(p) = part.as_object_mut() {
                        for key in ["sizeBytes", "mimeType", "width", "height"] {
                            p.shift_remove(key);
                        }
                    }
                }
            };
            if let Some(content) = row.get_mut("content") {
                if let Some(mut inner) = content.get("content").cloned() {
                    strip(&mut inner);
                    *content = inner;
                } else {
                    strip(content);
                }
            }
            Value::Object(row)
        };
        let mut messages = 0;
        for path in sessions() {
            let Some((_, rows)) = rows_of(&path) else { continue };
            for row in rows {
                let typed = typed_of(&StoredRow::new(row.as_object().expect("a row").clone())).unwrap();
                let fresh = Value::Object(fresh_row(&typed));
                let (mut want, mut got) = (project(&row), project(&fresh));
                for side in [&mut want, &mut got] {
                    if side.get("meta").is_some_and(|m| m.as_object().is_some_and(Map::is_empty)) {
                        side.as_object_mut().unwrap().shift_remove("meta");
                    }
                }
                assert_eq!(got, want, "{}: {row}", path.display());
                messages += 1;
            }
        }
        assert!(messages > 0);
    }

    /// Files steered into a running turn become a row through their typed parts: each keeps its own path and size.
    #[test]
    fn a_row_made_from_its_content_keeps_where_each_file_was_picked() {
        let file = |name: &str, path: &str| json!({ "type": "file", "attachmentRef": "a".repeat(64), "mimeType": "application/pdf", "filename": name, "sourcePath": path, "sizeBytes": 9 });
        let sent = json!([{ "type": "text", "text": "see" }, file("a.pdf", "/p/a.pdf"), file("b.pdf", "/p/b.pdf")]);
        let mut row = row_of(&AgentMessage::user_content(content_from_value(&sent).expect("parts")));
        assert_eq!(row["content"][1].get("sourcePath"), None);
        keep_file_fields(&mut row, &sent);
        assert_eq!((&row["content"][1]["sourcePath"], &row["content"][2]["sourcePath"]), (&json!("/p/a.pdf"), &json!("/p/b.pdf")));
        assert_eq!(row["content"][2]["sizeBytes"], json!(9));
    }

    /// A reference part keeps its object as Node stores it, through the row and into the wire
    /// message, whose lowering carries the text only.
    #[test]
    fn a_reference_parts_object_survives_the_row_and_stays_off_the_wire() {
        let media = json!({ "kind": "pdf_pages", "pages": [1, 2], "path": "/p/a.pdf" }).as_object().unwrap().clone();
        let files =
            json!({ "kind": "files", "files": [{ "attachmentRef": "r", "name": "a.pdf", "mimeType": "application/pdf", "sizeBytes": 1, "path": "/p/a.pdf" }] })
                .as_object()
                .unwrap()
                .clone();
        for meta in [media, files] {
            let message = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("ref".into(), Some(meta.clone()))]));
            let row = row_of(&message);
            assert_eq!(row["content"][0]["attachmentReference"], Value::Object(meta.clone()));
            let back = message_of(&row).unwrap();
            assert_eq!(back.message.content, message.message.content);
            let Content::Parts(parts) = &back.wire().content else { panic!("parts") };
            assert_eq!(parts, &vec![ContentPart::Text("ref".into(), Some(meta))]);
        }
    }

    /// A file sent by its path reads as the text that names it, and is written back as the file: the card, a resend and a
    /// fork still have the attachment.
    #[test]
    fn a_file_sent_by_its_path_is_text_to_the_model_and_the_file_in_the_row() {
        for part in [
            json!({ "type": "file", "attachmentRef": "a".repeat(64), "mimeType": "application/pdf", "filename": "b.pdf", "sourcePath": "/p/b.pdf", "reference": "[kept: /p/b.pdf]" }),
            json!({ "type": "text", "textKind": "paste", "attachmentRef": "b".repeat(64), "sizeBytes": 9, "reference": "[kept: /files/b]" }),
        ] {
            let row = json!({ "role": "user", "content": [{ "type": "text", "text": "see" }, part] });
            let message = message_of(&row).unwrap();
            let Content::Parts(parts) = &message.wire().content else { panic!("parts") };
            assert!(matches!(&parts[1], ContentPart::Text(text, Some(_)) if part["reference"] == json!(text)), "{parts:?}");
            let fresh = AgentMessage::user_content(message.message.content.clone());
            assert_eq!(row_of(&fresh)["content"], row["content"]);
        }
    }
}
