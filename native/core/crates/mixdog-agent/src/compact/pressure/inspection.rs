//! The Context inspector's reading and the readings kept for entry previews: every transcript message, system-prompt section,
//! reminder, attachment, reasoning block and tool definition of the gauge's request as one priced
//! entry, the entries summed per category, and the text of one entry on request.

use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_js::JsRegex;
use mixdog_js::math::ROUNDS_TO_A_MILLION;
use mixdog_js::math::round;
use mixdog_js::token_estimate::estimate_tokens;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::Header;
use super::StatusInput;
use super::composition::CountSource;
use super::composition::FixedContent;
use super::composition::FixedPart;
use super::composition::prompt_category;
use super::composition::tool_category;
use super::composition::with_loaded;
use super::num;
use super::reasoning::Reasoning;
use super::reasoning::ReasoningSource;
use super::reasoning::carried;
use super::status::CALIBRATION_MAX;
use super::status::CALIBRATION_MIN;
use super::status::Coverage;
use super::status::provider_coverage;
use super::status::section_bucket;
use super::status::section_heading;
use super::status::split_sections;
use super::status::strip_system_reminder;
use super::truthy;
use crate::compact::estimate::PER_MESSAGE_TOKENS;
use crate::compact::estimate::is_reasoning_block;
use crate::compact::tool_schema::RequestTools;
use crate::compact::tool_schema::ToolAnnotations;
use crate::compact::tool_schema::estimate_request_reserve_tokens;
use crate::compact::tool_schema::native_deferred;
use crate::compact::tool_schema::sha256_hex;
use crate::compact::tool_schema::tool_schema_signature;
use crate::message::AgentMessage;
use crate::message_row::role_name;
use crate::project::SUMMARY_PREFIX_ANCHOR;
use crate::project::classify_synthetic_user;
use crate::project::is_summary_message;
use crate::project::parse_task_notification;

const PREVIEW_LIMIT: usize = 32_000;
/// How many readings stay resolvable for entry previews (`INSPECTION_SNAPSHOT_LIMIT`).
const SNAPSHOT_LIMIT: usize = 4;
const ATTACHMENT_LABEL_LIMIT: usize = 3;
const OPAQUE_FIELDS: [&str; 8] = [
    "signature",
    "thinkingSignature",
    "thoughtSignature",
    "thought_signature",
    "encrypted_content",
    "encryptedContent",
    "encrypted_reasoning",
    "encryptedReasoning",
];
/// The context map's categories (key, label), in the order it shows them.
const CATEGORIES: [(&str, &str); 11] = [
    ("system", "System messages"),
    ("user", "User messages"),
    ("assistant", "Assistant messages"),
    ("reasoning", "Reasoning tokens"),
    ("toolResults", "Tool results"),
    ("attachments", "Attachments"),
    ("tools", "System tools"),
    ("mcp", "MCP tools"),
    ("agents", "Custom agents"),
    ("memory", "Memory files"),
    ("skills", "Skills"),
];
/// Prompt-head manifests that arrive as XML blocks with no heading (`NAMED_PROMPT_BLOCKS`).
const NAMED_PROMPT_BLOCKS: [(&str, &str); 2] = [("available-deferred-tools", "Deferred tool list"), ("mcp-instructions", "MCP instructions")];

static RUNTIME_CONTROL_OPEN: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r#"^\s*<mixdog-runtime\s+kind="(?:runtime-control|compact-state|context-attachment)"[^>]*>"#, "i"));
static RUNTIME_CONTROL_CLOSE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"</mixdog-runtime>\s*$", "i"));
static LEADING_REMINDER: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^\s*<system-reminder>[\s\S]*?<\/system-reminder>\s*", "i"));
static TRAILING_REMINDER: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"\s*<system-reminder>(?:(?!<\/?system-reminder>)[\s\S])*<\/system-reminder>\s*$", "i"));
static SKILL_BODY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^<skill>\n<name>([^<\n]+)<\/name>\n[\s\S]*\n<\/skill>$", ""));
static SKILL_ENTITY: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"&(amp|lt|gt|quot|apos);", "g"));
static CRLF: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\r\n?", "g"));
static CONTROL: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f-\u009f]", "g"));
static SPACES: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\s+", "g"));
// Node's `stripVTControlCharacters` pattern (v22).
static VT: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        concat!(
            r"[\u001B\u009B][\[\]()#;?]*(?:(?:(?:(?:;[-a-zA-Z\d/#&.:=?%@~_]+)*|[a-zA-Z\d]+(?:;[-a-zA-Z\d/#&.:=?%@~_]*)*)?",
            r"(?:\u0007|\u001B\u005C|\u009C))|(?:(?:\d{1,4}(?:;\d{0,4})*)?[\dA-PR-TZcf-nq-uy=><~]))"
        ),
        "g",
    )
});

// --- Text helpers ---------------------------------------------------------------

/// `terminalText(value)`.
fn terminal_text(value: &str) -> String {
    let stripped = VT.replace_all_with(value, |_| String::new());
    let lines = CRLF.replace_all_with(&stripped, |_| "\n".to_owned());
    CONTROL.replace_all_with(&lines, |_| String::new())
}

/// `label(value)`: one line of at most 120 UTF-16 units.
fn label(value: &str) -> String {
    let collapsed = SPACES.replace_all_with(&terminal_text(value), |_| " ".to_owned());
    mixdog_js::slice_utf16(mixdog_js::js_trim(&collapsed), 120)
}

