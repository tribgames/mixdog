use std::collections::HashMap;
use std::collections::HashSet;

use crate::providers::file_text::{FileKind, file_decoded_text, file_fallback_text, file_kind};
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::Role;
use mixdog_protocol::ProviderId;
use mixdog_protocol::tool_call_ids;
use mixdog_protocol::tool_call_ids::ANTHROPIC_IDS;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

const ERROR_RESULT_EMPTY_TEXT: &str = "[error result had no text; its attached content follows this block]";
const ERROR_RESULT_MEDIA_NOTE: &str = "[attached screenshot/media for this failed call follows this block]";
const MISSING_RESULT_TEXT: &str = mixdog_core_api::domain::provider::MISSING_TOOL_RESULT;

pub(crate) fn text_block(text: String) -> Value {
    let mut block = Map::with_capacity(2);
    block.insert("type".into(), Value::String("text".into()));
    block.insert("text".into(), Value::String(text));
    Value::Object(block)
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum WireContent {
    Text(String),
    Blocks(Vec<Value>),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WireMessage {
    pub role: &'static str,
    pub content: WireContent,
    /// Set on an effort control message: an empty `system` turn carrying the
    /// `output_config` that takes effect from there.
    pub output_config: Option<Value>,
    /// A turn-scoped `system` message (`clear_at: "next_user_message"`): a tail reminder that rides the turn it
    /// was sent with.
    pub clear_at: bool,
    /// Assistant only (Node's `TURN_REMINDER` symbol): the tail reminder the request that produced this turn
    /// carried; the turn-scoped layout re-sends it right before the turn. Never on the wire itself.
    pub turn_reminder: Option<String>,
}

impl WireMessage {
    pub(crate) fn new(role: &'static str, content: WireContent) -> Self {
        Self { role, content, output_config: None, clear_at: false, turn_reminder: None }
    }

    /// A lowered assistant turn, with the reminder its request carried.
    fn assistant(message: &Message, content: WireContent) -> Self {
        let mut wire = Self::new("assistant", content);
        wire.turn_reminder = message.turn_reminder.as_deref().filter(|text| !text.is_empty()).map(str::to_owned);
        wire
    }

    pub(crate) fn into_json(self) -> Value {
        let content = wire_to_json(self.content);
        let mut message = Map::with_capacity(2 + usize::from(self.clear_at) + usize::from(self.output_config.is_some()));
        message.insert("role".into(), Value::String(self.role.into()));
        if self.clear_at {
            message.insert("clear_at".into(), Value::String("next_user_message".into()));
        }
        message.insert("content".into(), content);
        if let Some(output_config) = self.output_config {
            message.insert("output_config".into(), output_config);
        }
        Value::Object(message)
    }

    #[cfg(test)]
    pub(crate) fn to_json(&self) -> Value {
        self.clone().into_json()
    }

    fn user_blocks(&self) -> Option<&Vec<Value>> {
        match (&self.role, &self.content) {
            (&"user", WireContent::Blocks(blocks)) => Some(blocks),
            _ => None,
        }
    }

    fn user_blocks_mut(&mut self) -> Option<&mut Vec<Value>> {
        match (&self.role, &mut self.content) {
            (&"user", WireContent::Blocks(blocks)) => Some(blocks),
            _ => None,
        }
    }
}

fn is_blank(text: &str) -> bool {
    text.trim().is_empty()
}

fn block_type(block: &Value) -> Option<&str> {
    block.get("type").and_then(Value::as_str)
}

// Tool-call ids at the wire

/// id → wire id for every id Anthropic would refuse. A valid id passes
/// unchanged; a call and its result always map to the same stand-in.
fn wire_id_map(messages: &[Message]) -> HashMap<String, String> {
    let ids = messages.iter().flat_map(|message| {
        let calls = (message.role == Role::Assistant).then_some(message.tool_calls.as_slice()).into_iter().flatten().map(|call| call.id.as_str());
        let result = (message.role == Role::Tool).then_some(message.tool_call_id.as_deref()).flatten().into_iter();
        calls.chain(result)
    });
    tool_call_ids::wire_id_map(ids, ANTHROPIC_IDS)
}

// Content parts

fn data_url_parts(url: &str) -> Option<(&str, &str)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let mime = meta.strip_suffix(";base64")?;
    Some((mime, data))
}

/// `normalizeAnthropicPart` for a file: a PDF is a base64 document block, a text file a text document block, any other
/// file its extracted text or its description.
fn file_block(filename: Option<&str>, mime_type: &str, data: &str) -> Value {
    let title = filename.filter(|t| !t.is_empty());
    match file_kind(mime_type, data, filename) {
        FileKind::Pdf => {
            let mut source = Map::with_capacity(3);
            source.insert("type".into(), Value::String("base64".into()));
            source.insert("media_type".into(), Value::String("application/pdf".into()));
            source.insert("data".into(), Value::String(data.to_owned()));
            document_block(Value::Object(source), title)
        }
        FileKind::Text => {
            let mut source = Map::with_capacity(3);
            source.insert("type".into(), Value::String("text".into()));
            source.insert("media_type".into(), Value::String("text/plain".into()));
            source.insert("data".into(), Value::String(file_decoded_text(data)));
            document_block(Value::Object(source), title)
        }
        _ => text_block(file_fallback_text(filename, mime_type, data)),
    }
}

fn part_to_block(part: &ContentPart) -> Value {
    match part {
        ContentPart::Text(text, _) => json!({ "type": "text", "text": text }),
        // An image's media type is the one its bytes have: `prepare_images` set it before the request was built.
        ContentPart::Image(ImageSource::Base64 { data, mime_type, .. }) => json!({
            "type": "image",
            "source": { "type": "base64", "media_type": mime_type, "data": data },
        }),
        ContentPart::Image(ImageSource::Url(url)) => match data_url_parts(url) {
            Some((mime, data)) => json!({
                "type": "image",
                "source": { "type": "base64", "media_type": mime, "data": data },
            }),
            None => json!({ "type": "image", "source": { "type": "url", "url": url } }),
        },
        ContentPart::Image(ImageSource::FileId(file_id)) => json!({
            "type": "image",
            "source": { "type": "file", "file_id": file_id },
        }),
        ContentPart::File { source, mime_type, filename, .. } => {
            use mixdog_core_api::domain::provider::BinarySource;
            match source {
                BinarySource::Base64(data) => file_block(filename.as_deref(), mime_type, data),
                // The product path reads a stored file before the request is built; one still a
                // reference here could not be (`unavailableAttachmentText`).
                BinarySource::AttachmentRef(_) => {
                    let name = filename.as_deref().and_then(|f| f.rsplit(['/', '\\']).next()).unwrap_or("");
                    let label = [name, mime_type.as_str(), "file"].into_iter().find(|v| !v.is_empty()).unwrap_or("file");
                    text_block(format!("[attachment unavailable: {label}]"))
                }
            }
        }
        ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, title } => file_block(title.as_deref(), media_type, data),
        ContentPart::Document { source: DocumentSource::Text { media_type, data }, title } => {
            document_block(json!({ "type": "text", "media_type": media_type.as_deref().unwrap_or("text/plain"), "data": data }), title.as_deref())
        }
        ContentPart::Document { source: DocumentSource::Content(content), title } => {
            document_block(json!({ "type": "content", "content": content }), title.as_deref())
        }
    }
}

