//! A turn submission's file intake (`session-turns.mjs:112` `submitAdmitted` ->
//! `preparePromptSubmissionForProvider`, `attachments/store.mjs:784`): every PDF file part of the prompt, inline or
//! stored, is measured before the message is accepted. One over 20 MiB (`store.mjs:801`) and one the parser rejects refuse
//! the submit with Node's text; a long one goes by its path ([`AttachmentPlacement`]), and is refused as before where the
//! session may not read that path and the provider takes the PDF itself. A file that can only be read from disk is refused
//! where the session may not.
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

use super::attachment_placement::{AttachmentPlacement, no_inline_form};
use super::media::pdf_intake_facts;

/// What a route takes of audio and video by provider and model; `None` when no registered provider serves it.
pub type RouteMedia = dyn Fn(&str, &str) -> futures::future::BoxFuture<'static, Option<MediaSupport>> + Send + Sync;

/// The most pages of a PDF a provider takes (`MAX_PDF_PAGES`, attachments/limits.mjs).
const MAX_PDF_PAGES: u64 = 100;

/// The intake over the attachment store, the document inspector and what the routes take.
pub struct PdfPromptIntake {
    pub reader: Arc<dyn AttachmentReader>,
    pub docs: Arc<dyn DocumentText>,
    pub media_support: Arc<RouteMedia>,
    /// Whether a provider takes PDFs as they are.
    pub native_pdf: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub placement: AttachmentPlacement,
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

const FILE_GONE: &str = "media-file-missing";

fn refusal(code: &'static str, message: String) -> IntakeRefusal {
    IntakeRefusal { code: Some(code), message }
}

impl PdfPromptIntake {
    async fn bytes_of(&self, source: &BinarySource) -> Result<Vec<u8>, IntakeRefusal> {
        match source {
            BinarySource::Base64(data) => STANDARD.decode(data).map_err(|error| error.to_string().into()),
            BinarySource::AttachmentRef(reference) => self.reader.read(reference).await.map_err(|error| match error {
                ReadError::Permanent => refusal(FILE_GONE, format!("attachment {reference} is missing")),
                ReadError::Other(message) => message.into(),
            }),
        }
    }

    /// The files the model could only open with a `read` its session does not run: refused by name. An agent of its own
    /// (no route here) opens a file with its own tools.
    async fn admit_path_only(&self, thread: &ThreadId, files: &[ContentPart], provider: &str, model: &str) -> Result<(), IntakeRefusal> {
        let mut refused: Vec<&str> = Vec::new();
        for file in files {
            let ContentPart::File { source, mime_type, filename, .. } = file else { continue };
            let name = filename.as_deref().unwrap_or_default();
            if !no_inline_form(mime_type, name, "") {
                continue;
            }
            let bytes = self.bytes_of(source).await?;
            if no_inline_form(mime_type, name, &STANDARD.encode(&bytes)) && self.placement.refuses_stored(thread, &bytes).await {
                refused.push(if name.is_empty() { "The file" } else { name });
            }
        }
        if refused.is_empty() || (self.media_support)(provider, model).await.is_none() {
            return Ok(());
        }
        Err(refusal(
            "media-file-access",
            format!("{}: not sent. The model can open this type of file only with its read tool, which this session does not allow.", refused.join(", ")),
        ))
    }

    async fn admit_pdf(&self, thread: &ThreadId, provider: &str, source: &BinarySource) -> Result<(), IntakeRefusal> {
        let bytes = self.bytes_of(source).await?;
        let facts = pdf_intake_facts(&*self.docs, thread, &STANDARD.encode(&bytes), bytes.len() as u64)
            .await
            .map_err(|refused| IntakeRefusal { code: refused.code, message: refused.message })?;
        let pages = facts.page_count.unwrap_or(0);
        if pages > MAX_PDF_PAGES && (self.native_pdf)(provider) && self.placement.refuses_stored(thread, &bytes).await {
            return Err(refusal("media-pdf-pages", format!("PDF has {pages} pages; maximum supported attachment is {MAX_PDF_PAGES} pages")));
        }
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
                return Err(refusal(FILE_GONE, format!("attachment {reference} is missing")));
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
        for file in &files {
            if let ContentPart::File { source, mime_type, .. } = file
                && mime_type.eq_ignore_ascii_case("application/pdf")
            {
                self.admit_pdf(thread, provider, source).await?;
            }
        }
        self.admit_path_only(thread, &files, provider, model).await?;
        self.admit_media(&files, provider, model).await
    }