/// `Number.prototype.toLocaleString()` (en-US) of an integer.
fn grouped(value: f64) -> String {
    let text = mixdog_js::number_to_string(value.abs());
    let (int, rest) = text.split_once('.').map_or((text.as_str(), String::new()), |(i, f)| (i, format!(".{f}")));
    let mut out = String::new();
    for (at, c) in int.chars().enumerate() {
        if at > 0 && (int.len() - at) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    format!("{}{out}{rest}", if value < 0.0 { "-" } else { "" })
}

/// `JSON.stringify(value, replacer, 2)` with opaque payloads and binary data left out (`previewJson`).
fn preview_json(value: &Value) -> String {
    fn redact(key: &str, value: &Value) -> Value {
        if OPAQUE_FIELDS.contains(&key) && value.is_string() {
            return json!("[Opaque data omitted]");
        }
        if value.get("type").and_then(Value::as_str) == Some("base64") {
            return json!("[Binary data omitted]");
        }
        match value {
            Value::Object(map) => Value::Object(map.iter().map(|(k, v)| (k.clone(), redact(k, v))).collect()),
            Value::Array(items) => Value::Array(items.iter().enumerate().map(|(i, v)| redact(&i.to_string(), v)).collect()),
            other => other.clone(),
        }
    }
    mixdog_js::json_stringify_indent(&redact("", value), 2)
}

/// `previewJson(x)` interpolated into a template: `undefined` reads as such.
fn preview_json_or_undefined(value: Option<&Value>) -> String {
    value.map_or_else(|| "undefined".to_owned(), preview_json)
}

/// `readableContent(content)`: readable fields only, never a whole message or replay envelope.
fn readable_content(content: Option<&Value>) -> String {
    let blocks: Vec<&Value> = match content {
        Some(Value::String(text)) => return text.clone(),
        Some(Value::Array(items)) => items.iter().collect(),
        Some(value) if truthy(Some(value)) => vec![value],
        _ => Vec::new(),
    };
    blocks
        .into_iter()
        .map(|block| {
            if let Value::String(text) = block {
                return text.clone();
            }
            let kind = block.get("type").and_then(Value::as_str);
            match kind {
                Some("image" | "image_url" | "input_image") => return "[Image omitted]".into(),
                Some("document" | "file" | "input_file") => return "[File omitted]".into(),
                Some("redacted_thinking") => return "[Opaque reasoning omitted]".into(),
                Some("tool_result") => return readable_content(block.get("content")),
                Some("tool_use" | "toolCall") => {
                    let name = block.get("name").filter(|n| truthy(Some(n))).map_or_else(|| "tool".to_owned(), mixdog_js::value_to_string);
                    let input = block.get("input").filter(|v| !v.is_null()).or_else(|| block.get("arguments"));
                    return format!("{name}\n{}", preview_json_or_undefined(input));
                }
                _ => {}
            }
            if let Some(text) = block.get("text").and_then(Value::as_str) {
                return text.to_owned();
            }
            if let Some(text) = block.get("thinking").and_then(Value::as_str) {
                return text.to_owned();
            }
            if let Some(summary) = block.get("summary").filter(|s| s.is_array()) {
                return readable_content(Some(summary));
            }
            "[Non-text content omitted]".into()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `messagePreview(message)` of a stored row.
fn message_preview(row: &Value) -> String {
    let mut parts = vec![readable_content(row.get("content"))];
    if let Some(calls) = row.get("toolCalls").and_then(Value::as_array) {
        for call in calls {
            let name = call
                .get("name")
                .filter(|n| truthy(Some(n)))
                .or_else(|| call.pointer("/function/name").filter(|n| truthy(Some(n))))
                .map_or_else(|| "tool".to_owned(), mixdog_js::value_to_string);
            let arguments = call.get("arguments").filter(|v| !v.is_null()).or_else(|| call.pointer("/function/arguments"));
            parts.push(format!("{name}\n{}", preview_json_or_undefined(arguments)));
        }
    }
    parts.into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// `skillMessageText(content)`.
fn skill_message_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|block| match block {
                Value::String(text) => text.clone(),
                other => other.get("text").filter(|t| truthy(Some(t))).map(mixdog_js::value_to_string).unwrap_or_default(),
            })
            .collect(),
        _ => String::new(),
    }
}

/// `contextShares(weights, total)`: integer shares of `total` that sum to it.
pub(super) fn context_shares(weights: &[f64], total: f64) -> Vec<f64> {
    let sum: f64 = weights.iter().sum();
    if sum == 0.0 {
        return vec![0.0; weights.len()];
    }
    let exact: Vec<f64> = weights.iter().map(|w| (w / sum) * total).collect();
    let mut shares: Vec<f64> = exact.iter().map(|e| e.floor()).collect();
    let mut remaining = total - shares.iter().sum::<f64>();
    let mut order: Vec<usize> = (0..exact.len()).collect();
    order.sort_by(|&a, &b| (exact[b] - shares[b]).partial_cmp(&(exact[a] - shares[a])).unwrap_or(std::cmp::Ordering::Equal));
    for index in order {
        let left = remaining;
        remaining -= 1.0;
        if left <= 0.0 {
            break;
        }
        shares[index] += 1.0;
    }
    shares
}

// --- Drafts -----------------------------------------------------------------------

/// The counter of the session's model, where its vocabulary is published: text priced by it is the model's count of
/// that text, not an estimate. `None` for a text whose count is not known yet: it stays an estimate until a later read.
pub struct TextCounter<'a> {
    pub count: &'a (dyn Fn(&str) -> Option<u64> + Sync),
}

/// Where an entry's tokens come from.
#[derive(Clone, Copy, PartialEq)]
enum Source {
    Estimate,
    /// The entry is text, counted with the model's vocabulary.
    Counted,
    /// Text counted with the model's vocabulary as it is stored, which a request may state another way (a tool's answer
    /// the request repeats is sent as a receipt).
    CountedStored,
    /// A share of a part the provider counted as one: the part is measured, how it divides is estimated.
    Measured,
    /// The provider's own figure of the entry.
    Reported,
    /// An estimate that is in the provider's tokens already: a reading is not to scale it.
    Sealed,
}

impl Source {
    fn name(self) -> Option<&'static str> {
        match self {
            Self::Estimate | Self::Measured | Self::Sealed => None,
            Self::Reported => Some("provider"),
            Self::Counted => Some("tokenizer"),
            Self::CountedStored => Some("tokenizer_approx"),
        }
    }

    /// The source of a category whose entries all come from this one.
    fn category_name(self) -> Option<&'static str> {
        if matches!(self, Self::Measured | Self::Reported) { Some("provider") } else { self.name() }
    }
}

/// What an entry's preview shows, kept until a reader opens it.
enum Preview {
    Text(String),
    Message(Value),
    Reasoning(Vec<Value>),
    Json(Value),
}

impl Preview {
    fn text(&self) -> String {
        match self {
            Self::Text(text) => text.clone(),
            Self::Message(row) => message_preview(row),
            Self::Reasoning(blocks) => readable_content(Some(&Value::Array(blocks.clone()))),
            Self::Json(value) => preview_json(value),
        }
    }
}

struct Draft {
    /// The entry as listed, in Node's key order; `tokens` and `estimatedTokens` are filled at the end.
    fields: Map<String, Value>,
    tokens: f64,
    estimated: f64,
    source: Source,
    attachment: bool,
    message_index: Option<usize>,
    /// The tools an assistant turn called, with what each result cost (`results`).
    results: Option<Vec<(String, f64)>>,
    /// The kind of the request's fixed part the entry is of ([`FixedPart`]), with its category.
    fixed: Option<FixedKind>,
    preview: Preview,
}

#[derive(Clone, Copy, PartialEq)]
enum FixedKind {
    Text,
    Tools,
}

impl Draft {
    fn new(fields: Vec<(&str, Value)>, tokens: f64, message_index: Option<usize>, preview: Preview) -> Self {
        let mut map = Map::new();
        for (key, value) in fields {
            map.insert(key.to_owned(), value);
        }
        Self { fields: map, tokens, estimated: 0.0, source: Source::Estimate, attachment: false, message_index, results: None, fixed: None, preview }
    }

    fn priced_by(mut self, source: Source) -> Self {
        self.source = source;
        self
    }

    fn of_fixed(mut self, kind: Option<FixedKind>) -> Self {
        self.fixed = kind;
        self
    }

    fn category(&self) -> &str {
        self.fields.get("category").and_then(Value::as_str).unwrap_or_default()
    }

    fn id(&self) -> &str {
        self.fields.get("id").and_then(Value::as_str).unwrap_or_default()
    }

    fn entry(&self) -> Value {
        let mut out = self.fields.clone();
        out.insert("tokens".into(), num(self.tokens));
        out.insert("estimatedTokens".into(), num(self.estimated));
        if let Some(source) = self.source.name() {
            out.insert("tokenSource".into(), json!(source));
        }
        Value::Object(out)
    }
}

/// One section of a system prompt or reminder.
pub(super) struct Section {
    pub(super) text: String,
    label: String,
    category: Option<&'static str>,
    group: Option<&'static str>,
}

