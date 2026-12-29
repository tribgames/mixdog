//! Pure transcript diffing, replay checkpoint construction, and tool-result formatting
//! for the native Antigravity CLI ACP provider.

use std::collections::HashMap;

use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use sha2::Digest as _;
use sha2::Sha256;

use crate::media_facts::MediaBytes;
use crate::media_facts::MediaPart;
use crate::providers::media_part::MediaRoute;

/// Largest UTF-8 text payload sent inline inside an MCP tool reply before switching to split delivery: what `agy` hands its
/// model whole. One byte more goes to a file the model cannot open, with the text cut. Nothing smaller is split, since after a
/// steering prompt Google's prompt cache misses about nine times as often as after a reply.
pub const MAX_INLINE_TOOL_RESULT_BYTES: usize = 10 * 1024;

const CHECKPOINT_HEADER: &str = "<conversation-checkpoint>\nRead-only history, including images and tool results. Do not repeat completed calls. Use the structured MCP tool-calling channel; never write tool calls or tool results as text. Continue after the checkpoint.";
const CHECKPOINT_FOOTER: &str = "</conversation-checkpoint>";
const RESUME_MID_TURN_PROMPT: &str = "Continue working on the latest user request from the last recorded result. No new user message follows. For further actions use the structured MCP tool-calling channel.";
pub(super) const TOOL_RESULT_RECORD_CLOSE: &str = "[end_result]";

/// A content block sent over ACP `session/prompt`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum AcpContentBlock {
    Text {
        text: String,
    },
    Image {
        data: String,
        mime_type: String,
    },
    /// An audio or video file, as [`MediaRoute::part`] writes it for this wire.
    Media(Value),
}

impl AcpContentBlock {
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    pub fn image(data: impl Into<String>, mime_type: impl Into<String>) -> Self {
        Self::Image { data: data.into(), mime_type: mime_type.into() }
    }

    pub(super) fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text { text } => Some(text),
            Self::Image { .. } | Self::Media(_) => None,
        }
    }

    /// Serializes this block into the wire JSON shape expected by ACP `session/prompt`.
    pub fn to_acp_json(&self) -> Value {
        match self {
            Self::Text { text } => json!({
                "type": "text",
                "text": text,
            }),
            Self::Image { data, mime_type } => json!({
                "type": "image",
                "data": data,
                "mimeType": mime_type,
            }),
            Self::Media(block) => block.clone(),
        }
    }
}

/// Configuration of the last published step in a live ACP session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionSignature {
    pub model: String,
    pub effort: Option<String>,
    pub system_hash: String,
    pub tools_hash: String,
}

impl SessionSignature {
    pub fn from_request(request: &ModelRequest) -> Self {
        let system = extract_system_prompt(&request.messages);
        let (system_hash, tools_hash) = hash_system_and_tools(&system, &request.tools);
        Self { model: request.model.clone(), effort: request.options.effort.clone(), system_hash, tools_hash }
    }
}

/// Tracks the exact prefix of non-system messages already held by a live ACP conversation.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ledger {
    pub conversation_id: String,
    /// The message its last finished turn ended with, where `agy` told its id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message_id: Option<String>,
    pub signature: SessionSignature,
    pub message_digests: Vec<String>,
}

impl Ledger {
    /// Builds a ledger capturing the current request's configuration and non-system messages.
    pub fn from_request(conversation_id: impl Into<String>, request: &ModelRequest) -> Self {
        let history = match request.messages.split_last() {
            Some((last, rest)) if last.source == Some(MessageSource::TailReminder) => rest,
            _ => &request.messages,
        };
        Self {
            conversation_id: conversation_id.into(),
            message_id: None,
            signature: SessionSignature::from_request(request),
            message_digests: non_system_digests(history),
        }
    }

    pub(super) fn restore_prompt(&self, request: &ModelRequest, system_hash: &str, tools_hash: &str) -> Option<Vec<AcpContentBlock>> {
        let held = self.message_digests.len();
        if held == 0
            || self.conversation_id.is_empty()
            || self.signature.model != request.model
            || self.signature.effort != request.options.effort
            || self.signature.system_hash != system_hash
            || self.signature.tools_hash != tools_hash
        {
            return None;
        }
        let history: Vec<_> = request.messages.iter().filter(|m| m.role != Role::System).collect();
        let last = history.get(held - 1)?;
        // Loading cannot revive an outstanding MCP reply. Only resume from a completed assistant turn.
        if last.role != Role::Assistant || !last.tool_calls.is_empty() || !is_input_role(history.get(held)?.role) || !matches_prefix(self, &history) {
            return None;
        }
        let blocks = replay_blocks(&history[held..]);
        (!blocks.is_empty()).then_some(blocks)
    }
}

/// One tool result message prepared for delivery to an active ACP turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolResultMessage {
    pub tool_call_id: String,
    pub tool_name: String,
    pub blocks: Vec<AcpContentBlock>,
    pub is_error: bool,
}

/// Incremental messages appended after the ledger's matched prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MessageDelta {
    pub tool_results: Vec<ToolResultMessage>,
    pub steering_messages: Vec<Vec<AcpContentBlock>>,
    pub prompt_messages: Vec<Vec<AcpContentBlock>>,
}

/// Strategy for executing a `ModelRequest` against the Antigravity CLI backend.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TurnPlan {
    Resume(MessageDelta),
    Fresh { system_prompt: String, replay_blocks: Vec<AcpContentBlock> },
}

/// How a single tool result is transported back to `agy acp`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ToolResultDelivery {
    Inline(String),
    Split { mcp_stub: String, steering_blocks: Vec<AcpContentBlock> },
}

/// Computes deterministic SHA-256 hex digests for the system prompt and tool definitions.
pub fn hash_system_and_tools(system: &str, tools: &[ToolDefinition]) -> (String, String) {
    let system_hash = sha256_hex(system.as_bytes());
    let mut tools_hasher = Sha256::new();
    for tool in tools {
        tools_hasher.update(tool.name.as_bytes());
        tools_hasher.update(b"\x1f");
        tools_hasher.update(tool.description.as_bytes());
        tools_hasher.update(b"\x1f");
        let schema = canonical_json_string(&tool.input_schema);
        tools_hasher.update(schema.as_bytes());
        tools_hasher.update(b"\x1e");
    }
    let tools_hash = hex_encode(&tools_hasher.finalize());
    (system_hash, tools_hash)
}

/// Concatenates all `Role::System` messages into a single system prompt string.
pub fn extract_system_prompt(messages: &[Message]) -> String {
    let mut parts = Vec::new();
    for message in messages {
        if message.role != Role::System {
            continue;
        }
        let text = content_plain_text(&message.content);
        if !text.trim().is_empty() {
            parts.push(text);
        }
    }
    parts.join("\n\n")
}

/// Computes a deterministic SHA-256 digest of a single message's model-visible content.
///
/// Includes role, text/image/file/document content, tool calls (id/name/canonical arguments),
/// `tool_call_id`, and `is_error`. Excludes timestamps, usage, replay envelopes, and presentation metadata.
pub fn message_digest(message: &Message) -> String {
    let mut hasher = Sha256::new();
    hash_message_into(message, &mut hasher);
    hex_encode(&hasher.finalize())
}

/// Computes a deterministic SHA-256 digest over a slice of messages' model-visible content.
pub fn transcript_digest(messages: &[Message]) -> String {
    let mut hasher = Sha256::new();
    for message in messages {
        hasher.update(message_digest(message).as_bytes());
        hasher.update(b"\n");
    }
    hex_encode(&hasher.finalize())
}