fn document_block(source: Value, title: Option<&str>) -> Value {
    let mut block = Map::with_capacity(2 + usize::from(title.is_some()));
    block.insert("type".into(), Value::String("document".into()));
    block.insert("source".into(), source);
    if let Some(title) = title {
        block.insert("title".into(), Value::String(title.to_owned()));
    }
    Value::Object(block)
}

fn normalize_content(content: &Content) -> WireContent {
    match content {
        Content::Text(text) => WireContent::Text(text.to_string()),
        Content::Parts(parts) => WireContent::Blocks(parts.iter().map(part_to_block).collect()),
    }
}

/// The text of an assistant message (parts joined).
fn assistant_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) => Some(text.as_str()),
                _ => None,
            })
            .collect(),
    }
}

fn is_blank_content(content: &Content) -> bool {
    match content {
        Content::Text(text) => is_blank(text),
        Content::Parts(parts) => parts.is_empty(),
    }
}

fn wire_to_json(content: WireContent) -> Value {
    match content {
        WireContent::Text(text) => Value::String(text),
        WireContent::Blocks(blocks) => Value::Array(blocks),
    }
}

// Tool results

/// An `is_error` tool result may hold only text: media is hoisted out as
/// sibling blocks of the same user message.
fn split_error_content(content: WireContent) -> (WireContent, Vec<Value>) {
    let WireContent::Blocks(blocks) = content else {
        return (content, Vec::new());
    };
    let has_hoisted = blocks.iter().any(|block| !(block_type(block) == Some("text") && block.get("text").is_some_and(Value::is_string)) && block.is_object());
    if !has_hoisted {
        return (WireContent::Blocks(blocks), Vec::new());
    }
    let mut text = String::new();
    let mut hoisted = Vec::new();
    for block in blocks {
        if block_type(&block) == Some("text")
            && let Some(part) = block.get("text").and_then(Value::as_str)
        {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                if !text.is_empty() {
                    text.push_str("\n\n");
                }
                text.push_str(trimmed);
            }
        } else if block.is_object() {
            hoisted.push(block);
        }
    }
    if text.is_empty() {
        text.push_str(ERROR_RESULT_EMPTY_TEXT);
    } else {
        text.push_str("\n\n");
        text.push_str(ERROR_RESULT_MEDIA_NOTE);
    }
    (WireContent::Blocks(vec![text_block(text)]), hoisted)
}