impl Section {
    fn plain(text: String) -> Self {
        Self { text, label: String::new(), category: None, group: None }
    }
}

fn markdown_sections(text: &str) -> Vec<Section> {
    split_sections(text).into_iter().map(Section::plain).collect()
}

/// `promptSections(text)`: the named XML blocks carved out first, each as its own section.
pub(super) fn prompt_sections(text: &str) -> Vec<Section> {
    let mut named = Vec::new();
    let mut rest = text.to_owned();
    for (tag, name) in NAMED_PROMPT_BLOCKS {
        let block = JsRegex::new_static(&format!(r"<{tag}>[\s\S]*?</{tag}>"), "gi");
        let found: Vec<String> = block.find_iter(&rest).map(|r| rest[r].to_owned()).collect();
        rest = block.replace_all_with(&rest, |_| String::new());
        named.extend(found.into_iter().map(|text| Section { text, label: name.to_owned(), category: None, group: None }));
    }
    let mut out = markdown_sections(&rest);
    out.extend(named);
    out
}

/// `reminderSections(text)`.
fn reminder_sections(text: &str) -> Vec<Section> {
    let opened = RUNTIME_CONTROL_OPEN.replace_all_with(text, |_| String::new());
    let closed = RUNTIME_CONTROL_CLOSE.replace_all_with(&opened, |_| String::new());
    markdown_sections(&strip_system_reminder(&closed))
}

/// `sectionDrafts(sections, index, tokens, reminder)`: with every section counted each is its own count, else its share of
/// `tokens`.
fn section_drafts(sections: Vec<Section>, index: usize, tokens: f64, reminder: bool, suffix: &str, counter: Option<&TextCounter<'_>>) -> Vec<Draft> {
    // Every section is asked for, known or not: the missing ones are what is counted for the next read.
    let counts: Vec<Option<u64>> = sections.iter().map(|s| counter.and_then(|counter| (counter.count)(&s.text))).collect();
    let counted: Option<Vec<f64>> = counts.into_iter().map(|count| count.map(|tokens| tokens as f64)).collect();
    let source = if counted.is_some() { Source::Counted } else { Source::Estimate };
    let shares = counted.unwrap_or_else(|| context_shares(&sections.iter().map(|s| estimate_tokens(&s.text) as f64).collect::<Vec<_>>(), tokens));
    sections
        .into_iter()
        .enumerate()
        .map(|(at, section)| {
            let heading = section_heading(&section.text)
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| if reminder { "System reminder" } else { "System prompt" }.to_owned());
            let skill_label = match mixdog_js::js_to_lowercase(mixdog_js::js_trim(&heading)).as_str() {
                "skills" => Some("Skill instructions"),
                "available-skills" => Some("Available skills"),
                _ => None,
            };
            let category = section.category.unwrap_or_else(|| match section_bucket(&section.text) {
                _ if !reminder => prompt_category(&section.text),
                "memory" => "memory",
                _ => "system",
            });
            let group = section.group.unwrap_or(if reminder { "reminder" } else { "instruction" });
            let shown = if !section.label.is_empty() { section.label.as_str() } else { skill_label.unwrap_or(&heading) };
            Draft::new(
                vec![
                    ("id", json!(format!("message:{index}:section:{at}{suffix}"))),
                    ("category", json!(category)),
                    ("group", json!(group)),
                    ("label", json!(label(shown))),
                    ("tokens", Value::Null),
                    ("kind", json!("instruction")),
                ],
                shares[at],
                Some(index),
                Preview::Text(section.text),
            )
            .priced_by(source)
        })
        .collect()
}

/// The count of a stored row that is one text. `None` for a row that carries anything else (a tool call, an image, a
/// reasoning block) or several texts, which a request joins in its own way: it stays an estimate.
fn counted_row(row: &Value, counter: Option<&TextCounter<'_>>) -> Option<f64> {
    let counter = counter?;
    if row.get("toolCalls").and_then(Value::as_array).is_some_and(|calls| !calls.is_empty()) {
        return None;
    }
    let text = match row.get("content")? {
        Value::String(text) => text,
        Value::Array(items) => match items.as_slice() {
            [Value::String(text)] => text,
            [block] if block.get("type").and_then(Value::as_str) == Some("text") => block.get("text")?.as_str()?,
            _ => return None,
        },
        _ => return None,
    };
    (counter.count)(text).map(|tokens| tokens as f64)
}

/// One attachment of a message (`messageAttachmentBreakdown` items).
struct Attachment {
    kind: &'static str,
    label: String,
    tokens: f64,
}

fn attachments_of(message: &AgentMessage, input: &StatusInput<'_>) -> Vec<Attachment> {
    let mut items: Vec<Attachment> = input
        .signer
        .images
        .images(message)
        .iter()
        .map(|image| Attachment {
            kind: "image",
            label: image.size().map_or_else(String::new, |(w, h)| format!("{}×{}", mixdog_js::number_to_string(w), mixdog_js::number_to_string(h))),
            tokens: image.allowance() as f64,
        })
        .collect();
    if let Content::Parts(parts) = &message.message.content {
        for part in parts {
            let mime = match part {
                // A stored picture is a file part too, listed above.
                ContentPart::File { mime_type, .. } if mime_type.trim().to_lowercase().starts_with("image/") => continue,
                ContentPart::File { mime_type, text: None, .. } => mime_type.clone(),
                ContentPart::Document { source: DocumentSource::Base64 { media_type, .. }, .. } => media_type.clone(),
                ContentPart::Document { source: DocumentSource::Text { media_type, .. }, .. } => media_type.clone().unwrap_or_default(),
                ContentPart::Document { .. } => String::new(),
                _ => continue,
            };
            let tokens = input.meter.media.part(part).tokens as f64;
            items.push(Attachment { kind: "file", label: if mime.is_empty() { "file".into() } else { mime }, tokens });
        }
    }
    items
}

/// `attachmentDraft(attachments, index, identity)`.
fn attachment_draft(items: &[Attachment], index: usize, identity: Option<(&str, f64, &str)>) -> Option<Draft> {
    let tokens: f64 = items.iter().map(|i| i.tokens).sum();
    if tokens == 0.0 {
        return None;
    }
    let mut shown: Vec<String> =
        items.iter().take(ATTACHMENT_LABEL_LIMIT).map(|i| if i.label.is_empty() { i.kind.to_owned() } else { i.label.clone() }).collect();
    if items.len() > ATTACHMENT_LABEL_LIMIT {
        shown.push(format!("+{}", items.len() - ATTACHMENT_LABEL_LIMIT));
    }
    let preview = items
        .iter()
        .map(|i| [i.kind.to_owned(), i.label.clone(), grouped(i.tokens)].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join(" · "))
        .collect::<Vec<_>>()
        .join("\n");
    let (role, ordinal, name) = identity.unwrap_or(("", 0.0, ""));
    let mut fields = vec![
        ("id", json!(format!("message:{index}:attachment"))),
        ("category", json!("attachments")),
        ("group", json!(if role.is_empty() { "instruction" } else { role })),
        ("label", json!(label(&shown.join(" · ")))),
        ("tokens", Value::Null),
        ("kind", json!("attachment")),
    ];
    if !role.is_empty() {
        fields.push(("role", json!(role)));
    }
    if ordinal != 0.0 {
        fields.push(("ordinal", num(ordinal)));
    }
    if !name.is_empty() {
        fields.push(("name", json!(name)));
    }
    let mut draft = Draft::new(fields, tokens, Some(index), Preview::Text(preview));
    draft.attachment = true;
    Some(draft)
}

