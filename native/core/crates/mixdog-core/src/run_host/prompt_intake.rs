//! A turn submission's file intake (`session-turns.mjs:112` `submitAdmitted` ->
//! `preparePromptSubmissionForProvider`, `attachments/store.mjs:784`): every PDF file part of the prompt, inline or
//! stored, is measured before the message is accepted. One over 20 MiB (`store.mjs:801`), one the parser rejects, and,
//! for a route that sends PDFs natively, one over 100 pages (`store.mjs:810`) refuse the submit with Node's text.
//!
//! The prompt's audio and video files are checked against what the route's model takes, so that a message with one it does not
//! take is refused while the client still holds the draft. The provider boundary checks them again for the route the request
//! really takes.

use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_ai::media_facts::{MediaBytes, MediaPart, learn_stored, seconds_of};
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::domain::ext::DocumentText;
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::provider::{BinarySource, ContentPart, MediaSupport};
use mixdog_core_session::session::composer_image::node_base64_decode;
use mixdog_core_session::session::prompt_submission::{mime_of_bytes, reference_of};
use mixdog_core_session::session::{IntakeRefusal, PromptIntake};
use mixdog_protocol::ThreadId;
use serde_json::Value;

use super::media::pdf_intake_facts;

/// What a route takes of audio and video by provider and model; `None` when no registered provider serves it.
pub type RouteMedia = dyn Fn(&str, &str) -> futures::future::BoxFuture<'static, Option<MediaSupport>> + Send + Sync;

/// The intake over the attachment store, the document inspector and what the routes take.
pub struct PdfPromptIntake {
    pub reader: Arc<dyn AttachmentReader>,
    pub docs: Arc<dyn DocumentText>,
    /// `providerNativePdf(provider)`.
    pub native_pdf: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub media_support: Arc<RouteMedia>,
}

/// A prompt part that is a file, as the store takes it in: the attachment it names, else its inline bytes under what they are.
fn file_part(part: &Value) -> Option<ContentPart> {
    let text = |keys: &[&str]| keys.iter().find_map(|key| part.get(*key)).and_then(Value::as_str);
    if text(&["type"]) != Some("file") {
        return None;
    }
    let filename = text(&["filename"]);
    let mut mime_type = text(&["mimeType", "mediaType"]).unwrap_or_default();
    let source = match reference_of(part) {
        Some(reference) => BinarySource::AttachmentRef(reference.to_owned()),
        None => {
            let bytes = node_base64_decode(text(&["data"]).filter(|data| !data.is_empty())?);
            mime_type = mime_of_bytes(mime_type, filename.unwrap_or_default(), &bytes).unwrap_or(mime_type);
            BinarySource::Base64(STANDARD.encode(bytes))
        }
    };
    Some(ContentPart::File { source, mime_type: mime_type.to_owned(), filename: filename.map(str::to_owned), text: None })
}

impl PdfPromptIntake {
    async fn admit_pdf(&self, thread: &ThreadId, source: &BinarySource, native: bool) -> Result<(), String> {
        let bytes = match source {
            BinarySource::Base64(data) => STANDARD.decode(data).map_err(|error| error.to_string())?,
            BinarySource::AttachmentRef(reference) => match self.reader.read(reference).await {
                Ok(bytes) => bytes,
                Err(ReadError::Permanent) => return Err(format!("attachment {reference} is missing")),
                Err(ReadError::Other(message)) => return Err(message),
            },
        };
        pdf_intake_facts(&*self.docs, thread, &STANDARD.encode(&bytes), bytes.len() as u64, native).await?;
        Ok(())
    }