fn tool_references(message: &Message, own_provider: &str) -> Vec<String> {
    let Some(native) = &message.native_tool_search else {
        return Vec::new();
    };
    let provider = native.get("provider").and_then(Value::as_str).unwrap_or("").to_lowercase();
    let usable_provider = provider.is_empty() || provider == "anthropic" || provider == "anthropic-oauth" || provider == own_provider;
    if !usable_provider {
        return Vec::new();
    }
    native
        .get("toolReferences")
        .and_then(Value::as_array)
        .map(|names| names.iter().filter_map(Value::as_str).map(|n| n.trim().to_owned()).filter(|n| !n.is_empty()).collect())
        .unwrap_or_default()
}

fn tool_result_content(message: &Message, references: &[String], available: &HashSet<String>) -> (WireContent, Vec<Value>) {
    let usable: Vec<&String> = references.iter().filter(|n| available.contains(*n)).collect();
    if !usable.is_empty() {
        let refs = WireContent::Blocks(usable.iter().map(|name| json!({ "type": "tool_reference", "tool_name": name })).collect());
        // Anthropic rejects non-tool_reference blocks inside a tool_reference tool_result, so summary text travels as a sibling block.
        let siblings = sibling_blocks(normalize_content(&message.content));
        return (refs, siblings);
    }
    let normalized = normalize_content(&message.content);
    if references.is_empty() {
        return (normalized, Vec::new());
    }
    let content = match normalized {
        WireContent::Text(text) if !is_blank(&text) => WireContent::Text(text),
        WireContent::Blocks(blocks) if !blocks.is_empty() => WireContent::Blocks(blocks),
        _ => WireContent::Blocks(vec![text_block(format!("[tool references dropped - no longer available: {}]", references.join(", ")))]),
    };
    (content, Vec::new())
}

// Folding of user text into the trailing tool result

fn has_foldable_tool_result_tail(result: &[WireMessage]) -> bool {
    let Some(tail) = result.last().and_then(WireMessage::user_blocks).and_then(|blocks| blocks.last()) else {
        return false;
    };
    if block_type(tail) != Some("tool_result") {
        return false;
    }
    !tail.get("content").and_then(Value::as_array).is_some_and(|inner| inner.iter().any(|b| block_type(b) == Some("tool_reference")))
}

/// `true` when the text was folded (the caller must not push the message).
fn fold_user_text_into_tool_result_tail(result: &mut [WireMessage], content: &WireContent) -> bool {
    if !has_foldable_tool_result_tail(result) {
        return false;
    }
    let Some(texts) = foldable_texts(content) else {
        return false;
    };
    if texts.is_empty() {
        return true;
    }
    let Some(tail) = result.last_mut().and_then(WireMessage::user_blocks_mut).and_then(|blocks| blocks.last_mut()) else {
        return false;
    };
    append_text_to_tool_result(tail, texts.join("\n\n"))
}

