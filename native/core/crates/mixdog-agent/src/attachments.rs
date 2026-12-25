//! Stored text attachments in a request. A saved message holds a text attachment as a
//! reference (`{type:'text', attachmentRef, …}`, a `File` part with an `AttachmentRef` source
//! here); the bytes live in the blob store. The reference is lowered to its text on every
//! request, before the provider sees it, without rewriting the saved message.
//!
//! The text itself (`<file name="…">…</file>` for a file, the paste as written, the
//! `[attachment unavailable: …]` stand-in for a blob that is gone) is the attachment layer's;
//! the host reads the bytes through the core's lane and answers through [`AttachmentText`].

use async_trait::async_trait;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ProviderError;

use crate::text_only::UnreadFile;

#[async_trait]
pub trait AttachmentText: Send + Sync {
    /// The text a stored text-attachment reference stands for in a request, or `None` when
    /// the part is not a text reference (an image or document reference stays as it is). A
    /// transient read failure is an error; a blob that is permanently gone reads as its
    /// unavailable text. Cancel-safe.
    async fn text_of(&self, part: &ContentPart) -> Result<Option<String>, Box<ProviderError>>;

    /// The part a stored document or other file reference stands for in a request: the bytes it names
    /// (what every provider's media normalization sends), or the
    /// unavailable-attachment text for a blob that is permanently gone. `None` leaves the part as
    /// it is (not a media reference, a PDF for a provider that takes PDFs as text, or a host
    /// that cannot read the store). A transient read failure is an error. Cancel-safe.
    async fn media_of(&self, part: &ContentPart, native_pdf: bool) -> Result<Option<ContentPart>, Box<ProviderError>> {
        let _ = (part, native_pdf);
        Ok(None)
    }

    /// `path` as this request can name it, when it is the store's own copy of an attachment: made again where it is gone,
    /// `None` when it can never be read again. Any other path is answered as it is. Cancel-safe.
    async fn kept_path(&self, path: &str) -> Option<String> {
        Some(path.to_owned())
    }
}

/// The text that stands for attached files, with every path in it one the model can read now. The paths of a files note are
/// in its object; a single file's is the line that begins with `Path: `.
async fn with_kept_paths(text: &str, meta: &serde_json::Map<String, serde_json::Value>, resolver: &dyn AttachmentText) -> Option<String> {
    let field = |value: &serde_json::Value, key: &str| value.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
    let named: Vec<(String, String)> = match meta.get("files").and_then(serde_json::Value::as_array) {
        Some(files) => files.iter().map(|file| (field(file, "path"), field(file, "name"))).collect(),
        None => {
            let path = text.lines().find_map(|line| line.strip_prefix("Path: "))?;
            vec![(path.to_owned(), meta.get("filename").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned())]
        }
    };
    let mut out = text.to_owned();
    for (path, name) in named.into_iter().filter(|(path, _)| !path.is_empty()) {
        match resolver.kept_path(&path).await {
            Some(kept) if kept == path => {}
            Some(kept) => out = out.replace(&path, &kept),
            None => {
                let gone = format!("[attachment unavailable: {}]", if name.is_empty() { "file" } else { &name });
                if !meta.contains_key("files") {
                    return Some(gone);
                }
                out = out.replace(&path, &gone);
            }
        }
    }
    (out != text).then_some(out)
}

fn is_reference(part: &ContentPart) -> bool {
    matches!(part, ContentPart::File { source: BinarySource::AttachmentRef(_), text: Some(_), .. })
}

/// The messages with every stored file reference replaced, in place, by what [`AttachmentText::media_of`] answers for it. A stored
/// image is not resolved here and never replaced by text: it reaches the provider boundary as the reference it is, where the
/// route it actually takes decides, from the store's recorded verdict, what bytes (if any) it can carry. So does an audio or video
/// file, whose bytes are read only where it is sent. A file whose stored copy is gone is added to `unread`.
pub async fn resolve_media_attachments(
    mut messages: Vec<Message>,
    resolver: &dyn AttachmentText,
    native_pdf: bool,
    unread: &mut Vec<UnreadFile>,
) -> Result<Vec<Message>, Box<ProviderError>> {
    for message in &mut messages {
        let Content::Parts(parts) = &mut message.content else { continue };
        for part in parts.iter_mut() {
            if matches!(part, ContentPart::File { mime_type, .. } if mime_type.trim().to_lowercase().starts_with("image/"))
                || mixdog_ai::media_facts::MediaPart::of(part).is_some()
            {
                continue;
            }
            if matches!(part, ContentPart::File { source: BinarySource::AttachmentRef(_), text: None, .. })
                && let Some(resolved) = resolver.media_of(part, native_pdf).await?
            {
                if let (ContentPart::File { filename, mime_type, .. }, ContentPart::Text(..)) = (&*part, &resolved) {
                    unread.push(UnreadFile::new(filename.as_deref(), mime_type, UnreadFile::MISSING, ""));
                }
                *part = resolved;
            }
        }
    }
    Ok(messages)
}

/// The messages with every text-attachment reference replaced, in place, by its text part, and every text that names a file
/// the store keeps naming one that is there ([`AttachmentText::kept_path`]).
pub async fn resolve_text_attachments(mut messages: Vec<Message>, resolver: &dyn AttachmentText) -> Result<Vec<Message>, Box<ProviderError>> {
    for message in &mut messages {
        let Content::Parts(parts) = &mut message.content else { continue };
        for part in parts.iter_mut() {
            if let ContentPart::Text(text, Some(meta)) = part {
                if let Some(kept) = with_kept_paths(text, meta, resolver).await {
                    *text = kept;
                }
            } else if is_reference(part)
                && let Some(text) = resolver.text_of(part).await?
            {
                *part = ContentPart::Text(text, None);
            }
        }
    }
    Ok(messages)
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::provider::Role;

    use super::*;

    struct Store;
    #[async_trait]
    impl AttachmentText for Store {
        async fn text_of(&self, _: &ContentPart) -> Result<Option<String>, Box<ProviderError>> {
            Ok(None)
        }
        async fn media_of(&self, _: &ContentPart, _: bool) -> Result<Option<ContentPart>, Box<ProviderError>> {
            Ok(Some(ContentPart::Text("read".into(), None)))
        }
    }

    #[tokio::test]
    async fn a_stored_clip_reaches_the_provider_boundary_unread() {
        let file = |mime: &str| ContentPart::File { source: BinarySource::AttachmentRef("a".repeat(64)), mime_type: mime.into(), filename: None, text: None };
        let parts = vec![file("audio/mpeg"), file("video/mp4"), file("application/pdf")];
        let sent = resolve_media_attachments(vec![Message::new(Role::User, Content::Parts(parts))], &Store, true, &mut Vec::new()).await.unwrap();
        assert_eq!(sent[0].content, Content::Parts(vec![file("audio/mpeg"), file("video/mp4"), ContentPart::Text("read".into(), None)]));
    }
}