/// The row without its reasoning blocks (`reasoning.message`, as far as the preview reads it).
fn without_reasoning(row: &Value) -> Value {
    let mut row = row.clone();
    if let Some(Value::Array(items)) = row.get_mut("content") {
        items.retain(|b| !is_reasoning_block(b));
    }
    row
}

/// A message with other content (the meters read a message, so a split one is priced as itself).
fn with_content(message: &AgentMessage, content: Content) -> AgentMessage {
    let mut out = message.clone();
    out.message.content = content;
    out
}

/// `splitInjectedContext(message)`: the human part of a user message and the runtime context around it, at the
/// producer's own boundaries first, else at reminder envelopes on the edges of a string.
fn split_injected(message: &AgentMessage, row: &Value) -> Option<(AgentMessage, Value, String)> {
    if message.role() != Role::User {
        return None;
    }
    producer_context_split(message, row).or_else(|| reminder_edge_split(message, row))
}

fn producer_context_split(message: &AgentMessage, row: &Value) -> Option<(AgentMessage, Value, String)> {
    let context = row.pointer("/meta/runtimeUserContext")?;
    let (prefix, suffix) = (context.get("prefix").and_then(Value::as_str)?, context.get("suffix").and_then(Value::as_str)?);
    let injected = [prefix, suffix].into_iter().filter(|p| !p.is_empty()).collect::<Vec<_>>().join("\n");
    let stripped = match (&message.message.content, row.get("content")) {
        (Content::Text(text), Some(Value::String(_))) => {
            (mixdog_js::utf16_len(text) >= mixdog_js::utf16_len(prefix) + mixdog_js::utf16_len(suffix) && text.starts_with(prefix) && text.ends_with(suffix))
                .then(|| {
                    let inner = text[prefix.len()..text.len() - suffix.len()].to_owned();
                    (Content::Text(inner.clone().into()), Value::String(inner))
                })
        }
        (Content::Parts(parts), Some(Value::Array(items))) => {
            let is_text = |item: Option<&Value>, want: &str| {
                item.is_some_and(|i| i.get("type").and_then(Value::as_str) == Some("text") && i.get("text").and_then(Value::as_str) == Some(want))
            };
            let (head, tail) = (usize::from(!prefix.is_empty()), usize::from(!suffix.is_empty()));
            let fits =
                (prefix.is_empty() || is_text(items.first(), prefix)) && (suffix.is_empty() || is_text(items.last(), suffix)) && items.len() >= head + tail;
            (fits && parts.len() == items.len())
                .then(|| (Content::Parts(parts[head..parts.len() - tail].to_vec()), Value::Array(items[head..items.len() - tail].to_vec())))
        }
        _ => None,
    };
    let (content, json) = stripped?;
    let mut row = row.clone();
    row["content"] = json;
    Some((with_content(message, content), row, injected))
}

fn reminder_edge_split(message: &AgentMessage, row: &Value) -> Option<(AgentMessage, Value, String)> {
    let Some(Value::String(original)) = row.get("content") else { return None };
    let mut content = original.as_str();
    let mut injected = Vec::new();
    while let Some(found) = LEADING_REMINDER.find(content) {
        injected.push(&content[found.clone()]);
        content = &content[found.end..];
    }
    while let Some(found) = TRAILING_REMINDER.find(content) {
        injected.push(&content[found.clone()]);
        content = &content[..found.start];
    }
    if mixdog_js::js_trim(content).is_empty() || injected.is_empty() {
        return None;
    }
    let mut row = row.clone();
    row["content"] = json!(content);
    Some((with_content(message, Content::Text(content.to_owned().into())), row, injected.join("\n")))
}

/// `runtimeAuthored(message, text)`.
fn runtime_authored(message: &AgentMessage, text: &str) -> bool {
    if mixdog_js::js_trim(text).is_empty() {
        return false;
    }
    if RUNTIME_CONTROL_OPEN.is_match(text) || parse_task_notification(text).is_some() {
        return true;
    }
    classify_synthetic_user(&with_content(message, Content::Text(text.to_owned().into()))).is_some()
}

/// The skill a user message carries as its body (`latestSkillBodies([message])[0].name`).
fn skill_body_name(text: &str) -> Option<String> {
    let caps = SKILL_BODY.captures(mixdog_js::js_trim_start(text))?;
    let name = caps.get(1)?;
    Some(SKILL_ENTITY.replace_all_with(name, |c| {
        match c.get(1) {
            Some("amp") => "&",
            Some("lt") => "<",
            Some("gt") => ">",
            Some("quot") => "\"",
            _ => "'",
        }
        .to_owned()
    }))
}

/// The text of a message that is a loaded skill's body alone, in a request the provider has read: one it has not read stays
/// here, and is not sent out to be counted.
pub(super) fn sent_skill_body(input: &StatusInput<'_>, index: usize, message: &AgentMessage) -> Option<String> {
    let read = input.session.get("contextPressureBaselineMessageCount").and_then(Value::as_u64)?;
    if message.source != Some(crate::message::Source::Skill) || index as u64 >= read {
        return None;
    }
    Some(message.text()).filter(|text| skill_body_name(text).is_some())
}

/// `frameSections(message, text, reminder)`.
fn frame_sections(role: Role, text: &str, reminder: bool) -> Vec<Section> {
    if reminder {
        if let Some(name) = skill_body_name(text) {
            return vec![Section { text: text.to_owned(), label: format!("Skill: {name}"), category: Some("skills"), group: Some("loaded") }];
        }
        if parse_task_notification(text).is_some() {
            return vec![Section { text: text.to_owned(), label: "Task notification".into(), category: None, group: None }];
        }
        return reminder_sections(text);
    }
    if matches!(role, Role::System | Role::Developer) {
        return prompt_sections(text);
    }
    Vec::new()
}

/// `toolCallNames(messages)`: call id to tool name, from the turns that issued the calls.
fn tool_call_names(rows: &[Value]) -> std::collections::HashMap<String, String> {
    let mut names = std::collections::HashMap::new();
    for row in rows {
        if row.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        for call in row.get("toolCalls").and_then(Value::as_array).into_iter().flatten() {
            let name = call.get("name").filter(|n| truthy(Some(n))).or_else(|| call.pointer("/function/name").filter(|n| truthy(Some(n))));
            if let (Some(id), Some(name)) = (call.get("id").filter(|i| truthy(Some(i))), name) {
                names.insert(mixdog_js::value_to_string(id), mixdog_js::value_to_string(name));
            }
        }
        for block in row.get("content").and_then(Value::as_array).into_iter().flatten() {
            let kind = block.get("type").and_then(Value::as_str);
            if matches!(kind, Some("tool_use" | "toolCall"))
                && let (Some(id), Some(name)) = (block.get("id").filter(|i| truthy(Some(i))), block.get("name").filter(|n| truthy(Some(n))))
            {
                names.insert(mixdog_js::value_to_string(id), mixdog_js::value_to_string(name));
            }
        }
    }
    names
}