fn foldable_texts(content: &WireContent) -> Option<Vec<&str>> {
    match content {
        WireContent::Text(text) => {
            let trimmed = text.trim();
            Some(if trimmed.is_empty() { Vec::new() } else { vec![trimmed] })
        }
        WireContent::Blocks(parts) => {
            let mut texts = Vec::new();
            for part in parts {
                match (block_type(part), part.get("text").and_then(Value::as_str)) {
                    (Some("text"), Some(text)) => {
                        let trimmed = text.trim();
                        if !trimmed.is_empty() {
                            texts.push(trimmed);
                        }
                    }
                    _ => return None,
                }
            }
            Some(texts)
        }
    }
}

fn append_text_to_tool_result(tail: &mut Value, joined: String) -> bool {
    match tail.get_mut("content") {
        Some(Value::String(existing)) => {
            if is_blank(existing) {
                *existing = joined;
            } else {
                existing.push_str("\n\n");
                existing.push_str(&joined);
            }
            true
        }
        Some(Value::Array(inner)) => {
            let appended = match inner.last_mut() {
                Some(prev) if block_type(prev) == Some("text") => match prev.get_mut("text") {
                    Some(Value::String(text)) => {
                        text.push_str("\n\n");
                        text.push_str(&joined);
                        true
                    }
                    _ => false,
                },
                _ => false,
            };
            if !appended {
                inner.push(text_block(joined));
            }
            true
        }
        _ => false,
    }
}

/// Sibling blocks of a user message that follows an already-sent tool-result
/// tail; blank text is dropped.
fn sibling_blocks(content: WireContent) -> Vec<Value> {
    match content {
        WireContent::Text(text) => {
            if is_blank(&text) {
                Vec::new()
            } else {
                vec![text_block(text)]
            }
        }
        WireContent::Blocks(mut blocks) => {
            blocks.retain(|b| !(block_type(b) == Some("text") && b.get("text").and_then(Value::as_str).is_some_and(is_blank)));
            blocks
        }
    }
}

/// Whether `content` ends with text.
fn ends_with_text(content: &WireContent) -> bool {
    match content {
        WireContent::Text(text) => !is_blank(text),
        WireContent::Blocks(blocks) => blocks.last().is_some_and(|b| block_type(b) == Some("text")),
    }
}

/// Opens the first block with a paragraph break when it is text: Anthropic joins the text blocks of one user turn
/// (consecutive user messages are one turn) with nothing between them.
fn break_before(blocks: &mut [Value]) {
    let Some(first) = blocks.first_mut().filter(|block| block_type(block) == Some("text")) else {
        return;
    };
    if let Some(Value::String(text)) = first.get_mut("text") {
        text.insert_str(0, "\n\n");
    }
}

/// [`break_before`] for a message's content.
fn after_paragraph_break(content: WireContent) -> WireContent {
    match content {
        WireContent::Text(mut text) => {
            text.insert_str(0, "\n\n");
            WireContent::Text(text)
        }
        WireContent::Blocks(mut blocks) => {
            break_before(&mut blocks);
            WireContent::Blocks(blocks)
        }
    }
}

// Lowering

pub(crate) struct LowerContext<'a> {
    /// Owner of the replay envelopes this wire reads.
    pub owner: &'a ProviderId,
    /// The provider name used to recognise its own tool references.
    pub own_provider: &'a str,
    /// Names of the tools this request ships.
    pub available_tools: &'a HashSet<String>,
}

fn already_sent(message: &Message) -> bool {
    message.source == Some(MessageSource::StreamCutRecovery) || message.sent_request_tail
}