/// Returns per-message digests for all non-system messages in order.
pub fn non_system_digests(messages: &[Message]) -> Vec<String> {
    messages.iter().filter(|m| m.role != Role::System).map(message_digest).collect()
}

fn matches_prefix(ledger: &Ledger, messages: &[&Message]) -> bool {
    let len = ledger.message_digests.len();
    ledger.message_digests.iter().enumerate().all(|(i, expected)| {
        let message = messages[i];
        if message_digest(message) == *expected {
            return true;
        }
        // Only the just-issued batch has not yet passed through transcript storage.
        if i + 1 != len || message.role != Role::Assistant || message.tool_calls.is_empty() {
            return false;
        }
        let mut projected = message.clone();
        for call in &mut projected.tool_calls {
            call.id = mixdog_protocol::tool_call_ids::provider_id(&call.id).into_owned();
            call.arguments = mixdog_protocol::stored_args::for_history(&call.arguments);
        }
        message_digest(&projected) == *expected
    })
}

/// Decides whether `request` can resume the live session tracked by `ledger` or must start fresh.
pub fn plan_turn(ledger: Option<&Ledger>, request: &ModelRequest) -> TurnPlan {
    let system_prompt = extract_system_prompt(&request.messages);
    let (system_hash, tools_hash) = hash_system_and_tools(&system_prompt, &request.tools);

    let non_system: Vec<&Message> = request.messages.iter().filter(|m| m.role != Role::System).collect();

    if let Some(ledger) = ledger
        && ledger.signature.system_hash == system_hash
        && ledger.signature.tools_hash == tools_hash
        && non_system.len() > ledger.message_digests.len()
        && matches_prefix(ledger, &non_system)
    {
        let tail = &non_system[ledger.message_digests.len()..];
        let same_config = ledger.signature.model == request.model && ledger.signature.effort == request.options.effort;
        let can_resume = tail.iter().all(|m| matches!(m.role, Role::User | Role::Developer) || (m.role == Role::Tool && same_config));
        let pending = non_system[..ledger.message_digests.len()].last().map_or(&[][..], |m| m.tool_calls.as_slice());
        let mut answered = std::collections::HashSet::new();
        if can_resume
            && tail
                .iter()
                .filter(|m| m.role == Role::Tool)
                .all(|m| m.tool_call_id.as_deref().is_some_and(|id| pending.iter().any(|c| c.id == id) && answered.insert(id)))
        {
            let has_tool_results = tail.iter().any(|m| m.role == Role::Tool);
            let mut delta = MessageDelta::default();
            for message in tail {
                match message.role {
                    Role::Tool => {
                        let call_id = message.tool_call_id.clone().unwrap_or_default();
                        let tool_name = pending.iter().find(|c| c.id == call_id).expect("matched pending call").name.clone();
                        delta.tool_results.push(ToolResultMessage {
                            tool_call_id: mixdog_protocol::tool_call_ids::provider_id(&call_id).into_owned(),
                            tool_name,
                            blocks: content_to_acp_blocks(&message.content),
                            is_error: message.is_error,
                        });
                    }
                    Role::User | Role::Developer => {
                        let blocks = content_to_acp_blocks(&message.content);
                        if has_tool_results {
                            delta.steering_messages.push(blocks);
                        } else {
                            delta.prompt_messages.push(blocks);
                        }
                    }
                    Role::System | Role::Assistant => {}
                }
            }
            return TurnPlan::Resume(delta);
        }
    }

    TurnPlan::Fresh { system_prompt, replay_blocks: build_replay_checkpoint(&request.messages) }
}

/// Builds ACP prompt blocks for a fresh session from `messages`, preserving all historical
/// messages, tool calls, tool results, and native images in exact order.
///
/// If there is only trailing user/developer input with no prior assistant or tool turns,
/// those blocks are returned directly without a `<conversation-checkpoint>` wrapper.
/// Otherwise earlier turns are wrapped in `<conversation-checkpoint>...</conversation-checkpoint>`
/// with each message's text and base64 image blocks emitted inline in order. When replay ends
/// mid-turn on an assistant or tool message, a resume instruction follows the checkpoint.
pub fn build_replay_checkpoint(messages: &[Message]) -> Vec<AcpContentBlock> {
    let non_system: Vec<&Message> = messages.iter().filter(|m| m.role != Role::System).collect();
    replay_blocks(&non_system)
}

pub(super) fn replay_blocks(non_system: &[&Message]) -> Vec<AcpContentBlock> {
    let mut split = non_system.len();
    while split > 0 && is_input_role(non_system[split - 1].role) {
        split -= 1;
    }

    let mut blocks = Vec::new();
    if split > 0 {
        let tool_names = collect_tool_names(non_system);
        blocks.push(AcpContentBlock::text(CHECKPOINT_HEADER));
        for &message in &non_system[..split] {
            push_history_message_blocks(&mut blocks, message, &tool_names);
        }
        blocks.push(AcpContentBlock::text(CHECKPOINT_FOOTER));
        if non_system[split..].iter().all(|m| m.source == Some(MessageSource::TailReminder)) {
            blocks.push(AcpContentBlock::text(RESUME_MID_TURN_PROMPT));
        }
    }
    for &message in &non_system[split..] {
        blocks.extend(content_to_acp_blocks(&message.content));
    }

    blocks
}

/// Decides inline vs split delivery for a single tool result.
///
/// Plain text of at most [`MAX_INLINE_TOOL_RESULT_BYTES`] UTF-8 bytes with no images goes inline
/// in the MCP reply. Larger text or any result containing images switches to split delivery:
/// a short MCP stub referencing the concurrent result record, plus the full steering blocks
/// containing the record and native ACP image blocks.
pub fn format_tool_result_delivery(call_id: &str, tool_name: &str, blocks: &[AcpContentBlock], is_error: bool) -> ToolResultDelivery {
    let mut text_parts = Vec::new();
    let mut has_images = false;
    for block in blocks {
        match block {
            AcpContentBlock::Text { text } => text_parts.push(text.as_str()),
            AcpContentBlock::Image { .. } | AcpContentBlock::Media(_) => has_images = true,
        }
    }

    let joined_text = text_parts.join("\n");
    if !has_images && joined_text.len() <= MAX_INLINE_TOOL_RESULT_BYTES {
        return ToolResultDelivery::Inline(joined_text);
    }

    let open_header = format_tool_result_open_header(call_id, tool_name, is_error);
    let mcp_stub = format!(
        "[Full result for tool call {call_id} ({tool_name}) was delivered in the concurrent user message {open_header}. Read that block instead of re-running the tool.]"
    );
    let steering_blocks = wrap_tool_result_blocks(&open_header, blocks);

    ToolResultDelivery::Split { mcp_stub, steering_blocks }
}

/// Formats detached/late tool results (>165s) for delivery in a fresh `session/prompt`.
pub fn format_late_tool_results_prompt(results: &[(String, String, Vec<AcpContentBlock>, bool)]) -> Vec<AcpContentBlock> {
    let mut out = Vec::new();
    for (call_id, tool_name, blocks, is_error) in results {
        let open_header = format_tool_result_open_header(call_id, tool_name, *is_error);
        let preamble = format!(
            "The previous turn ended before the tool transport deadline while the host finished running `{tool_name}`. That execution has now completed; this is its actual result (do not repeat the call).\n{open_header}"
        );
        out.extend(wrap_tool_result_blocks(&preamble, blocks));
    }
    out
}

