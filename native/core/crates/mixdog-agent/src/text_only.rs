//! Requests for a model that takes no media input.
//!
//! The managed local model is text-only: every media part anywhere in the
//! request becomes fixed text (images to a placeholder, a file or document to
//! its text form), the stored transcript is never touched, and only a current
//! user turn left with nothing but omitted placeholders is an error. The text
//! form of a file (decoded text, extracted Office text, the "not sent inline"
//! description, the unavailable-attachment placeholder) is the media layer's:
//! the seam [`MediaText`].

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::Role;

/// An attached document whose content the model does not get, because it could not be read.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct UnreadFile {
    pub name: String,
    /// One of the reasons below, as a client reads it.
    pub reason: &'static str,
    /// The converter's own words, or empty.
    pub detail: String,
}

impl UnreadFile {
    pub const MISSING: &'static str = "missing";
    pub const UNREADABLE: &'static str = "unreadable";
    pub const TIMEOUT: &'static str = "timeout";
    pub const CONVERSION: &'static str = "conversion";

    pub fn new(name: Option<&str>, mime: &str, reason: &'static str, detail: &str) -> Self {
        let name = name.and_then(|name| name.rsplit(['/', '\\']).next()).unwrap_or("");
        let name = [name, mime, "a file"].into_iter().find(|name| !name.is_empty()).unwrap_or_default();
        Self { name: name.to_owned(), reason, detail: detail.to_owned() }
    }
}

/// The media layer behind the text-only check.
#[async_trait]
pub trait MediaText: Send + Sync {
    /// `preparePdfTextForProvider`: the messages with every PDF part replaced
    /// by its `--- label ---\n<text>` text part. Awaited on every attempt
    /// before the request is checked; the same messages when there is nothing
    /// to convert. Cancel-safe.
    async fn prepare_pdf_text(&self, messages: Vec<Message>) -> Result<Vec<Message>, Box<ProviderError>>;

    /// The same step for a route that takes media (`preparePdfTextForProvider(messages, provider)` of every
    /// provider that sends a PDF as text, and the Office text its lowering extracts on any route): a PDF becomes
    /// its text when `support` says the route takes no native PDF (or no document of any kind), an Office file its
    /// extracted text, a stored file whose blob is gone its stand-in. The same messages when there is nothing to
    /// convert. Cancel-safe.
    async fn prepare_for_route(&self, messages: Vec<Message>, support: MediaSupport) -> Result<Vec<Message>, Box<ProviderError>>;

    /// `textFormOfFilePart` for a `File` or `Document` part: the text every
    /// provider's lowering produces for it, the unavailable-attachment
    /// placeholder for a reference that is permanently gone, `None` when the
    /// part has no readable bytes (a document with a text or content source).
    /// A PDF reaching this unprepared, or a transient read error, is an error.
    fn text_form(&self, part: &ContentPart) -> Result<Option<String>, Box<ProviderError>>;

    /// The documents the last preparation could not read, handed over once.
    fn take_unread(&self) -> Vec<UnreadFile> {
        Vec::new()
    }
}

/// The model facts the check reads.
#[derive(Clone, Debug)]
pub struct TextOnlyModel {
    /// The catalog entry's name.
    pub name: String,
    /// `runtimeCapabilities.tools ?? model.supportsFunctionCalling`: the
    /// host resolves it once the model server's capabilities are known.
    pub supports_tools: Option<bool>,
}

/// A route whose model takes no media input.
#[derive(Clone)]
pub struct TextOnlyInput {
    pub model: TextOnlyModel,
    pub media: Arc<dyn MediaText>,
}

fn rejected(message: String) -> Box<ProviderError> {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    error.message = message;
    Box::new(error)
}

/// JavaScript's `String.prototype.trim`: Rust additionally trims U+0085 and
/// not U+FEFF.
pub(crate) fn js_trim(text: &str) -> &str {
    mixdog_js::js_trim(text)
}

/// The fixed text that stands for a media part the model cannot take.
pub fn omitted_media_text(label: &str) -> String {
    format!("[{label} omitted: local model is text-only]")
}

/// Whether a lowered text only says that media was left out
/// (`isUnsentMediaText`): the omitted placeholder, or a file's "not sent
/// inline" description.
pub fn is_unsent_media_text(text: &str) -> bool {
    let omitted = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(" omitted: local model is text-only]"))
        .is_some_and(|label| !label.is_empty() && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    omitted || text.starts_with("[file not sent inline:")
}