fn push_tool_result(result: &mut Vec<WireMessage>, message: &Message, cx: &LowerContext<'_>, wire_id: &dyn Fn(&str) -> String) {
    let references = tool_references(message, cx.own_provider);
    let (content, mut siblings) = tool_result_content(message, &references, cx.available_tools);
    let (content, hoisted) = if message.is_error { split_error_content(content) } else { (content, Vec::new()) };
    siblings.extend(hoisted);
    let tool_use_id = message.tool_call_id.as_deref().map(wire_id).unwrap_or_default();
    let mut map = Map::with_capacity(3 + usize::from(message.is_error));
    map.insert("type".into(), Value::String("tool_result".into()));
    map.insert("tool_use_id".into(), Value::String(tool_use_id));
    map.insert("content".into(), wire_to_json(content));
    if message.is_error {
        map.insert("is_error".into(), Value::Bool(true));
    }
    let block = Value::Object(map);
    match result.last_mut().and_then(WireMessage::user_blocks_mut) {
        Some(blocks) => {
            if blocks.iter().any(|b| block_type(b) == Some("text")) {
                break_before(&mut siblings);
            }
            blocks.push(block);
            blocks.extend(siblings);
        }
        None => {
            let mut blocks = vec![block];
            blocks.extend(siblings);
            result.push(WireMessage::new("user", WireContent::Blocks(blocks)));
        }
    }
}

pub(crate) fn lower_messages(messages: &[Message], cx: &LowerContext<'_>) -> Vec<WireMessage> {
    // An open call is closed as a message, before the lowering: the text that follows meets its result exactly as it
    // does once the repair has stored that result's row.
    let messages = &*mixdog_core_api::domain::provider::close_open_calls(messages);
    let ids = wire_id_map(messages);
    let wire_id = |id: &str| ids.get(id).cloned().unwrap_or_else(|| id.to_owned());
    let mut result: Vec<WireMessage> = Vec::new();
    // Indices of tool-result user messages a request already carried.
    let mut sent: HashSet<usize> = HashSet::new();
    let mut after_dropped_final = false;
    // The lowered messages end with text the next user message of the same turn runs into.
    let mut text_tail = false;
    for message in messages {
        if message.role == Role::System {
            continue;
        }
        let turn_boundary = after_dropped_final;
        after_dropped_final = false;
        if message.role == Role::Assistant
            && let Some(blocks) = assistant_blocks(message, cx, &wire_id)
        {
            result.push(WireMessage::assistant(message, WireContent::Blocks(blocks)));
            text_tail = false;
            continue;
        }
        if message.role == Role::Tool {
            push_tool_result(&mut result, message, cx, &wire_id);
            if already_sent(message) {
                sent.insert(result.len() - 1);
            }
            text_tail = result.last().is_some_and(|m| ends_with_text(&m.content));
            continue;
        }
        let is_user = matches!(message.role, Role::User | Role::Developer);
        let steering = message.source == Some(MessageSource::Steering);
        let users_words = is_user && (message.typed || steering || message.source == Some(MessageSource::Prompt));
        // Words a person typed open apart from the text before them in their turn. A message without that record (one stored
        // before it existed, or the runtime's) keeps the bytes it was first sent with.
        let opens_apart = message.typed && text_tail;
        // Text after a tool result a request already carried joins that user
        // message as sibling blocks: folding would rewrite a cached block.
        if is_user
            && !steering
            && let Some(last) = result.len().checked_sub(1)
            && sent.contains(&last)
        {
            let mut siblings = sibling_blocks(normalize_content(&message.content));
            if opens_apart {
                break_before(&mut siblings);
            }
            if let Some(end) = siblings.last() {
                text_tail = block_type(end) == Some("text");
            }
            if let Some(blocks) = result[last].user_blocks_mut() {
                blocks.extend(siblings);
            }
            continue;
        }
        // Text right after a tool result belongs to it, except words a record
        // names the user's own: folded, they read as tool output.
        let mut pre_normalized = None;
        if is_user && !users_words && !turn_boundary && has_foldable_tool_result_tail(&result) {
            let content = normalize_content(&message.content);
            if fold_user_text_into_tool_result_tail(&mut result, &content) {
                if already_sent(message) {
                    sent.insert(result.len() - 1);
                }
                text_tail = false;
                continue;
            }
            pre_normalized = Some(content);
        }
        if message.role == Role::Assistant && is_blank_content(&message.content) {
            after_dropped_final = true;
            continue;
        }
        if message.role == Role::Assistant {
            result.push(WireMessage::assistant(message, normalize_content(&message.content)));
            text_tail = false;
            continue;
        }
        let mut content = pre_normalized.unwrap_or_else(|| normalize_content(&message.content));
        if opens_apart {
            content = after_paragraph_break(content);
        }
        text_tail = ends_with_text(&content);
        result.push(WireMessage::new("user", content));
    }
    sanitize_content_pairs(result)
}