fn reasoning_draft(index: usize, reasoning: Reasoning) -> Draft {
    Draft::new(
        vec![
            ("id", json!(format!("reasoning:{index}"))),
            ("category", json!("reasoning")),
            ("group", json!("assistant")),
            ("label", json!("Reasoning tokens")),
            ("kind", json!("reasoning")),
            ("tokens", Value::Null),
        ],
        reasoning.tokens,
        Some(index),
        Preview::Reasoning(reasoning.blocks),
    )
    .priced_by(match reasoning.source {
        ReasoningSource::Reported => Source::Reported,
        ReasoningSource::Sealed => Source::Sealed,
        ReasoningSource::Text => Source::Estimate,
    })
}

fn tool_result_draft(
    index: usize,
    row: &Value,
    tokens: f64,
    call_names: &std::collections::HashMap<String, String>,
    next_ordinal: &mut impl FnMut(String) -> f64,
) -> (Draft, String, f64) {
    let call_id = row.get("toolCallId").map(mixdog_js::value_to_string).unwrap_or_default();
    let fallback = row.get("name").filter(|n| truthy(Some(n))).map(mixdog_js::value_to_string);
    let tool_name = label(&call_names.get(&call_id).cloned().or(fallback).unwrap_or_else(|| "tool".into()));
    let ordinal = next_ordinal(format!("tool:{tool_name}"));
    let draft = Draft::new(
        vec![
            ("id", json!(format!("message:{index}"))),
            ("category", json!("toolResults")),
            ("group", json!(tool_name)),
            ("name", json!(tool_name)),
            ("ordinal", num(ordinal)),
            ("label", json!(label(&format!("{tool_name} · {}", mixdog_js::number_to_string(ordinal))))),
            ("tokens", Value::Null),
            ("kind", json!("toolResult")),
        ],
        tokens,
        Some(index),
        Preview::Message(row.clone()),
    );
    (draft, tool_name, ordinal)
}

fn conversation_draft(index: usize, role: Role, group: &str, ordinal: f64, name: &str, tokens: f64, row: &Value) -> Draft {
    let role_text = role_name(role);
    let category = if group == "summary" || role == Role::Developer {
        "system"
    } else if matches!(role, Role::System | Role::User) {
        role_text
    } else {
        "assistant"
    };
    let ordinal_text = mixdog_js::number_to_string(ordinal);
    let shown = if name.is_empty() { format!("{role_text} · {ordinal_text}") } else { format!("{role_text} · {ordinal_text} · {name}") };
    let mut fields = vec![
        ("id", json!(format!("message:{index}"))),
        ("category", json!(category)),
        ("group", json!(group)),
        ("label", json!(label(&shown))),
        ("role", json!(role_text)),
        ("ordinal", num(ordinal)),
    ];
    if !name.is_empty() {
        fields.push(("name", json!(label(name))));
    }
    fields.extend([("tokens", Value::Null), ("kind", json!("message"))]);
    let mut draft = Draft::new(fields, tokens, Some(index), Preview::Message(without_reasoning(row)));
    draft.results = Some(Vec::new());
    draft
}

fn publish_tool_results(drafts: &mut [Draft]) {
    for draft in drafts {
        if let Some(results) = draft.results.take()
            && !results.is_empty()
        {
            let list = results.into_iter().map(|(name, tokens)| json!({ "name": name, "tokens": num(tokens) })).collect();
            draft.fields.insert("toolResults".into(), Value::Array(list));
        }
    }
}

/// `messageDrafts(messages)`: the drafts of every transcript message, turns numbered per role and tool results per tool.
fn message_drafts(messages: &[AgentMessage], input: &StatusInput<'_>, counter: Option<&TextCounter<'_>>) -> Vec<Draft> {
    let rows: Vec<Value> = messages.iter().map(|m| input.signer.rows.row(m)).collect();
    let call_names = tool_call_names(&rows);
    let mut ordinals: std::collections::HashMap<String, f64> = std::collections::HashMap::new();
    let mut next_ordinal = |key: String| {
        let slot = ordinals.entry(key).or_insert(0.0);
        *slot += 1.0;
        *slot
    };
    let mut drafts: Vec<Draft> = Vec::new();
    let mut open_turn: Option<usize> = None;
    for (index, original) in messages.iter().enumerate() {
        let split = split_injected(original, &rows[index]);
        let (message, row) = match &split {
            Some((message, row, _)) => (message, row),
            None => (original, &rows[index]),
        };
        let injected = split.as_ref().map(|(_, _, injected)| injected.as_str()).unwrap_or_default();
        let attachments = attachments_of(message, input);
        let attachment_tokens: f64 = attachments.iter().map(|a| a.tokens).sum();
        let reasoning = carried(message, input);
        // Only what the meter's price of the message holds of its reasoning is taken off it.
        let priced_reasoning = input.meter.reasoning_tokens(message) as f64;
        let mut tokens = input.meter.message(original) as f64 - attachment_tokens - priced_reasoning;
        let text = skill_message_text(row.get("content"));
        if !injected.is_empty() {
            let body_weight =
                if mixdog_js::js_trim(&text).is_empty() { 0.0 } else { input.meter.message(message) as f64 - attachment_tokens - priced_reasoning };
            let shares = context_shares(&[estimate_tokens(injected) as f64, body_weight], tokens);
            drafts.extend(section_drafts(reminder_sections(injected), index, shares[0], true, ":injected", counter));
            tokens = shares[1];
        }
        if let Some(reasoning) = reasoning {
            drafts.push(reasoning_draft(index, reasoning));
        }
        let role = message.role();
        let summary = role == Role::User && (is_summary_message(message) || text.starts_with(SUMMARY_PREFIX_ANCHOR));
        let reminder = role == Role::User && !summary && runtime_authored(message, &text);
        let sections = frame_sections(role, &text, reminder);
        if !sections.is_empty() {
            let fixed = (role == Role::System || sent_skill_body(input, index, original).is_some()).then_some(FixedKind::Text);
            drafts.extend(section_drafts(sections, index, tokens, reminder, "", counter).into_iter().map(|draft| draft.of_fixed(fixed)));
            drafts.extend(attachment_draft(&attachments, index, None));
            continue;
        }
        // What is left is the message's body: one text is counted, anything else keeps its estimate. A tool search's
        // answer is sent as the definitions it found, whatever its text.
        let counted = if attachments.is_empty() && message.message.native_tool_search.is_none() { counted_row(row, counter) } else { None };
        let source = match counted {
            None => Source::Estimate,
            Some(_) if role == Role::Tool => Source::CountedStored,
            Some(_) => Source::Counted,
        };
        let tokens = counted.unwrap_or(tokens);
        let role_text = role_name(role);
        if role == Role::Tool {
            let (draft, tool_name, ordinal) = tool_result_draft(index, row, tokens, &call_names, &mut next_ordinal);
            drafts.push(draft.priced_by(source));
            if let Some(turn) = open_turn {
                drafts[turn].results.get_or_insert_with(Vec::new).push((tool_name.clone(), tokens));
            }
            drafts.extend(attachment_draft(&attachments, index, Some(("tool", ordinal, &tool_name))));
            continue;
        }
        open_turn = None;
        if !injected.is_empty() && mixdog_js::js_trim(&text).is_empty() && attachments.is_empty() {
            continue;
        }
        let group = if summary { "summary" } else { role_text };
        let ordinal = next_ordinal(group.to_owned());
        let name = row.get("name").filter(|n| truthy(Some(n))).map(mixdog_js::value_to_string).unwrap_or_default();
        let draft = conversation_draft(index, role, group, ordinal, &name, tokens, row);
        drafts.push(draft.priced_by(source));
        let turn = drafts.len() - 1;
        drafts.extend(attachment_draft(&attachments, index, Some((role_text, ordinal, &if name.is_empty() { String::new() } else { label(&name) }))));
        if role == Role::Assistant {
            open_turn = Some(turn);
        }
    }
    publish_tool_results(&mut drafts);
    drafts
}