/// Converts a message's content into ACP prompt blocks, preserving text, base64 images, and audio and video files.
pub fn content_to_acp_blocks(content: &Content) -> Vec<AcpContentBlock> {
    match content {
        Content::Text(text) => {
            if text.as_str().is_empty() {
                Vec::new()
            } else {
                vec![AcpContentBlock::text(text.as_str())]
            }
        }
        Content::Parts(parts) => {
            let mut out = Vec::new();
            for part in parts {
                if let Some(MediaPart { bytes: MediaBytes::Inline(data), name, mime, .. }) = MediaPart::of(part)
                    && let Some(block) = MediaRoute::settled(MediaWire::AntigravityAcp).part((!name.is_empty()).then_some(name), mime, data)
                {
                    out.push(AcpContentBlock::Media(block));
                    continue;
                }
                match part {
                    ContentPart::Text(text, _) => {
                        if !text.is_empty() {
                            out.push(AcpContentBlock::text(text.as_str()));
                        }
                    }
                    ContentPart::Image(ImageSource::Base64 { data, mime_type, .. }) => {
                        out.push(AcpContentBlock::image(data.as_str(), mime_type.as_str()));
                    }
                    ContentPart::Image(ImageSource::Url(url)) => {
                        out.push(AcpContentBlock::text(format!("[image url: {url}]")));
                    }
                    ContentPart::Image(ImageSource::FileId(id)) => {
                        out.push(AcpContentBlock::text(format!("[image file: {id}]")));
                    }
                    ContentPart::File { source, mime_type, filename, .. } => {
                        let name = filename.as_deref().unwrap_or("attachment");
                        let desc = match source {
                            BinarySource::AttachmentRef(reference) => format!("[file: {name} ({mime_type}) ref={reference}]"),
                            BinarySource::Base64(data) => format!("[file: {name} ({mime_type}) {} bytes base64]", data.len()),
                        };
                        out.push(AcpContentBlock::text(desc));
                    }
                    ContentPart::Document { source, title } => {
                        let label = title.as_deref().unwrap_or("document");
                        match source {
                            DocumentSource::Text { data, .. } => {
                                out.push(AcpContentBlock::text(format!("<document title={}>\n{data}\n</document>", quote_attr(label))));
                            }
                            DocumentSource::Base64 { media_type, data } => {
                                out.push(AcpContentBlock::text(format!("[document: {label} ({media_type}) {} bytes base64]", data.len())));
                            }
                            DocumentSource::Content(val) => {
                                out.push(AcpContentBlock::text(format!("<document title={}>\n{}\n</document>", quote_attr(label), canonical_json_string(val))));
                            }
                        }
                    }
                }
            }
            out
        }
    }
}

/// Truncates `s` to at most `max_bytes` UTF-8 bytes without splitting a scalar value.
pub fn truncate_utf8_bytes(s: &str, max_bytes: usize) -> &str {
    if s.len() <= max_bytes {
        return s;
    }
    let mut end = max_bytes;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

fn is_input_role(role: Role) -> bool {
    matches!(role, Role::User | Role::Developer)
}

fn role_label(role: Role) -> &'static str {
    match role {
        Role::System => "system",
        Role::User => "user",
        Role::Assistant => "assistant",
        Role::Tool => "tool",
        Role::Developer => "developer",
    }
}

fn content_plain_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.as_str().to_owned(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) => Some(text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn collect_tool_names<'a>(messages: &[&'a Message]) -> HashMap<&'a str, &'a str> {
    let mut map = HashMap::new();
    for message in messages {
        if message.role == Role::Assistant {
            for call in &message.tool_calls {
                if !call.id.is_empty() && !call.name.is_empty() {
                    map.insert(call.id.as_str(), call.name.as_str());
                }
            }
        }
    }
    map
}

fn format_tool_call_record(call_id: &str, tool_name: &str, arguments: &Value) -> String {
    format!("[tool_call_record id={} name={}] {}", quote_attr(call_id), quote_attr(tool_name), canonical_json_string(arguments))
}

fn format_tool_result_open_header(call_id: &str, tool_name: &str, is_error: bool) -> String {
    let id = quote_attr(call_id);
    let name = quote_attr(tool_name);
    if is_error { format!("[result_record id={id} name={name} error=\"true\"]") } else { format!("[result_record id={id} name={name}]") }
}

fn wrap_tool_result_blocks(open_prefix: &str, blocks: &[AcpContentBlock]) -> Vec<AcpContentBlock> {
    if blocks.is_empty() {
        return vec![AcpContentBlock::text(format!("{open_prefix}\n{TOOL_RESULT_RECORD_CLOSE}"))];
    }

    let has_images = blocks.iter().any(|b| !matches!(b, AcpContentBlock::Text { .. }));
    if !has_images {
        let body = blocks.iter().filter_map(AcpContentBlock::as_text).collect::<Vec<_>>().join("\n");
        return vec![AcpContentBlock::text(format!("{open_prefix}\n{body}\n{TOOL_RESULT_RECORD_CLOSE}"))];
    }

    let mut out = Vec::with_capacity(blocks.len() + 2);
    out.push(AcpContentBlock::text(open_prefix));
    out.extend(blocks.iter().cloned());
    out.push(AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE));
    out
}

fn push_history_message_blocks(out: &mut Vec<AcpContentBlock>, message: &Message, tool_names: &HashMap<&str, &str>) {
    let close_tag = match message.role {
        Role::Tool => {
            let call_id = message.tool_call_id.as_deref().unwrap_or("");
            let tool_name = tool_names.get(call_id).copied().unwrap_or("tool");
            out.push(AcpContentBlock::text(format_tool_result_open_header(call_id, tool_name, message.is_error)));
            TOOL_RESULT_RECORD_CLOSE.to_owned()
        }
        other => {
            let tag = role_label(other);
            out.push(AcpContentBlock::text(format!("<{tag}>")));
            format!("</{tag}>")
        }
    };

    out.extend(content_to_acp_blocks(&message.content));

    if message.role == Role::Assistant {
        for call in &message.tool_calls {
            out.push(AcpContentBlock::text(format_tool_call_record(&call.id, &call.name, &call.arguments)));
        }
    }

    out.push(AcpContentBlock::text(close_tag));
}