/// The block list of an assistant turn that carries structure (replay,
/// ordered blocks, thinking blocks or tool calls); `None` for a plain one.
fn assistant_blocks(message: &Message, cx: &LowerContext<'_>, wire_id: &dyn Fn(&str) -> String) -> Option<Vec<Value>> {
    let mut replay: Vec<Value> = Vec::new();
    for envelope in message.replay_for(cx.owner) {
        match &envelope.items {
            Value::Array(items) => replay.extend(items.iter().cloned()),
            Value::Null => {}
            other => replay.push(other.clone()),
        }
    }
    let ordered = message.assistant_blocks.as_ref().and_then(Value::as_array);
    let thinking = message.thinking_blocks.as_ref().and_then(Value::as_array);
    if !replay.is_empty() {
        return Some(replay);
    }
    if let Some(blocks) = ordered
        && !blocks.is_empty()
    {
        return Some(blocks.clone());
    }
    if message.tool_calls.is_empty() && thinking.is_none_or(|t| t.is_empty()) {
        return None;
    }
    // Thinking blocks come back unmodified and ahead of the tool calls.
    let mut blocks: Vec<Value> = thinking.into_iter().flatten().filter(|b| b.is_object()).cloned().collect();
    let text = assistant_text(&message.content);
    if !is_blank(&text) {
        blocks.push(text_block(text));
    }
    for call in &message.tool_calls {
        let mut tool_use = Map::with_capacity(4);
        tool_use.insert("type".into(), Value::String("tool_use".into()));
        tool_use.insert("id".into(), Value::String(wire_id(&call.id)));
        tool_use.insert("name".into(), Value::String(call.name.clone()));
        tool_use.insert("input".into(), call.arguments.clone());
        blocks.push(Value::Object(tool_use));
    }
    Some(blocks)
}

// Tool-pair repair (final)

fn strip_orphan_tool_results(message: &mut WireMessage, allowed: &HashSet<String>) {
    let Some(blocks) = message.user_blocks_mut() else {
        return;
    };
    blocks.retain(|b| {
        if block_type(b) != Some("tool_result") {
            return true;
        }
        match b.get("tool_use_id").and_then(Value::as_str) {
            Some(id) if !id.is_empty() => !allowed.is_empty() && allowed.contains(id),
            _ => false,
        }
    });
}

fn tool_use_ids(message: &WireMessage) -> Vec<String> {
    match (&message.role, &message.content) {
        (&"assistant", WireContent::Blocks(blocks)) => blocks
            .iter()
            .filter(|b| block_type(b) == Some("tool_use"))
            .filter_map(|b| b.get("id").and_then(Value::as_str))
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .collect(),
        _ => Vec::new(),
    }
}

fn missing_tool_result_block(id: &str) -> Value {
    json!({
        "type": "tool_result",
        "tool_use_id": id,
        "content": MISSING_RESULT_TEXT,
        "is_error": true,
    })
}