/// One tool of the request as the inspector meters it on its own.
enum Tool<'a> {
    Native(&'a Value),
    Defined(&'a ToolDefinition),
}

fn tool_identity(tool: &Tool<'_>, annotations_of: &dyn Fn(&str) -> ToolAnnotations) -> (String, ToolAnnotations, Value, Option<String>) {
    match tool {
        Tool::Native(value) => {
            let name = value.get("name").filter(|n| truthy(Some(n))).map(mixdog_js::value_to_string).unwrap_or_default();
            let shown = value.get("name").filter(|n| truthy(Some(n))).or_else(|| value.get("type").filter(|t| truthy(Some(t)))).map(mixdog_js::value_to_string);
            (name, ToolAnnotations::of_native(value), (*value).clone(), shown)
        }
        Tool::Defined(definition) => {
            let mut wire = json!({ "name": definition.name, "description": definition.description });
            if !definition.input_schema.is_null() {
                wire["input_schema"] = definition.input_schema.clone();
            }
            if definition.defer_loading {
                wire["defer_loading"] = Value::Bool(true);
            }
            let shown = (!definition.name.is_empty()).then(|| definition.name.clone());
            (definition.name.clone(), annotations_of(&definition.name), wire, shown)
        }
    }
}

/// `toolDrafts(tools, deferredCatalogNames)`: one draft per tool definition, priced by its share of the schema tokens.
fn tool_drafts(tools: &RequestTools<'_>, deferred_catalog: &[String], annotations_of: &dyn Fn(&str) -> ToolAnnotations) -> (Vec<Draft>, f64, f64) {
    let list: Vec<Tool<'_>> = tools.native.iter().map(Tool::Native).chain(tools.defined.iter().map(Tool::Defined)).collect();
    let deferred = |tool: &Tool<'_>| match tool {
        Tool::Native(value) => native_deferred(value),
        Tool::Defined(definition) => definition.defer_loading,
    };
    let weights: Vec<f64> = list
        .iter()
        .map(|tool| {
            if deferred(tool) {
                return 0.0;
            }
            let alone = match tool {
                Tool::Native(value) => RequestTools { native: std::slice::from_ref(*value), defined: &[] },
                Tool::Defined(definition) => RequestTools { native: &[], defined: std::slice::from_ref(*definition) },
            };
            estimate_request_reserve_tokens(&alone) as f64
        })
        .collect();
    let schema_tokens = estimate_request_reserve_tokens(tools) as f64;
    let shares = context_shares(&weights, schema_tokens);
    let drafts = list
        .iter()
        .enumerate()
        .map(|(index, tool)| {
            let (name, annotations, preview, shown) = tool_identity(tool, annotations_of);
            let category = tool_category(&name, &annotations);
            let state = if matches!(tool, Tool::Native(_)) {
                "native"
            } else if deferred(tool) {
                "deferred"
            } else if deferred_catalog.contains(&name) {
                "loaded"
            } else {
                "active"
            };
            Draft::new(
                vec![
                    ("id", json!(format!("tool:{index}"))),
                    ("category", json!(category)),
                    ("group", json!(state)),
                    ("state", json!(state)),
                    ("label", json!(label(&shown.unwrap_or_else(|| format!("Tool {}", index + 1))))),
                    ("tokens", Value::Null),
                    ("kind", json!("tool")),
                ],
                shares[index],
                None,
                Preview::Json(preview),
            )
            .of_fixed((matches!(tool, Tool::Defined(_)) && !deferred(tool)).then_some(FixedKind::Tools))
        })
        .collect();
    (drafts, schema_tokens, shares.iter().sum())
}

/// Gives the entries of every part the provider counted their shares of that count.
fn take_provider_counts(drafts: &mut [Draft], fixed: &[FixedPart]) {
    for part in fixed {
        let Some((tokens, CountSource::Provider)) = part.counted else { continue };
        let kind = if matches!(part.content, FixedContent::Text(_)) { FixedKind::Text } else { FixedKind::Tools };
        let own: Vec<usize> = (0..drafts.len()).filter(|&i| drafts[i].fixed == Some(kind) && drafts[i].category() == part.category).collect();
        let shares = context_shares(&own.iter().map(|&i| drafts[i].tokens).collect::<Vec<_>>(), tokens);
        for (&i, share) in own.iter().zip(shares) {
            drafts[i].tokens = share;
            drafts[i].source = Source::Measured;
        }
    }
}

/// `sizes` as they sum to `total` below their own sum: the excess comes off the largest, and off the next as well once the
/// largest is level with it.
fn off_the_largest(sizes: &[f64], total: f64) -> Vec<f64> {
    let mut order: Vec<usize> = (0..sizes.len()).collect();
    order.sort_by(|&a, &b| sizes[b].total_cmp(&sizes[a]));
    let mut out = sizes.to_vec();
    let mut smaller: f64 = sizes.iter().sum();
    for level in 1..=order.len() {
        smaller -= sizes[order[level - 1]];
        let next = order.get(level).map_or(0.0, |&i| sizes[i]);
        if (total - smaller) / level as f64 >= next {
            for (&i, share) in order.iter().zip(context_shares(&vec![1.0; level], total - smaller)) {
                out[i] = share;
            }
            break;
        }
    }
    out
}

/// Whether the views write both figures alike: from 1,000 in tenths of a thousand, from 10,000 in thousands, then in millions.
fn shown_alike(a: f64, b: f64) -> bool {
    let unit = |tokens: f64| match tokens {
        t if t >= 10_000_000.0 => 1_000_000.0,
        t if t >= ROUNDS_TO_A_MILLION => 100_000.0,
        t if t >= 10_000.0 => 1_000.0,
        t if t >= 1_000.0 => 100.0,
        _ => 1.0,
    };
    unit(a) == unit(b) && round(a / unit(a)) == round(b / unit(b))
}

/// Takes what the drafts at `own` hold beyond `total` off the largest of them: the estimates together, or a category's counts.
/// Beside counts that fill the reading the estimates stay as they are, and only the count that carries the excess changes; it
/// is an estimate from there on when its shown figure tells.
fn take_excess(drafts: &mut [Draft], own: &[usize], total: f64) {
    let is_count = |d: &Draft| matches!(d.source, Source::Counted | Source::Measured | Source::Reported);
    let mut parts: Vec<Vec<usize>> = vec![own.iter().copied().filter(|&i| !is_count(&drafts[i])).collect()];
    parts.extend(CATEGORIES.iter().map(|(key, _)| own.iter().copied().filter(|&i| is_count(&drafts[i]) && drafts[i].category() == *key).collect()));
    let sizes: Vec<f64> = parts.iter().map(|part: &Vec<usize>| part.iter().map(|&i| drafts[i].tokens).sum()).collect();
    for ((part, size), left) in parts.iter().zip(&sizes).zip(off_the_largest(&sizes, total)) {
        if left == *size {
            continue;
        }
        let shares = context_shares(&part.iter().map(|&i| drafts[i].tokens).collect::<Vec<_>>(), left);
        for (&i, share) in part.iter().zip(shares) {
            drafts[i].tokens = share;
            if is_count(&drafts[i]) && !shown_alike(*size, left) {
                drafts[i].source = Source::Estimate;
            }
        }
    }
}

