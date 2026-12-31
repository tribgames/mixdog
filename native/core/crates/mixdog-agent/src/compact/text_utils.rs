//! Text helpers a compaction reads the conversation through: message text with a marker per media part, and the text of a
//! stored attachment.

use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_js::js_trim;

use crate::message::AgentMessage;

/// `inlineFileKind(...) === 'pdf'`: the label says so, or the bytes start with `%PDF-`.
fn is_pdf(mime: &str, base64_data: &str) -> bool {
    use base64::Engine;
    use base64::engine::general_purpose::STANDARD;
    if js_trim(mime.split(';').next().unwrap_or("")) == "application/pdf" {
        return true;
    }
    let head: String = base64_data.chars().take(8).collect();
    head.chars().count() == 8 && STANDARD.decode(head.trim_end_matches('=')).or_else(|_| STANDARD.decode(&head)).is_ok_and(|b| b.starts_with(b"%PDF-"))
        || base64_data.starts_with("JVBERi0")
}

fn media_marker(part: &ContentPart) -> String {
    if let Some(media) = mixdog_ai::media_facts::MediaPart::of(part) {
        let name = js_trim(media.name);
        return format!("[{}: {}]", media.kind.name(), if name.is_empty() { media.mime } else { name });
    }
    // A part without a type label defaults to a PDF, as lowering does.
    let marker = |name: &str, mime: &str, data: &str| {
        let mime = if mime.is_empty() { "application/pdf".to_owned() } else { mime.to_lowercase() };
        if is_pdf(&mime, data) {
            format!("[PDF: {}]", if name.is_empty() { "document.pdf" } else { name })
        } else {
            format!("[file: {}]", if !name.is_empty() { name } else { &mime })
        }
    };
    match part {
        ContentPart::Text(_, _) => String::new(),
        ContentPart::Image(_) => "[image]".to_owned(),
        ContentPart::File { mime_type, filename, source, .. } => {
            let data = match source {
                BinarySource::Base64(data) => data.as_str(),
                _ => "",
            };
            marker(js_trim(filename.as_deref().unwrap_or("")), mime_type, data)
        }
        ContentPart::Document { source, title } => {
            let (mime, data) = match source {
                DocumentSource::Base64 { media_type, data } => (media_type.as_str(), data.as_str()),
                _ => ("application/pdf", ""),
            };
            marker(js_trim(title.as_deref().unwrap_or("")), mime, data)
        }
    }
}

/// `ATTACHMENT_TEXT_MAX_CHARS`: what the summarizer reads of one stored text attachment, its start and end.
const ATTACHMENT_TEXT_MAX_CHARS: usize = 24_000;

/// A stored text attachment as the attachment store reads it for the summarizer.
pub enum StoredText {
    Text(String),
    /// The blob is permanently gone or corrupt.
    Gone,
}

fn is_text_reference(part: &ContentPart) -> bool {
    matches!(part, ContentPart::File { source: BinarySource::AttachmentRef(_), text: Some(_), .. })
}

/// A content as the summarizer reads it: text parts and a fixed marker per
/// media part, joined by newlines.
pub fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text(text, _) => text.clone(),
                other => media_marker(other),
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

/// `referencedText` over the summarizer's input: each stored text attachment becomes its text, a long one cut with word of it and
/// of where the whole is, and a gone blob `[attachment unavailable]`. A transient read error fails the compaction instead of
/// shrinking it.
pub async fn with_referenced_text(
    seam: &dyn super::fresh::AttachmentSeam,
    mut messages: Vec<AgentMessage>,
) -> Result<Vec<AgentMessage>, crate::env::CompactError> {
    for message in &mut messages {
        let Content::Parts(parts) = &mut message.message.content else { continue };
        for part in parts.iter_mut().filter(|p| is_text_reference(p)) {
            let text = match seam.stored_text(part).await.map_err(crate::env::CompactError::Failed)? {
                Some(StoredText::Text(text)) if text.encode_utf16().count() <= ATTACHMENT_TEXT_MAX_CHARS => text,
                Some(StoredText::Text(text)) => {
                    let half = ATTACHMENT_TEXT_MAX_CHARS / 2;
                    let cut = super::conversation::head_tail_bounded(&text, ATTACHMENT_TEXT_MAX_CHARS, half, half);
                    match seam.stored_path(part).await {
                        Some(path) => format!("{cut}\n[The attachment is cut here; whole: {path}]"),
                        None => cut,
                    }
                }
                Some(StoredText::Gone) => "[attachment unavailable]".to_owned(),
                None => continue,
            };
            *part = ContentPart::Text(text, None);
        }
    }
    Ok(messages)
}