fn sanitize_content_pairs(messages: Vec<WireMessage>) -> Vec<WireMessage> {
    let mut out: Vec<WireMessage> = Vec::with_capacity(messages.len());
    let mut pending: HashSet<String> = HashSet::new();
    let mut iter = messages.into_iter().peekable();
    while let Some(mut message) = iter.next() {
        if let Some(had_results) = message.user_blocks().map(|blocks| blocks.iter().any(|b| block_type(b) == Some("tool_result"))) {
            strip_orphan_tool_results(&mut message, &pending);
            if had_results {
                pending.clear();
            }
        }
        if message.role == "assistant"
            && let WireContent::Blocks(blocks) = &mut message.content
        {
            blocks.retain(|b| !(block_type(b) == Some("tool_use") && b.get("id").and_then(Value::as_str).is_none_or(str::is_empty)));
        }
        if message.user_blocks().is_some_and(Vec::is_empty) {
            continue;
        }
        let ids = tool_use_ids(&message);
        let is_assistant_blocks = message.role == "assistant" && matches!(message.content, WireContent::Blocks(_));
        out.push(message);
        if !is_assistant_blocks {
            continue;
        }
        pending.clear();
        if ids.is_empty() {
            continue;
        }
        pending.extend(ids.iter().cloned());
        match iter.peek_mut() {
            Some(next) if next.user_blocks().is_some() => {
                strip_orphan_tool_results(next, &pending);
                let stubs: Vec<Value> = {
                    let answered: HashSet<&str> = next
                        .user_blocks()
                        .into_iter()
                        .flatten()
                        .filter(|b| block_type(b) == Some("tool_result"))
                        .filter_map(|b| b.get("tool_use_id").and_then(Value::as_str))
                        .filter(|id| !id.is_empty())
                        .collect();
                    ids.iter().filter(|id| !answered.contains(id.as_str())).map(|id| missing_tool_result_block(id)).collect()
                };
                lead_with_tool_results(next, stubs);
            }
            _ => {
                let stubs: Vec<Value> = ids.iter().map(|id| missing_tool_result_block(id)).collect();
                if !stubs.is_empty() {
                    out.push(WireMessage::new("user", WireContent::Blocks(stubs)));
                }
            }
        }
    }
    out
}