/// `degradeMediaParts`: the parts with every media part replaced by its text,
/// `None` when nothing changed. (The Rust content model has no nested content.)
pub fn degrade_media_parts(parts: &[ContentPart], media: &dyn MediaText) -> Result<Option<Vec<ContentPart>>, Box<ProviderError>> {
    let mut changed = false;
    let mut next = Vec::with_capacity(parts.len());
    for part in parts {
        let text = match part {
            ContentPart::Text(_, _) => None,
            // An image is never turned into text here: it stays in the request, and the route it takes sends a model that
            // reads no image the omission text in its place.
            ContentPart::Image(_) => None,
            ContentPart::File { source: BinarySource::AttachmentRef(_), mime_type, text: None, .. }
                if js_trim(mime_type).to_lowercase().starts_with("image/") =>
            {
                None
            }
            // Nor is an audio or video file (its text form only says it was not sent): the provider boundary refuses one of the new
            // message and leaves out an earlier one. A file whose blob is gone still reads as unavailable.
            ContentPart::File { .. } if mixdog_ai::media_facts::MediaPart::of(part).is_some() => {
                media.text_form(part)?.filter(|text| !is_unsent_media_text(text))
            }
            ContentPart::File { .. } => Some(media.text_form(part)?.unwrap_or_else(|| omitted_media_text("file"))),
            ContentPart::Document { .. } => Some(media.text_form(part)?.unwrap_or_else(|| omitted_media_text("document"))),
        };
        match text {
            Some(text) => {
                changed = true;
                next.push(ContentPart::Text(text, None));
            }
            None => next.push(part.clone()),
        }
    }
    Ok(changed.then_some(next))
}

fn has_text(parts: &[ContentPart]) -> bool {
    parts.iter().any(|p| matches!(p, ContentPart::Text(t, _) if !js_trim(t).is_empty()))
}

fn has_usable_text(part: &ContentPart) -> bool {
    matches!(part, ContentPart::Text(t, _) if !js_trim(t).is_empty() && !is_unsent_media_text(t))
}

/// `assertLocalModelInput`: validates the request for a text-only model and
/// returns the messages to send. `tools` is whether the request offers any
/// tool; `effort` whether it carries a reasoning-level setting.
pub fn assert_text_only_input(
    model: &TextOnlyModel,
    media: &dyn MediaText,
    messages: Vec<Message>,
    tools: bool,
    effort: bool,
) -> Result<Vec<Message>, Box<ProviderError>> {
    if let Some(current) = messages.iter().rev().find(|m| m.role == Role::User)
        && let Content::Parts(parts) = &current.content
        && !has_text(parts)
    {
        // Media with a text form (a PDF, an Office file) is usable input; only
        // a turn left with nothing but omitted placeholders is an error.
        if let Some(converted) = degrade_media_parts(parts, media)?
            && !converted.iter().any(has_usable_text)
        {
            return Err(rejected(format!(
                "[local-provider] {} is text-only in this managed runtime. Use a compatible multimodal provider for image, audio, video or document input.",
                model.name
            )));
        }
    }
    let mut degraded = Vec::with_capacity(messages.len());
    for mut message in messages {
        if let Content::Parts(parts) = &message.content
            && let Some(content) = degrade_media_parts(parts, media)?
        {
            message.content = Content::Parts(content);
        }
        degraded.push(message);
    }
    if tools && model.supports_tools == Some(false) {
        return Err(rejected(format!("[local-provider] {} does not support the requested tool interface. Choose a tool-capable model.", model.name)));
    }
    if effort {
        return Err(rejected(
            "[local-provider] reasoning-level controls are not configured for this model; remove the setting or choose another provider.".to_owned(),
        ));
    }
    Ok(degraded)
}

/// The request as a text-only model receives it: PDFs prepared, media
/// degraded. A rejected request is a deterministic, unsent failure.
pub async fn prepare_text_only_request(text_only: &TextOnlyInput, mut request: ModelRequest) -> Result<ModelRequest, Box<ProviderError>> {
    let prepared = text_only.media.prepare_pdf_text(std::mem::take(&mut request.messages)).await?;
    let effort = request.options.effort.as_deref().is_some_and(|e| !e.is_empty());
    request.messages = assert_text_only_input(&text_only.model, text_only.media.as_ref(), prepared, !request.tools.is_empty(), effort)?;
    Ok(request)
}