/// `calibrateDrafts(drafts, coverage)`: the drafts the provider's count covers redistributed to sum to it. A draft that is
/// a count already (an attachment's allowance, counted text, reported reasoning) or an estimate in the provider's tokens
/// (sealed reasoning) keeps it; the rest share what the count leaves. Where that is less than they are, see [`take_excess`].
fn calibrate(drafts: &mut [Draft], coverage: Option<&Coverage>) -> Value {
    let in_provider_tokens = |d: &Draft| matches!(d.source, Source::Counted | Source::Measured | Source::Reported | Source::Sealed);
    let fixed_draft = |d: &Draft| d.attachment || in_provider_tokens(d);
    let raw_total: f64 = drafts.iter().map(|d| d.tokens).sum();
    for draft in drafts.iter_mut() {
        draft.estimated = draft.tokens;
    }
    let estimate = || json!({ "source": "estimate", "estimatedTokens": num(raw_total) });
    let Some(coverage) = coverage.filter(|c| c.tokens > 0.0) else { return estimate() };
    let count = coverage.count;
    let covered = |d: &Draft| d.message_index.is_none_or(|i| i < count);
    let fixed: f64 = drafts.iter().filter(|d| covered(d) && fixed_draft(d)).map(|d| d.tokens).sum();
    let scalable: Vec<usize> = (0..drafts.len()).filter(|&i| covered(&drafts[i]) && !fixed_draft(&drafts[i])).collect();
    let scalable_raw: f64 = scalable.iter().map(|&i| drafts[i].tokens).sum();
    if scalable_raw <= 0.0 && fixed <= coverage.tokens {
        return estimate();
    }
    let ratio = (coverage.tokens - fixed) / scalable_raw;
    // Beside counted text the estimates are what is left of the request, a small part of it: whether the reading
    // describes this request is judged on the whole, and the estimates past its coverage follow the whole too.
    let counted = drafts.iter().any(in_provider_tokens);
    let judged = if counted { coverage.tokens / (fixed + scalable_raw) } else { ratio };
    let own: Vec<usize> = (0..drafts.len()).filter(|&i| covered(&drafts[i])).collect();
    // The reading is the request's size whatever its parts are taken to weigh: far above it they are its shares, and no
    // count among them can be right.
    if coverage.measured && judged < CALIBRATION_MIN {
        let shares = context_shares(&own.iter().map(|&i| drafts[i].tokens).collect::<Vec<_>>(), round(coverage.tokens));
        for (&i, share) in own.iter().zip(shares) {
            drafts[i].tokens = share;
            drafts[i].source = Source::Estimate;
        }
        return json!({
            "source": "provider",
            "measuredTokens": num(round(coverage.tokens)),
            "ratio": num(round(coverage.tokens / (fixed + scalable_raw) * 1000.0) / 1000.0),
            "coveredMessages": count,
            "estimatedTokens": num(raw_total),
        });
    }
    if !(CALIBRATION_MIN..=CALIBRATION_MAX).contains(&judged) {
        return json!({ "source": "estimate", "estimatedTokens": num(raw_total), "rejectedRatio": num(round(judged * 1000.0) / 1000.0) });
    }
    if fixed + scalable_raw > round(coverage.tokens) {
        take_excess(drafts, &own, round(coverage.tokens));
    } else {
        let weights: Vec<f64> = scalable.iter().map(|&i| drafts[i].tokens).collect();
        let shares = context_shares(&weights, round(coverage.tokens) - fixed);
        for (at, &i) in scalable.iter().enumerate() {
            drafts[i].tokens = shares[at];
        }
    }
    for draft in drafts.iter_mut() {
        if draft.message_index.is_some_and(|i| i >= count) && !fixed_draft(draft) {
            draft.tokens = round(draft.tokens * judged);
        }
    }
    json!({
        "source": if coverage.measured { "provider" } else { "estimate" },
        "measuredTokens": num(round(coverage.tokens)),
        "ratio": num(round(judged * 1000.0) / 1000.0),
        "coveredMessages": count,
        "estimatedTokens": num(raw_total),
    })
}

/// One built reading: its drafts (with their previews) and the listing.
struct Reading {
    revision: String,
    coverage_key: String,
    /// No text of it is still to be counted with the model's vocabulary: it stands while its transcript does.
    complete: bool,
    drafts: Vec<Draft>,
    result: Value,
}

/// What one reading is built from besides the transcript and tools it lists.
struct BuildFacts<'a> {
    /// The status the gauge returned (its request overhead is read from it).
    status: &'a Value,
    /// The annotations of a defined tool, by name (its catalog bucket).
    annotations_of: &'a dyn Fn(&str) -> ToolAnnotations,
    /// The counter of the session's model, when its vocabulary is published.
    counter: Option<&'a TextCounter<'a>>,
    /// The request's fixed parts, those the provider counted among them.
    fixed: &'a [FixedPart],
}

fn deferred_catalog_names(session: &Header) -> Vec<String> {
    ["deferredToolCatalog", "deferredLateToolCatalog"]
        .into_iter()
        .flat_map(|key| session.get(key).and_then(Value::as_array).cloned().unwrap_or_default())
        .map(|tool| mixdog_js::js_trim(&tool.get("name").filter(|n| truthy(Some(n))).map(mixdog_js::value_to_string).unwrap_or_default()).to_owned())
        .filter(|name| !name.is_empty())
        .collect()
}