/// Tool results lead the user message that answers a tool use.
fn lead_with_tool_results(message: &mut WireMessage, mut stubs: Vec<Value>) {
    let Some(blocks) = message.user_blocks_mut() else {
        return;
    };
    if stubs.is_empty() && !blocks.iter().skip_while(|b| block_type(b) == Some("tool_result")).any(|b| block_type(b) == Some("tool_result")) {
        return;
    }
    let (results, others): (Vec<Value>, Vec<Value>) = std::mem::take(blocks).into_iter().partition(|b| block_type(b) == Some("tool_result"));
    stubs.reserve(results.len() + others.len());
    stubs.extend(results);
    stubs.extend(others);
    *blocks = stubs;
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::ToolCall;

    use super::*;

    fn image_part(data: &str) -> ContentPart {
        ContentPart::Image(ImageSource::Base64 { data: data.into(), mime_type: "image/png".into(), width: None, height: None })
    }

    fn image_block(data: &str) -> Value {
        json!({ "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": data } })
    }

    #[test]
    fn wire_message_into_json_preserves_exact_wire_key_order() {
        let mut reminder = WireMessage::new("system", WireContent::Blocks(vec![text_block("tail".into())]));
        reminder.clear_at = true;
        let mut control = WireMessage::new("system", WireContent::Blocks(Vec::new()));
        control.output_config = Some(json!({ "effort": "high" }));
        let mut both = WireMessage::new("system", WireContent::Blocks(vec![text_block("x".into())]));
        both.clear_at = true;
        both.output_config = Some(json!({ "effort": "medium" }));
        let cases = [
            (WireMessage::new("user", WireContent::Text("hello".into())), r#"{"role":"user","content":"hello"}"#),
            (
                WireMessage::new("user", WireContent::Blocks(vec![image_block("QUFB")])),
                r#"{"role":"user","content":[{"type":"image","source":{"type":"base64","media_type":"image/png","data":"QUFB"}}]}"#,
            ),
            (reminder, r#"{"role":"system","clear_at":"next_user_message","content":[{"type":"text","text":"tail"}]}"#),
            (control, r#"{"role":"system","content":[],"output_config":{"effort":"high"}}"#),
            (both, r#"{"role":"system","clear_at":"next_user_message","content":[{"type":"text","text":"x"}],"output_config":{"effort":"medium"}}"#),
        ];
        for (case, expected) in cases {
            assert_eq!(case.to_json().to_string(), expected);
            assert_eq!(case.into_json().to_string(), expected);
        }
    }

    #[test]
    fn sanitize_content_pairs_repairs_orphans_stubs_and_tool_result_ordering() {
        let img = image_block("QUFB");
        let input = vec![
            WireMessage::new("user", WireContent::Blocks(vec![json!({ "type": "tool_result", "tool_use_id": "orphan_0", "content": "x" })])),
            WireMessage::new(
                "assistant",
                WireContent::Blocks(vec![
                    json!({ "type": "tool_use", "id": "", "name": "bad", "input": {} }),
                    json!({ "type": "tool_use", "id": "t1", "name": "a", "input": {} }),
                    json!({ "type": "tool_use", "id": "t2", "name": "b", "input": {} }),
                ]),
            ),
            WireMessage::new(
                "user",
                WireContent::Blocks(vec![
                    text_block("note".into()),
                    json!({ "type": "tool_result", "tool_use_id": "t2", "content": "ok" }),
                    json!({ "type": "tool_result", "tool_use_id": "orphan_1", "content": "drop" }),
                    img.clone(),
                ]),
            ),
            WireMessage::new("assistant", WireContent::Blocks(vec![json!({ "type": "tool_use", "id": "t3", "name": "c", "input": {} })])),
            WireMessage::new("user", WireContent::Blocks(vec![json!({ "type": "tool_result", "tool_use_id": "t3", "content": "done" }), img.clone()])),
            WireMessage::new("assistant", WireContent::Blocks(vec![json!({ "type": "tool_use", "id": "t4", "name": "d", "input": {} })])),
            WireMessage::new("user", WireContent::Text("plain".into())),
        ];
        let out: Vec<Value> = sanitize_content_pairs(input).into_iter().map(WireMessage::into_json).collect();
        assert_eq!(out.len(), 7);
        assert_eq!(out[0]["content"].as_array().unwrap().len(), 2);
        assert_eq!(
            out[1]["content"],
            json!([
                { "type": "tool_result", "tool_use_id": "t1", "content": MISSING_RESULT_TEXT, "is_error": true },
                { "type": "tool_result", "tool_use_id": "t2", "content": "ok" },
                { "type": "text", "text": "note" },
                img,
            ])
        );
        assert_eq!(out[3]["content"], json!([{ "type": "tool_result", "tool_use_id": "t3", "content": "done" }, img]));
        assert_eq!(out[5]["role"], "user");
        assert_eq!(out[5]["content"][0]["tool_use_id"], "t4");
        assert_eq!(out[5]["content"][0]["is_error"], true);
        assert_eq!(out[6], json!({ "role": "user", "content": "plain" }));
    }

    #[test]
    fn media_lowering_preserves_in_place_folding_and_unfolded_user_media() {
        let owner = ProviderId::from("anthropic");
        let tools = HashSet::new();
        let cx = LowerContext { owner: &owner, own_provider: "anthropic", available_tools: &tools };

        let mut call_1 = Message::new(Role::Assistant, Content::Text(String::new().into()));
        call_1.tool_calls.push(ToolCall { id: "t1".into(), name: "snap".into(), arguments: json!({}), native_type: None });
        let mut res_1 = Message::new(Role::Tool, Content::Parts(vec![image_part("QUFB"), ContentPart::Text("first".into(), None)]));
        res_1.tool_call_id = Some("t1".into());
        let follow_text = Message::new(Role::User, Content::Text("  second  ".into()));

        let mut call_2 = Message::new(Role::Assistant, Content::Text(String::new().into()));
        call_2.tool_calls.push(ToolCall { id: "t2".into(), name: "snap".into(), arguments: json!({}), native_type: None });
        let mut res_2 = Message::new(Role::Tool, Content::Parts(vec![image_part("QUFC")]));
        res_2.tool_call_id = Some("t2".into());
        let follow_img = Message::new(Role::User, Content::Parts(vec![image_part("QUFD")]));

        let lowered: Vec<Value> =
            lower_messages(&[call_1, res_1, follow_text, call_2, res_2, follow_img], &cx).into_iter().map(WireMessage::into_json).collect();
        assert_eq!(lowered.len(), 5);
        assert_eq!(lowered[1]["content"][0]["content"], json!([image_block("QUFB"), { "type": "text", "text": "first\n\nsecond" }]));
        assert_eq!(lowered[3]["content"][0]["content"], json!([image_block("QUFC")]));
        assert_eq!(lowered[4]["content"], json!([image_block("QUFD")]));
    }
}