    async fn place(&self, thread: &ThreadId, prompt: Value) -> Value {
        self.placement.place(thread, prompt).await
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::ext::{ExtError, PdfCounts, PdfIntake};
    use mixdog_core_api::domain::media_input::{MediaInputs, MediaWire};
    use serde_json::json;

    use super::*;
    use crate::run_host::attachment_store::{StoreFacts, StoreFiles};
    use mixdog_store::blobs::BlobStore;
    use std::path::Path;

    use super::super::attachment_placement::ReadAccess;

    /// A session that may read every file, or none.
    struct Reads(bool);
    #[async_trait]
    impl ReadAccess for Reads {
        async fn may_read(&self, _: &ThreadId, _: &str) -> Option<bool> {
            Some(self.0)
        }
    }

    /// Every PDF has 101 pages.
    struct LongPdfs;
    #[async_trait]
    impl DocumentText for LongPdfs {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            unreachable!("no document is attached")
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            unreachable!("no document is attached")
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            Ok(PdfIntake::Counts(PdfCounts { page_count: 101, text_pages: 101, text_chars: 9 }))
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
        intake_in(Path::new("unused"), true)
    }

    fn intake_in(data: &Path, reads: bool) -> PdfPromptIntake {
        let (blobs, tokens) = (BlobStore::new(data), mixdog_rt::testing::tokens());
        PdfPromptIntake {
            reader: Arc::new(Clips),
            docs: Arc::new(LongPdfs),
            placement: AttachmentPlacement {
                files: Arc::new(StoreFiles::new(blobs.clone(), data, &tokens)),
                facts: Arc::new(StoreFacts::new(blobs, &tokens).with_documents(Arc::new(LongPdfs))),
                docs: Arc::new(LongPdfs),
                reader: Arc::new(Clips),
                access: Arc::new(Reads(reads)),
                interactive: tokens.interactive_io,
                data_dir: data.to_owned(),
            },
            native_pdf: Arc::new(|provider| provider == "anthropic"),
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
        assert_eq!(admit("gemini", "hears", GONE).await, Err(refusal("media-file-missing", format!("attachment {GONE} is missing"))));
        let words = json!({ "input": { "prompt": [{ "type": "text", "text": "hi" }] } });
        assert_eq!(intake().admit(&thread, "gemini", "deaf", &words).await, Ok(()));
    }

    /// A PDF over the 100 pages a provider takes is sent: the model reads the pages it needs from its path.
    #[tokio::test]
    async fn a_pdf_longer_than_a_provider_takes_is_sent_by_its_path() {
        let dir = tempfile::tempdir().unwrap();
        let (intake, thread) = (intake_in(dir.path(), true), ThreadId::from("t".to_owned()));
        let data = STANDARD.encode(b"%PDF-1.4 a long book");
        let part = json!({ "type": "file", "data": data, "mimeType": "application/pdf", "filename": "book.pdf" });
        assert_eq!(intake.admit(&thread, "anthropic", "m", &json!({ "input": { "prompt": [part] } })).await, Ok(()));
        let stored = intake.placement.files.store_inline(&data, "application/pdf", "book.pdf").await.expect("stored").reference;
        let placed = intake.place(&thread, json!([{ "type": "file", "attachmentRef": stored, "mimeType": "application/pdf", "filename": "book.pdf" }])).await;
        let reference = placed[0]["reference"].as_str().expect("by its path");
        assert!(reference.contains("101 pages") && reference.contains("book.pdf"), "{reference}");
        // A session that may not read the path is told no path: the refusal stands where the provider is sent the PDF itself.
        let blind = intake_in(dir.path(), false);
        let params = json!({ "input": { "prompt": [{ "type": "file", "data": data, "mimeType": "application/pdf", "filename": "book.pdf" }] } });
        let refused = Err(refusal("media-pdf-pages", "PDF has 101 pages; maximum supported attachment is 100 pages".to_owned()));
        assert_eq!(blind.admit(&thread, "anthropic", "m", &params).await, refused);
        assert_eq!(blind.admit(&thread, "gemini", "m", &params).await, Ok(()), "sent as its text");
        let stored = json!([{ "type": "file", "attachmentRef": stored, "mimeType": "application/pdf", "filename": "book.pdf" }]);
        assert_eq!(blind.place(&thread, stored.clone()).await, stored);
    }

    /// An archive can only be read from disk: where the session may not, the user is told before the message goes.
    #[tokio::test]
    async fn an_archive_is_refused_where_the_session_may_not_read_it() {
        let dir = tempfile::tempdir().unwrap();
        let thread = ThreadId::from("t".to_owned());
        let file = |bytes: &[u8], mime: &str, name: &str| json!({ "type": "file", "data": STANDARD.encode(bytes), "mimeType": mime, "filename": name });
        let zip = file(b"PK\x03\x04", "application/zip", "backup.zip");
        let admit = async |reads: bool, provider: &str, parts: Value| {
            let intake = intake_in(dir.path(), reads);
            intake.admit(&thread, provider, "m", &json!({ "input": { "prompt": parts } })).await
        };
        let refused = admit(false, "gemini", json!([zip, file(b"\0\x01", "application/octet-stream", "data.bin")])).await;
        let words = "backup.zip, data.bin: not sent. The model can open this type of file only with its read tool, which this session does not allow.";
        assert_eq!(refused, Err(refusal("media-file-access", words.to_owned())));
        assert_eq!(admit(true, "gemini", json!([zip])).await, Ok(()));
        assert_eq!(admit(false, "acp", json!([zip])).await, Ok(()), "an agent opens the file with its own tools");
        let inline = json!([file(b"notes", "text/plain", "a.txt"), file(b"PK", "application/zip", "plan.docx"), file(b"x", "application/msword", "old.doc")]);
        assert_eq!(admit(false, "gemini", inline).await, Ok(()), "its content goes in the message");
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