fn build(
    input: &StatusInput<'_>,
    facts: &BuildFacts<'_>,
    messages: &[AgentMessage],
    tools: &RequestTools<'_>,
    revision: String,
    coverage: Option<&Coverage>,
    coverage_key: String,
) -> Reading {
    let complete = std::sync::atomic::AtomicBool::new(true);
    let noted = facts.counter.map(|counter| {
        let complete = &complete;
        move |text: &str| {
            let tokens = (counter.count)(text);
            if tokens.is_none() {
                complete.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            tokens
        }
    });
    let counter = noted.as_ref().map(|count| TextCounter { count });
    let mut drafts = message_drafts(messages, input, counter.as_ref());
    let deferred_catalog = deferred_catalog_names(input.session);
    let (tool_drafts, schema_tokens, shared) = tool_drafts(tools, &deferred_catalog, facts.annotations_of);
    drafts.extend(tool_drafts);
    take_provider_counts(&mut drafts, facts.fixed);
    let overhead = mixdog_js::to_number_of(facts.status.pointer("/request/requestOverheadTokens"));
    // A count is of the text alone: what frames each counted message in the request is priced here, for the messages the
    // provider's reading covers (it is what that reading is compared with).
    let covered = coverage.map_or(usize::MAX, |coverage| coverage.count);
    let counted: std::collections::HashSet<usize> = drafts
        .iter()
        .filter(|d| !matches!(d.source, Source::Estimate | Source::Measured | Source::Reported | Source::Sealed))
        .filter_map(|d| d.message_index)
        .filter(|index| *index < covered)
        .collect();
    let unframed = counted.len() as f64 * PER_MESSAGE_TOKENS as f64;
    let framing = if overhead.is_nan() { 0.0 } else { overhead } + schema_tokens - shared + unframed;
    if framing > 0.0 {
        drafts.push(Draft::new(
            vec![
                ("id", json!("request:framing")),
                ("category", json!("tools")),
                ("group", json!("overhead")),
                ("label", json!("Request framing")),
                ("kind", json!("overhead")),
                ("tokens", Value::Null),
            ],
            framing,
            None,
            Preview::Text("Estimated request framing outside message content and individual tool definitions.".into()),
        ));
    }
    let calibration = calibrate(&mut drafts, coverage);
    // What joined the conversation after the provider's reading is no part of it: the categories sum to the reading.
    let measured_to = calibration.get("coveredMessages").and_then(Value::as_u64);
    let pending = |draft: &Draft| measured_to.is_some_and(|count| draft.message_index.is_some_and(|index| index as u64 >= count));
    let entries: Vec<Value> = drafts
        .iter()
        .map(|draft| {
            let mut entry = draft.entry();
            if pending(draft) {
                entry["pending"] = json!(true);
            }
            entry
        })
        .collect();
    let categories: Vec<Value> = CATEGORIES
        .iter()
        .map(|(key, name)| {
            let children: Vec<&Draft> = drafts.iter().filter(|d| d.category() == *key).collect();
            let measured: Vec<&Draft> = children.iter().copied().filter(|d| !pending(d)).collect();
            let mut category = json!({
                "key": key,
                "label": name,
                "tokens": num(measured.iter().map(|d| d.tokens).sum()),
                "estimatedTokens": num(children.iter().map(|d| d.estimated).sum()),
                "count": children.len(),
            });
            // A category is as good as its weakest entry: one estimate among counts makes it a mix.
            let priced: Vec<Source> = measured.iter().filter(|d| d.tokens > 0.0).map(|d| d.source).collect();
            let source = match priced.first() {
                Some(first) if priced.iter().all(|s| s == first) => first.category_name(),
                Some(_) if priced.iter().any(|s| s.category_name().is_some()) => Some("mixed"),
                _ => None,
            };
            if let Some(source) = source {
                category["tokenSource"] = json!(source);
            }
            category
        })
        .collect();
    let estimated: f64 = categories.iter().map(|c| c["tokens"].as_f64().unwrap_or(0.0)).sum();
    let result = json!({ "revision": revision, "categories": categories, "entries": entries, "calibration": calibration, "estimatedTokens": num(estimated) });
    Reading { revision, coverage_key, complete: complete.into_inner(), drafts, result }
}

/// `readContextInspection(built, options)`.
fn read(reading: &Reading, options: &Value) -> Value {
    let Some(entry_id) = options.get("entryId") else { return reading.result.clone() };
    let entry = reading.drafts.iter().find(|d| Some(d.id()) == entry_id.as_str());
    let preview = match entry {
        Some(entry) if options.get("revision").and_then(Value::as_str) == Some(reading.revision.as_str()) => {
            let text = terminal_text(&entry.preview.text());
            json!({ "id": entry.id(), "text": mixdog_js::slice_utf16(&text, PREVIEW_LIMIT), "truncated": mixdog_js::utf16_len(&text) > PREVIEW_LIMIT, "stale": false })
        }
        _ => json!({ "id": entry_id, "stale": true, "text": "", "truncated": false }),
    };
    let mut out = reading.result.clone();
    out["preview"] = preview;
    out
}

/// The last readings the inspector listed (`createInspectionSnapshots`): a preview is answered from the exact reading
/// its entry ids came from, and an unchanged transcript reuses the reading already built for it.
#[derive(Default)]
pub struct Inspections {
    /// Oldest first.
    readings: Mutex<Vec<Arc<Reading>>>,
}

impl Inspections {
    pub fn new() -> Self {
        Self::default()
    }

    /// `withInspection(status, messages, tools, options, session)`: `status` with its `inspection` when `options` asks
    /// for one. `annotations_of` names the annotations of a defined tool (its catalog bucket); `counter` counts the text
    /// of a model whose vocabulary is published, and `fixed` are the request's fixed parts ([`super::fixed_parts`]).
    pub fn attach(
        &self,
        mut status: Value,
        input: &StatusInput<'_>,
        annotations_of: &dyn Fn(&str) -> ToolAnnotations,
        options: Option<&Value>,
        counter: Option<&TextCounter<'_>>,
        fixed: &[FixedPart],
    ) -> Value {
        let Some(options) = options.filter(|o| o.get("inspect") == Some(&Value::Bool(true))) else { return status };
        let requested = if options.get("entryId").is_some() {
            options.get("revision").filter(|r| truthy(Some(r))).map(mixdog_js::value_to_string).unwrap_or_default()
        } else {
            String::new()
        };
        // A reading is built outside the lock: a preview of another reading does not wait for a transcript to be counted.
        let held = |find: &dyn Fn(&Reading) -> bool| self.readings.lock().unwrap_or_else(PoisonError::into_inner).iter().find(|r| find(r)).cloned();
        let reading = (!requested.is_empty()).then(|| held(&|r| r.revision == requested)).flatten().unwrap_or_else(|| {
            // A status of no conversation lists no messages and no tools.
            let live = truthy(input.session.get("id")) && input.active;
            let messages: &[AgentMessage] = if live { input.messages } else { &[] };
            let tools = if live { input.request_tools } else { RequestTools::default() };
            let defined = with_loaded(input);
            let listed = if live { RequestTools { native: tools.native, defined: &defined } } else { RequestTools::default() };
            let identity =
                json!([status.get("sessionId"), status.get("provider"), status.get("model"), input.signer.exact(messages), tool_schema_signature(&tools)]);
            let revision = sha256_hex(mixdog_js::json_stringify(&identity).as_bytes());
            let coverage = provider_coverage(input.session, messages, input.signer).or_else(|| Coverage::post_compact(input.session, &status, messages.len()));
            let mut key = coverage.as_ref().map_or_else(|| "none".to_owned(), |c| format!("{}:{}", c.count, mixdog_js::number_to_string(c.tokens)));
            for part in fixed {
                if let Some((tokens, CountSource::Provider)) = part.counted {
                    key.push_str(&format!(":{}={}", part.category, mixdog_js::number_to_string(tokens)));
                }
            }
            held(&|r| r.complete && r.revision == revision && r.coverage_key == key).unwrap_or_else(|| {
                let facts = BuildFacts { status: &status, annotations_of, counter, fixed };
                Arc::new(build(input, &facts, messages, &listed, revision, coverage.as_ref(), key))
            })
        });
        let mut readings = self.readings.lock().unwrap_or_else(PoisonError::into_inner);
        readings.retain(|r| r.revision != reading.revision);
        readings.push(reading.clone());
        while readings.len() > SNAPSHOT_LIMIT {
            readings.remove(0);
        }
        drop(readings);
        let inspection = read(&reading, options);
        if let Some(map) = status.as_object_mut() {
            map.insert("inspection".into(), inspection);
        }
        status
    }
}