fn hash_message_into(message: &Message, hasher: &mut Sha256) {
    hasher.update(b"role:");
    hasher.update(role_label(message.role).as_bytes());
    hasher.update(b"\n");

    match &message.content {
        Content::Text(text) => {
            hasher.update(b"part:text:");
            hash_len_prefixed(hasher, text.as_str().as_bytes());
        }
        Content::Parts(parts) => {
            for part in parts {
                // An earlier build gave the agent a line of text for such a file: a session it left does not hold the file.
                if MediaPart::of(part).is_some() {
                    hasher.update(b"part:media:");
                }
                match part {
                    ContentPart::Text(text, _) => {
                        hasher.update(b"part:text:");
                        hash_len_prefixed(hasher, text.as_bytes());
                    }
                    ContentPart::Image(ImageSource::Base64 { data, mime_type, .. }) => {
                        hasher.update(b"part:image:base64:");
                        hash_len_prefixed(hasher, mime_type.as_bytes());
                        hash_len_prefixed(hasher, data.as_bytes());
                    }
                    ContentPart::Image(ImageSource::Url(url)) => {
                        hasher.update(b"part:image:url:");
                        hash_len_prefixed(hasher, url.as_bytes());
                    }
                    ContentPart::Image(ImageSource::FileId(id)) => {
                        hasher.update(b"part:image:file_id:");
                        hash_len_prefixed(hasher, id.as_bytes());
                    }
                    ContentPart::File { source, mime_type, filename, .. } => {
                        hasher.update(b"part:file:");
                        hash_len_prefixed(hasher, mime_type.as_bytes());
                        hash_len_prefixed(hasher, filename.as_deref().unwrap_or("").as_bytes());
                        match source {
                            BinarySource::Base64(data) => {
                                hasher.update(b"b64:");
                                hash_len_prefixed(hasher, data.as_bytes());
                            }
                            BinarySource::AttachmentRef(reference) => {
                                hasher.update(b"ref:");
                                hash_len_prefixed(hasher, reference.as_bytes());
                            }
                        }
                    }
                    ContentPart::Document { source, title } => {
                        hasher.update(b"part:doc:");
                        hash_len_prefixed(hasher, title.as_deref().unwrap_or("").as_bytes());
                        match source {
                            DocumentSource::Base64 { media_type, data } => {
                                hasher.update(b"b64:");
                                hash_len_prefixed(hasher, media_type.as_bytes());
                                hash_len_prefixed(hasher, data.as_bytes());
                            }
                            DocumentSource::Text { media_type, data } => {
                                hasher.update(b"txt:");
                                hash_len_prefixed(hasher, media_type.as_deref().unwrap_or("").as_bytes());
                                hash_len_prefixed(hasher, data.as_bytes());
                            }
                            DocumentSource::Content(val) => {
                                hasher.update(b"json:");
                                let s = canonical_json_string(val);
                                hash_len_prefixed(hasher, s.as_bytes());
                            }
                        }
                    }
                }
            }
        }
    }

    for call in &message.tool_calls {
        hasher.update(b"tool_call:");
        hash_len_prefixed(hasher, call.id.as_bytes());
        hash_len_prefixed(hasher, call.name.as_bytes());
        let args = canonical_json_string(&call.arguments);
        hash_len_prefixed(hasher, args.as_bytes());
    }

    if let Some(call_id) = &message.tool_call_id {
        hasher.update(b"tool_call_id:");
        hash_len_prefixed(hasher, call_id.as_bytes());
    }
    hasher.update(if message.is_error { b"is_error:1\n" } else { b"is_error:0\n" });
}

fn hash_len_prefixed(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn canonical_json_string(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) | Value::String(_) => {
            if let Ok(encoded) = serde_json::to_string(value) {
                out.push_str(&encoded);
            }
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&str, &Value)> = map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_unstable_by(|a, b| a.0.cmp(b.0));
            out.push('{');
            for (idx, (key, val)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                if let Ok(encoded_key) = serde_json::to_string(key) {
                    out.push_str(&encoded_key);
                }
                out.push(':');
                write_canonical_json(val, out);
            }
            out.push('}');
        }
    }
}