    /// Every audio and video file of the message against the route: each refused one is named.
    async fn admit_media(&self, files: &[ContentPart], provider: &str, model: &str) -> Result<(), IntakeRefusal> {
        let media: Vec<MediaPart<'_>> = files.iter().filter_map(MediaPart::of).collect();
        if media.is_empty() {
            return Ok(());
        }
        let Some(support) = (self.media_support)(provider, model).await else { return Ok(()) };
        let mut refused: Vec<(&'static str, String)> = Vec::new();
        let mut items: Vec<MediaItem> = Vec::new();
        for part in &media {
            let name = if part.name.is_empty() { format!("The {} file", part.kind.name()) } else { part.name.to_owned() };
            if let MediaBytes::Stored(reference) = part.bytes
                && !learn_stored(self.reader.as_ref(), reference, part.mime, part.name).await?
            {
                return Err(format!("attachment {reference} is missing").into());
            }
            let Some(item) = part.item() else {
                refused.push(("media-format", format!("{name} was not sent to {model}: its data is not readable {}.", part.kind.name())));
                continue;
            };
            refused.extend(support.check_media(&item).err().map(|refusal| (refusal.code(), refusal.text(&name, model))));
            items.push(MediaItem { seconds: Some(seconds_of(&item)), ..item });
        }
        if refused.is_empty()
            && let Err(refusal) = support.check_media_request(&items, 0)
        {
            let last = media.iter().rev().find(|part| part.kind == refusal.kind).map_or("", |part| part.name);
            refused.push((refusal.code(), refusal.text(if last.is_empty() { "The file" } else { last }, model)));
        }
        let Some((code, _)) = refused.first() else { return Ok(()) };
        let code = Some(*code);
        Err(IntakeRefusal { code, message: refused.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join(" ") })
    }
}

#[async_trait]
impl PromptIntake for PdfPromptIntake {
    async fn admit(&self, thread: &ThreadId, provider: &str, model: &str, params: &Value) -> Result<(), IntakeRefusal> {
        let Some(parts) = params.pointer("/input/prompt").and_then(Value::as_array) else { return Ok(()) };
        let files: Vec<ContentPart> = parts.iter().filter_map(file_part).collect();
        let native = (self.native_pdf)(provider);
        for file in &files {
            if let ContentPart::File { source, mime_type, .. } = file
                && mime_type.eq_ignore_ascii_case("application/pdf")
            {
                self.admit_pdf(thread, source, native).await?;
            }
        }
        self.admit_media(&files, provider, model).await
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::ext::{ExtError, PdfIntake};
    use mixdog_core_api::domain::media_input::{MediaInputs, MediaWire};
    use serde_json::json;

    use super::*;

    struct NoDocs;
    #[async_trait]
    impl DocumentText for NoDocs {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            unreachable!("no document is attached")
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            unreachable!("no document is attached")
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            unreachable!("no document is attached")
        }
    }

    const GONE: &str = "0000000000000000000000000000000000000000000000000000000000000000";
    const CLIP: &str = "1111111111111111111111111111111111111111111111111111111111111111";

    /// Every stored file is a FLAC stream that states no length.
    struct Clips;
    #[async_trait]
    impl AttachmentReader for Clips {
        async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
            if reference == GONE { Err(ReadError::Permanent) } else { Ok(b"fLaC\0\0\0\x22".to_vec()) }
        }
    }

    fn intake() -> PdfPromptIntake {
        PdfPromptIntake {
            reader: Arc::new(Clips),
            docs: Arc::new(NoDocs),
            native_pdf: Arc::new(|_| true),
            media_support: Arc::new(|provider: &str, model: &str| -> futures::future::BoxFuture<'static, Option<MediaSupport>> {
                let inputs = MediaInputs { audio: Some(model == "hears"), video: Some(false) };
                let support = (provider != "acp").then(|| MediaSupport::documents(true, None).with_media(inputs, MediaWire::Gemini));
                Box::pin(async move { support })
            }),
        }
    }

    fn sent(reference: &str) -> Value {
        json!({ "input": { "prompt": [
            { "type": "text", "text": "what is said here" },
            { "type": "file", "attachmentRef": reference, "mimeType": "audio/flac", "filename": "talk.flac" },
        ] } })
    }

    #[tokio::test]
    async fn a_message_with_audio_the_model_does_not_take_is_refused_naming_the_file_and_the_model() {
        let thread = ThreadId::from("t".to_owned());
        let admit = async |provider: &str, model: &str, reference: &str| intake().admit(&thread, provider, model, &sent(reference)).await;
        assert_eq!(
            admit("gemini", "deaf", CLIP).await,
            Err(IntakeRefusal { code: Some("media-model"), message: "talk.flac was not sent to deaf: deaf takes no audio.".into() })
        );
        assert_eq!(admit("gemini", "hears", CLIP).await, Ok(()));
        assert_eq!(admit("acp", "deaf", CLIP).await, Ok(()), "an agent decides for itself");
        assert_eq!(admit("gemini", "hears", GONE).await, Err(format!("attachment {GONE} is missing").into()));
        let words = json!({ "input": { "prompt": [{ "type": "text", "text": "hi" }] } });
        assert_eq!(intake().admit(&thread, "gemini", "deaf", &words).await, Ok(()));
    }

    /// The intake comes before the prompt is stored, so an inline file is judged as the store would take it in.
    #[test]
    fn an_inline_file_is_judged_by_what_its_bytes_are() {
        let part = |bytes: &[u8], mime: &str, name: &str| json!({ "type": "file", "data": STANDARD.encode(bytes), "mimeType": mime, "filename": name });
        let mime = |part: &Value| match file_part(part) {
            Some(ContentPart::File { mime_type, .. }) => mime_type,
            other => panic!("{other:?}"),
        };
        assert_eq!(mime(&part(b"%PDF-1.7 body", "application/octet-stream", "scan.bin")), "application/pdf");
        assert_eq!(mime(&part(b"fLaC\0\0\0\x22", "audio/wav", "a.wav")), "audio/flac");
        assert_eq!(mime(&part(b"plain", "text/plain", "a.txt")), "text/plain");
        let mut named = part(b"ignored", "audio/flac", "a.flac");
        named["attachmentRef"] = json!("a".repeat(64));
        assert!(matches!(file_part(&named), Some(ContentPart::File { source: BinarySource::AttachmentRef(_), .. })), "as the store takes it in");
    }
}