fn quote_attr(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    hex_encode(&Sha256::digest(bytes))
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::AccountRouting;
    use mixdog_core_api::domain::provider::CacheTier;
    use mixdog_core_api::domain::provider::Phase;
    use mixdog_core_api::domain::provider::ProviderReplay;
    use mixdog_core_api::domain::provider::RequestOptions;
    use mixdog_core_api::domain::provider::ToolCall;
    use mixdog_protocol::ProviderId;

    use super::*;

    fn msg(role: Role, text: &str) -> Message {
        Message::new(role, Content::Text(text.to_owned().into()))
    }

    fn tool_def(name: &str, schema: Value) -> ToolDefinition {
        ToolDefinition { name: name.to_owned(), description: format!("Tool {name}"), input_schema: schema, defer_loading: false, freeform: None }
    }

    fn request(model: &str, effort: Option<&str>, messages: Vec<Message>, tools: Vec<ToolDefinition>) -> ModelRequest {
        ModelRequest { model: model.to_owned(), messages, tools, options: RequestOptions { effort: effort.map(str::to_owned), ..RequestOptions::default() } }
    }

    #[test]
    fn acp_content_block_serializes_to_expected_wire_json() {
        assert_eq!(AcpContentBlock::text("hello").to_acp_json(), json!({ "type": "text", "text": "hello" }));
        assert_eq!(AcpContentBlock::image("aGVsbG8=", "image/png").to_acp_json(), json!({ "type": "image", "data": "aGVsbG8=", "mimeType": "image/png" }));
    }

    /// A one-second WAV.
    const WAV: &str = "UklGRiwAAABXQVZFZm10IBAAAAABAAEACAAAAAgAAAABAAgAZGF0YQgAAACAgICAgICAgA==";
    const MP4: &str = "AAAAEGZ0eXBpc29tAAAAAA==";

    fn file(data: &str, mime: &str, name: &str) -> ContentPart {
        ContentPart::File { source: BinarySource::Base64(data.into()), mime_type: mime.into(), filename: Some(name.into()), text: None }
    }

    fn heard() -> AcpContentBlock {
        AcpContentBlock::Media(json!({ "type": "audio", "data": WAV, "mimeType": "audio/wav" }))
    }

    #[test]
    fn audio_and_video_are_blocks_in_their_places_among_a_messages_parts() {
        let text = |words: &str| ContentPart::Text(words.into(), None);
        let parts = vec![text("listen"), file(WAV, "audio/wav", "a.wav"), text("and look"), file(MP4, "video/mp4", "내 clip #1.mp4")];
        let blocks: Vec<Value> = content_to_acp_blocks(&Content::Parts(parts)).iter().map(AcpContentBlock::to_acp_json).collect();
        let uri = "file:///%EB%82%B4%20clip%20%231.mp4";
        assert_eq!(
            json!(blocks),
            json!([
                { "type": "text", "text": "listen" },
                { "type": "audio", "data": WAV, "mimeType": "audio/wav" },
                { "type": "text", "text": "and look" },
                { "type": "resource", "resource": { "uri": uri, "mimeType": "video/mp4", "blob": MP4 } },
            ])
        );
    }

    #[test]
    fn a_video_without_a_name_has_a_uri_that_names_something() {
        let film = ContentPart::File { source: BinarySource::Base64(MP4.into()), mime_type: "video/mp4".into(), filename: None, text: None };
        let blocks = content_to_acp_blocks(&Content::Parts(vec![film]));
        assert_eq!(blocks[0].to_acp_json()["resource"]["uri"], "file:///video");
    }

    #[test]
    fn a_session_an_earlier_build_left_without_its_audio_is_replayed_with_it() {
        let user = |part: ContentPart| Message::new(Role::User, Content::Parts(vec![part]));
        let next = |first: Message| request("m", None, vec![first, msg(Role::Assistant, "ok"), msg(Role::User, "next")], vec![]);
        // The digests the builds before audio and video stored for these two messages.
        let ledger = |digest: &str| Ledger {
            conversation_id: "stored".into(),
            message_id: None,
            signature: SessionSignature::from_request(&next(msg(Role::User, ""))),
            message_digests: vec![digest.into(), message_digest(&msg(Role::Assistant, "ok"))],
        };
        let sound = next(user(file(WAV, "audio/wav", "a.wav")));
        let left = ledger("f0e49b1599840baf98a9651afe4c7584ffad15f4fb4ad3d1aececc001256634b");
        let TurnPlan::Fresh { replay_blocks, .. } = plan_turn(Some(&left), &sound) else { panic!("the session does not hold the file") };
        assert_eq!(replay_blocks[1..4], [AcpContentBlock::text("<user>"), heard(), AcpContentBlock::text("</user>")]);
        assert_eq!(left.restore_prompt(&sound, &left.signature.system_hash, &left.signature.tools_hash), None);

        let document = next(user(file("JVBERi0=", "application/pdf", "a.pdf")));
        let left = ledger("37aaa3ed1a484f61e221989648f0d68a6492fc0486826d917d17c09a8e7287c9");
        assert!(matches!(plan_turn(Some(&left), &document), TurnPlan::Resume(_)), "any other stored session goes on");
    }

    #[test]
    fn transcript_digest_is_deterministic_and_ignores_non_model_metadata() {
        let mut a = msg(Role::Assistant, "Working on it");
        a.tool_calls.push(ToolCall { id: "call_1".to_owned(), name: "read".to_owned(), arguments: json!({ "b": 2, "a": 1 }), native_type: None });

        let mut b = a.clone();
        b.tool_calls[0].arguments = json!({ "a": 1, "b": 2 });
        b.cache_tier = Some(CacheTier::Tier3);
        b.phase = Some(Phase::Commentary);
        b.thinking_blocks = Some(json!([{ "type": "thinking", "thinking": "secret" }]));
        b.assistant_blocks = Some(json!([{ "type": "text", "text": "Working on it" }]));
        b.source = Some(MessageSource::Prompt);
        b.turn_reminder = Some("remember".to_owned());
        b.account_routing = Some(AccountRouting { provider: "antigravity-cli".to_owned(), account_id: "acct-1".to_owned(), session_account_id: None });
        b.message_id = Some("msg-123".to_owned());
        b.stored_parts = vec![0, 1];
        b.push_replay(ProviderReplay { owner: ProviderId("antigravity-cli".to_owned()), items: json!([1, 2, 3]) });

        assert_eq!(message_digest(&a), message_digest(&b));
        assert_eq!(transcript_digest(&[a.clone()]), transcript_digest(&[b]));

        let mut changed = a;
        changed.tool_calls[0].arguments = json!({ "a": 1, "b": 3 });
        assert_ne!(transcript_digest(&[changed]), message_digest(&msg(Role::Assistant, "Working on it")));
    }

    #[test]
    fn extract_system_prompt_joins_non_empty_system_messages() {
        let messages = vec![msg(Role::System, "Rule 1"), msg(Role::User, "Hello"), msg(Role::System, "   "), msg(Role::System, "Rule 2")];
        assert_eq!(extract_system_prompt(&messages), "Rule 1\n\nRule 2");
    }

    #[test]
    fn plan_turn_resumes_on_matching_prefix_for_prompt_and_tool_results() {
        let tools = vec![tool_def("read", json!({ "type": "object" }))];
        let mut assistant = msg(Role::Assistant, "Checking file");
        assistant.tool_calls.push(ToolCall { id: "tc_1".to_owned(), name: "read".to_owned(), arguments: json!({ "path": "Cargo.toml" }), native_type: None });

        let base_req = request(
            "claude-opus-4-6",
            Some("high"),
            vec![msg(Role::System, "System"), msg(Role::User, "Inspect Cargo.toml"), assistant.clone()],
            tools.clone(),
        );
        let ledger = Ledger::from_request("conv-1", &base_req);

        // Next step adds a tool result and a steering user message.
        let mut tool_msg = msg(Role::Tool, "[package]\nname = \"mixdog\"");
        tool_msg.tool_call_id = Some("tc_1".to_owned());
        let next_req = request(
            "claude-opus-4-6",
            Some("high"),
            vec![msg(Role::System, "System"), msg(Role::User, "Inspect Cargo.toml"), assistant, tool_msg, msg(Role::User, "Focus on dependencies")],
            tools.clone(),
        );

        match plan_turn(Some(&ledger), &next_req) {
            TurnPlan::Resume(delta) => {
                assert_eq!(delta.tool_results.len(), 1);
                assert_eq!(delta.tool_results[0].tool_call_id, "tc_1");
                assert_eq!(delta.tool_results[0].tool_name, "read");
                assert!(!delta.tool_results[0].is_error);
                assert_eq!(delta.steering_messages.len(), 1);
                assert!(delta.prompt_messages.is_empty());
            }
            other => panic!("expected Resume, got {other:?}"),
        }

        // Ordinary new user turn when no tool calls are parked.
        let mut reminder = msg(Role::User, "Reply in Korean");
        reminder.source = Some(MessageSource::TailReminder);
        let completed_req = request("claude-opus-5-5", Some("high"), vec![msg(Role::System, "System"), msg(Role::User, "Hi"), reminder.clone()], tools.clone());
        let mut completed_ledger = Ledger::from_request("conv-1", &completed_req);
        completed_ledger.message_digests.push(message_digest(&msg(Role::Assistant, "Hello!")));
        let followup = request(
            "claude-opus-5-5",
            Some("high"),
            vec![msg(Role::System, "System"), msg(Role::User, "Hi"), msg(Role::Assistant, "Hello!"), msg(Role::User, "Next question"), reminder],
            tools,
        );
        match plan_turn(Some(&completed_ledger), &followup) {
            TurnPlan::Resume(delta) => {
                assert!(delta.tool_results.is_empty());
                assert!(delta.steering_messages.is_empty());
                assert_eq!(delta.prompt_messages, vec![vec![AcpContentBlock::text("Next question")], vec![AcpContentBlock::text("Reply in Korean")]]);
            }
            other => panic!("expected Resume prompt, got {other:?}"),
        }
    }

    #[test]
    fn resuming_stored_commands_checks_call_identity_and_preserves_mid_turn_reminders() {
        let user = msg(Role::User, "run");
        let mut assistant = msg(Role::Assistant, "");
        let args = json!({"command": "a".repeat(10_001)});
        assistant.tool_calls.push(ToolCall {
            id: "mcp-call-1".into(),
            name: "shell".into(),
            arguments: mixdog_protocol::stored_args::for_history(&args),
            native_type: None,
        });
        let ledger = Ledger::from_request("c", &request("m", None, vec![user.clone(), assistant.clone()], vec![]));
        assistant.tool_calls[0].id = "mcp-call-1~1.2".into();
        let mut result = msg(Role::Tool, "ok");
        result.tool_call_id = Some(assistant.tool_calls[0].id.clone());
        let mut reminder = msg(Role::User, "Reply in Korean");
        reminder.source = Some(MessageSource::TailReminder);
        let mut next = request("m", None, vec![user, assistant, result, reminder], vec![]);
        let TurnPlan::Resume(delta) = plan_turn(Some(&ledger), &next) else { panic!("must resume") };
        assert_eq!(delta.tool_results[0].tool_call_id, "mcp-call-1");
        let replay = build_replay_checkpoint(&next.messages);
        assert!(replay.ends_with(&[AcpContentBlock::text(RESUME_MID_TURN_PROMPT), AcpContentBlock::text("Reply in Korean")]));
        next.messages[1].tool_calls[0].arguments = args;
        assert!(matches!(plan_turn(Some(&ledger), &next), TurnPlan::Resume(_)));
        next.messages[2].tool_call_id = Some("mcp-call-1~1".into());
        assert!(matches!(plan_turn(Some(&ledger), &next), TurnPlan::Fresh { .. }));
        next.messages[2].tool_call_id = Some("mcp-call-1~1.2".into());
        next.messages[1].tool_calls[0].arguments = json!({"command":"different"});
        assert!(matches!(plan_turn(Some(&ledger), &next), TurnPlan::Fresh { .. }));
    }

    #[test]
    fn plan_turn_allows_idle_reconfiguration_but_replays_on_history_system_or_tool_change() {
        let tools = vec![tool_def("read", json!({ "type": "object" }))];
        let base_messages = vec![msg(Role::System, "Sys A"), msg(Role::User, "Turn 1"), msg(Role::Assistant, "Reply 1")];
        let base_req = request("gemini-3.5-pro", Some("medium"), base_messages.clone(), tools.clone());
        let ledger = Ledger::from_request("conv-1", &base_req);

        // 1. Model change
        let mut model_changed = base_messages.clone();
        model_changed.push(msg(Role::User, "Turn 2"));
        assert!(matches!(plan_turn(Some(&ledger), &request("claude-opus-4-6", Some("medium"), model_changed.clone(), tools.clone())), TurnPlan::Resume(_)));

        // 2. Effort change
        assert!(matches!(plan_turn(Some(&ledger), &request("gemini-3.5-pro", Some("high"), model_changed.clone(), tools.clone())), TurnPlan::Resume(_)));

        // 3. Tool change
        let other_tools = vec![tool_def("edit", json!({ "type": "object" }))];
        assert!(matches!(plan_turn(Some(&ledger), &request("gemini-3.5-pro", Some("medium"), model_changed, other_tools)), TurnPlan::Fresh { .. }));

        // 4. Compaction / edited history (prefix mismatch)
        let compacted =
            vec![msg(Role::System, "Sys A"), msg(Role::User, "Summary of earlier turns"), msg(Role::Assistant, "Understood"), msg(Role::User, "Turn 2")];
        assert!(matches!(plan_turn(Some(&ledger), &request("gemini-3.5-pro", Some("medium"), compacted, tools.clone())), TurnPlan::Fresh { .. }));

        // 5. Rewind (fewer messages than ledger)
        let rewound = vec![msg(Role::System, "Sys A"), msg(Role::User, "Turn 1")];
        assert!(matches!(plan_turn(Some(&ledger), &request("gemini-3.5-pro", Some("medium"), rewound, tools.clone())), TurnPlan::Fresh { .. }));

        // 6. System prompt change
        let sys_changed = vec![msg(Role::System, "Sys B"), msg(Role::User, "Turn 1"), msg(Role::Assistant, "Reply 1"), msg(Role::User, "Turn 2")];
        assert!(matches!(plan_turn(Some(&ledger), &request("gemini-3.5-pro", Some("medium"), sys_changed, tools)), TurnPlan::Fresh { .. }));
    }

    #[test]
    fn build_replay_checkpoint_passes_through_single_user_turn_without_wrapper() {
        let user_with_image = Message::new(
            Role::User,
            Content::Parts(vec![
                ContentPart::Text("Describe this image".to_owned(), None),
                ContentPart::Image(ImageSource::Base64 { data: "AAAA".to_owned(), mime_type: "image/png".to_owned(), width: None, height: None }),
            ]),
        );
        let blocks = build_replay_checkpoint(&[msg(Role::System, "System"), user_with_image]);
        assert_eq!(blocks, vec![AcpContentBlock::text("Describe this image"), AcpContentBlock::image("AAAA", "image/png"),]);
    }

    #[test]
    fn build_replay_checkpoint_preserves_historical_images_tool_outputs_order_and_bytes() {
        let large_b64 = "A".repeat(160_000);
        let mut first_call = msg(Role::Assistant, "Inspecting screenshot");
        first_call.tool_calls.push(ToolCall { id: "tc_1".to_owned(), name: "browser".to_owned(), arguments: json!({ "b": 2, "a": 1 }), native_type: None });
        let mut first_result = Message::new(
            Role::Tool,
            Content::Parts(vec![
                ContentPart::Text("dom-head".to_owned(), None),
                ContentPart::Image(ImageSource::Base64 { data: "TOOL_SHOT_1".to_owned(), mime_type: "image/webp".to_owned(), width: None, height: None }),
                ContentPart::Text("dom-tail".to_owned(), None),
            ]),
        );
        first_result.tool_call_id = Some("tc_1".to_owned());

        let mut second_call = msg(Role::Assistant, "");
        second_call.tool_calls.push(ToolCall { id: "tc_2".to_owned(), name: "shell".to_owned(), arguments: json!({ "cmd": "test" }), native_type: None });
        let mut second_result = msg(Role::Tool, "exit 1\nstderr detail");
        second_result.tool_call_id = Some("tc_2".to_owned());
        second_result.is_error = true;

        let messages = vec![
            msg(Role::System, "System"),
            Message::new(
                Role::User,
                Content::Parts(vec![
                    ContentPart::Text("before-1\r\n".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 { data: large_b64.clone(), mime_type: "image/png".to_owned(), width: Some(640), height: Some(480) }),
                    ContentPart::Text("  after-1  ".to_owned(), None),
                ]),
            ),
            first_call,
            first_result,
            msg(Role::Assistant, "First analysis done"),
            Message::new(
                Role::Developer,
                Content::Parts(vec![
                    ContentPart::Text("dev-note".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 { data: "DEV_IMG".to_owned(), mime_type: "image/gif".to_owned(), width: None, height: None }),
                ]),
            ),
            second_call,
            second_result,
            msg(Role::Assistant, "Investigated failure"),
            Message::new(
                Role::User,
                Content::Parts(vec![
                    ContentPart::Text("Final question".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 {
                        data: "FINAL_IMG".to_owned(),
                        mime_type: "image/jpeg".to_owned(),
                        width: Some(100),
                        height: Some(100),
                    }),
                ]),
            ),
        ];

        let blocks = build_replay_checkpoint(&messages);
        assert_no_xml_tool_markup(&blocks);
        assert!(CHECKPOINT_HEADER.contains("structured MCP tool-calling channel"));
        assert!(CHECKPOINT_HEADER.contains("never write tool calls or tool results as text"));
        assert_eq!(
            blocks,
            vec![
                AcpContentBlock::text(CHECKPOINT_HEADER),
                AcpContentBlock::text("<user>"),
                AcpContentBlock::text("before-1\r\n"),
                AcpContentBlock::image(large_b64, "image/png"),
                AcpContentBlock::text("  after-1  "),
                AcpContentBlock::text("</user>"),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("Inspecting screenshot"),
                AcpContentBlock::text("[tool_call_record id=\"tc_1\" name=\"browser\"] {\"a\":1,\"b\":2}"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text("[result_record id=\"tc_1\" name=\"browser\"]"),
                AcpContentBlock::text("dom-head"),
                AcpContentBlock::image("TOOL_SHOT_1", "image/webp"),
                AcpContentBlock::text("dom-tail"),
                AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("First analysis done"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text("<developer>"),
                AcpContentBlock::text("dev-note"),
                AcpContentBlock::image("DEV_IMG", "image/gif"),
                AcpContentBlock::text("</developer>"),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("[tool_call_record id=\"tc_2\" name=\"shell\"] {\"cmd\":\"test\"}"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text("[result_record id=\"tc_2\" name=\"shell\" error=\"true\"]"),
                AcpContentBlock::text("exit 1\nstderr detail"),
                AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("Investigated failure"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text(CHECKPOINT_FOOTER),
                AcpContentBlock::text("Final question"),
                AcpContentBlock::image("FINAL_IMG", "image/jpeg"),
            ],
        );
    }

    #[test]
    fn build_replay_checkpoint_preserves_mid_turn_history_images_in_place_with_resume_prompt() {
        let mut assistant_call = msg(Role::Assistant, "Reading Cargo.toml");
        assistant_call.tool_calls.push(ToolCall {
            id: "tc_img".to_owned(),
            name: "read".to_owned(),
            arguments: json!({ "path": "Cargo.toml" }),
            native_type: None,
        });
        let mut tool_result = Message::new(
            Role::Tool,
            Content::Parts(vec![
                ContentPart::Text("[package]\nname = \"mixdog\"".to_owned(), None),
                ContentPart::Image(ImageSource::Base64 { data: "TOOL_IMG".to_owned(), mime_type: "image/webp".to_owned(), width: None, height: None }),
            ]),
        );
        tool_result.tool_call_id = Some("tc_img".to_owned());

        let messages = vec![
            msg(Role::System, "System"),
            Message::new(
                Role::User,
                Content::Parts(vec![
                    ContentPart::Text("Earlier turn".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 { data: "EARLIER_IMG".to_owned(), mime_type: "image/png".to_owned(), width: None, height: None }),
                ]),
            ),
            msg(Role::Assistant, "Earlier reply"),
            Message::new(
                Role::User,
                Content::Parts(vec![
                    ContentPart::Text("Inspect screenshot".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 { data: "MIDTURN_IMG".to_owned(), mime_type: "image/png".to_owned(), width: None, height: None }),
                    ContentPart::Text("then check Cargo.toml".to_owned(), None),
                ]),
            ),
            assistant_call,
            tool_result,
        ];

        let blocks = build_replay_checkpoint(&messages);
        assert_no_xml_tool_markup(&blocks);
        assert!(RESUME_MID_TURN_PROMPT.contains("structured MCP tool-calling channel"));
        assert_eq!(
            blocks,
            vec![
                AcpContentBlock::text(CHECKPOINT_HEADER),
                AcpContentBlock::text("<user>"),
                AcpContentBlock::text("Earlier turn"),
                AcpContentBlock::image("EARLIER_IMG", "image/png"),
                AcpContentBlock::text("</user>"),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("Earlier reply"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text("<user>"),
                AcpContentBlock::text("Inspect screenshot"),
                AcpContentBlock::image("MIDTURN_IMG", "image/png"),
                AcpContentBlock::text("then check Cargo.toml"),
                AcpContentBlock::text("</user>"),
                AcpContentBlock::text("<assistant>"),
                AcpContentBlock::text("Reading Cargo.toml"),
                AcpContentBlock::text("[tool_call_record id=\"tc_img\" name=\"read\"] {\"path\":\"Cargo.toml\"}"),
                AcpContentBlock::text("</assistant>"),
                AcpContentBlock::text("[result_record id=\"tc_img\" name=\"read\"]"),
                AcpContentBlock::text("[package]\nname = \"mixdog\""),
                AcpContentBlock::image("TOOL_IMG", "image/webp"),
                AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE),
                AcpContentBlock::text(CHECKPOINT_FOOTER),
                AcpContentBlock::text(RESUME_MID_TURN_PROMPT),
            ],
        );

        let saved = Ledger::from_request("conv-mid", &request("gemini-4-neon", Some("high"), messages[..3].to_vec(), vec![]));
        let full_req = request("gemini-4-neon", Some("high"), messages, vec![]);
        let (system_hash, tools_hash) = hash_system_and_tools("System", &full_req.tools);
        let restored = saved.restore_prompt(&full_req, &system_hash, &tools_hash).expect("matching prefix restores mid-turn suffix");
        assert_eq!(restored, std::iter::once(&blocks[0]).chain(&blocks[8..]).cloned().collect::<Vec<_>>());
    }

    #[test]
    fn large_tool_output_survives_mid_turn_recovery() {
        let mut tool_call = msg(Role::Assistant, "Running shell");
        tool_call.tool_calls.push(ToolCall { id: "c_big".to_owned(), name: "shell".to_owned(), arguments: json!({}), native_type: None });
        let output = "결과".repeat(45_000);
        let mut huge_tool = msg(Role::Tool, &output);
        huge_tool.tool_call_id = Some("c_big".to_owned());
        let blocks = build_replay_checkpoint(&[msg(Role::User, "run"), tool_call, huge_tool]);
        assert!(blocks.contains(&AcpContentBlock::text(output)));
        assert_eq!(blocks.last(), Some(&AcpContentBlock::text(RESUME_MID_TURN_PROMPT)));
    }

    #[test]
    fn format_tool_result_delivery_handles_inline_large_text_and_images() {
        // 1. Small plain text -> Inline
        let small = format_tool_result_delivery("c1", "read", &[AcpContentBlock::text("ok")], false);
        assert_eq!(small, ToolResultDelivery::Inline("ok".to_owned()));

        // Exactly at the limit -> still Inline
        let boundary = "a".repeat(MAX_INLINE_TOOL_RESULT_BYTES);
        let at_limit = format_tool_result_delivery("c2", "read", &[AcpContentBlock::text(boundary.clone())], false);
        assert_eq!(at_limit, ToolResultDelivery::Inline(boundary));

        // 2. Text over the limit -> Split
        let oversized = "b".repeat(MAX_INLINE_TOOL_RESULT_BYTES + 1);
        match format_tool_result_delivery("c3", "shell", &[AcpContentBlock::text(oversized.clone())], true) {
            ToolResultDelivery::Split { mcp_stub, steering_blocks } => {
                assert_no_xml_tool_markup(&[AcpContentBlock::text(mcp_stub.as_str())]);
                assert_no_xml_tool_markup(&steering_blocks);
                assert!(mcp_stub.contains("c3") && mcp_stub.contains("shell") && mcp_stub.contains("concurrent user message") && mcp_stub.len() < 512);
                assert!(mcp_stub.contains("[result_record id=\"c3\" name=\"shell\" error=\"true\"]"));
                assert_eq!(
                    steering_blocks,
                    vec![AcpContentBlock::text(format!("[result_record id=\"c3\" name=\"shell\" error=\"true\"]\n{oversized}\n{TOOL_RESULT_RECORD_CLOSE}"))]
                );
            }
            other => panic!("expected Split, got {other:?}"),
        }

        // 3. Small text + image -> Split with native image preserved in order
        let blocks = vec![AcpContentBlock::text("captured screenshot"), AcpContentBlock::image("PNGDATA", "image/png"), AcpContentBlock::text("after shot")];
        match format_tool_result_delivery("c4", "browser", &blocks, false) {
            ToolResultDelivery::Split { mcp_stub, steering_blocks } => {
                assert_no_xml_tool_markup(&[AcpContentBlock::text(mcp_stub.as_str())]);
                assert_no_xml_tool_markup(&steering_blocks);
                assert!(mcp_stub.contains("c4") && mcp_stub.contains("browser") && mcp_stub.contains("concurrent user message") && mcp_stub.len() < 512);
                assert!(mcp_stub.contains("[result_record id=\"c4\" name=\"browser\"]"));
                assert_eq!(
                    steering_blocks,
                    vec![
                        AcpContentBlock::text("[result_record id=\"c4\" name=\"browser\"]"),
                        AcpContentBlock::text("captured screenshot"),
                        AcpContentBlock::image("PNGDATA", "image/png"),
                        AcpContentBlock::text("after shot"),
                        AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE),
                    ]
                );
            }
            other => panic!("expected Split for image, got {other:?}"),
        }
    }

    #[test]
    fn format_late_tool_results_prompt_wraps_completed_detached_calls() {
        let blocks = format_late_tool_results_prompt(&[
            ("call_99".to_owned(), "shell".to_owned(), vec![AcpContentBlock::text("build succeeded")], false),
            (
                "call_100".to_owned(),
                "browser".to_owned(),
                vec![AcpContentBlock::text("page"), AcpContentBlock::image("DATA", "image/webp"), AcpContentBlock::text("footer")],
                true,
            ),
        ]);
        assert_no_xml_tool_markup(&blocks);
        assert_eq!(
            blocks,
            vec![
                AcpContentBlock::text(format!(
                    "The previous turn ended before the tool transport deadline while the host finished running `shell`. That execution has now completed; this is its actual result (do not repeat the call).\n[result_record id=\"call_99\" name=\"shell\"]\nbuild succeeded\n{TOOL_RESULT_RECORD_CLOSE}"
                )),
                AcpContentBlock::text(
                    "The previous turn ended before the tool transport deadline while the host finished running `browser`. That execution has now completed; this is its actual result (do not repeat the call).\n[result_record id=\"call_100\" name=\"browser\" error=\"true\"]"
                ),
                AcpContentBlock::text("page"),
                AcpContentBlock::image("DATA", "image/webp"),
                AcpContentBlock::text("footer"),
                AcpContentBlock::text(TOOL_RESULT_RECORD_CLOSE),
            ]
        );
    }

    fn assert_no_xml_tool_markup(blocks: &[AcpContentBlock]) {
        for block in blocks {
            if let AcpContentBlock::Text { text } = block {
                for forbidden in ["<tool_call", "</tool_call>", "<tool_result", "</tool_result>"] {
                    assert!(!text.contains(forbidden), "must not emit executable XML tag {forbidden}: {text}");
                }
            }
        }
    }

    #[test]
    fn compacted_fresh_replay_uses_non_executable_history_and_preserves_order_images_and_continuation() {
        let tools = vec![
            tool_def("browser", json!({ "type": "object" })),
            tool_def("shell", json!({ "type": "object" })),
            tool_def("read", json!({ "type": "object" })),
        ];
        let push_round = |messages: &mut Vec<Message>, id: &str, name: &str, args: Value, output: &str, is_error: bool| {
            let mut call = msg(Role::Assistant, "");
            call.tool_calls.push(ToolCall { id: id.to_owned(), name: name.to_owned(), arguments: args, native_type: None });
            let mut result = msg(Role::Tool, output);
            result.tool_call_id = Some(id.to_owned());
            result.is_error = is_error;
            messages.push(call);
            messages.push(result);
        };

        let mut pre_compact = vec![msg(Role::System, "System"), msg(Role::User, "Original request")];
        for idx in 0..40 {
            push_round(
                &mut pre_compact,
                &format!("mcp-call-old-{idx}"),
                "read",
                json!({ "path": format!("src/file_{idx}.rs") }),
                &format!("contents-{idx}"),
                false,
            );
        }
        assert_eq!(pre_compact.len(), 82);
        let ledger = Ledger::from_request("conv-598", &request("gemini-4-neon", Some("high"), pre_compact, tools.clone()));

        let mut browser_call = msg(Role::Assistant, "Inspecting screenshot");
        browser_call.tool_calls.push(ToolCall {
            id: "mcp-call-101".to_owned(),
            name: "browser".to_owned(),
            arguments: json!({ "b": 2, "a": 1 }),
            native_type: None,
        });
        let mut browser_result = Message::new(
            Role::Tool,
            Content::Parts(vec![
                ContentPart::Text("dom-head".to_owned(), None),
                ContentPart::Image(ImageSource::Base64 { data: "TOOL_SHOT_1".to_owned(), mime_type: "image/webp".to_owned(), width: None, height: None }),
                ContentPart::Text("dom-tail".to_owned(), None),
            ]),
        );
        browser_result.tool_call_id = Some("mcp-call-101".to_owned());

        let continuation = "<mixdog-runtime kind=\"compact-state\">\n<system-reminder>\n<active-turn-continuation>\nContinue from the retained execution records.\n</active-turn-continuation>\n</system-reminder>\n</mixdog-runtime>";
        let mut reminder = msg(Role::User, "Reply in Korean");
        reminder.source = Some(MessageSource::TailReminder);

        let mut compacted = vec![
            msg(Role::System, "System"),
            msg(Role::User, "<mixdog-runtime kind=\"compact-state\">\nCompacted summary.\n</mixdog-runtime>"),
            msg(Role::Assistant, "."),
            msg(Role::User, "<mixdog-runtime kind=\"runtime-control\">\nEarlier execution archived.\n</mixdog-runtime>"),
            Message::new(
                Role::User,
                Content::Parts(vec![
                    ContentPart::Text("Inspect screenshot and finish fix".to_owned(), None),
                    ContentPart::Image(ImageSource::Base64 { data: "USER_SHOT_1".to_owned(), mime_type: "image/png".to_owned(), width: None, height: None }),
                ]),
            ),
            browser_call,
            browser_result,
        ];
        push_round(&mut compacted, "mcp-call-102", "shell", json!({ "command": "cargo test" }), "exit 1\nstderr detail", true);
        for idx in 0..26 {
            push_round(
                &mut compacted,
                &format!("mcp-call-keep-{idx}"),
                "read",
                json!({ "path": format!("kept_{idx}.rs") }),
                &format!("kept-result-{idx}"),
                false,
            );
        }
        compacted.extend([msg(Role::User, continuation), reminder]);
        assert_eq!(compacted.len(), 63);

        let TurnPlan::Fresh { replay_blocks, .. } = plan_turn(Some(&ledger), &request("gemini-4-neon", Some("high"), compacted, tools)) else {
            panic!("compacted 82->63 request must plan a Fresh replay");
        };
        assert_no_xml_tool_markup(&replay_blocks);
        assert_eq!(replay_blocks[0], AcpContentBlock::text(CHECKPOINT_HEADER));

        let pos = |expected: AcpContentBlock| replay_blocks.iter().position(|b| b == &expected).unwrap_or_else(|| panic!("missing block {expected:?}"));
        let order = [
            pos(AcpContentBlock::text("<mixdog-runtime kind=\"compact-state\">\nCompacted summary.\n</mixdog-runtime>")),
            pos(AcpContentBlock::image("USER_SHOT_1", "image/png")),
            pos(AcpContentBlock::text("[tool_call_record id=\"mcp-call-101\" name=\"browser\"] {\"a\":1,\"b\":2}")),
            pos(AcpContentBlock::text("dom-head")),
            pos(AcpContentBlock::image("TOOL_SHOT_1", "image/webp")),
            pos(AcpContentBlock::text("dom-tail")),
            pos(AcpContentBlock::text("[tool_call_record id=\"mcp-call-102\" name=\"shell\"] {\"command\":\"cargo test\"}")),
            pos(AcpContentBlock::text("[result_record id=\"mcp-call-102\" name=\"shell\" error=\"true\"]")),
            pos(AcpContentBlock::text("exit 1\nstderr detail")),
            pos(AcpContentBlock::text("kept-result-25")),
            pos(AcpContentBlock::text(CHECKPOINT_FOOTER)),
            pos(AcpContentBlock::text(continuation)),
            pos(AcpContentBlock::text("Reply in Korean")),
        ];
        assert!(order.windows(2).all(|w| w[0] < w[1]), "expected strictly increasing replay positions, got {order:?}");
    }
}
