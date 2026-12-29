//! A turn submission's file intake (`session-turns.mjs:112` `submitAdmitted` ->
//! `preparePromptSubmissionForProvider`, `attachments/store.mjs:784`): every PDF file part of the prompt, inline or
//! stored, is measured before the message is accepted. One over 20 MiB (`store.mjs:801`) and one the parser rejects refuse
//! the submit with Node's text; a long one goes by its path ([`AttachmentPlacement`]), and is refused where the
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
use mixdog_agent::message_row::{COMPOSER_CAPTION, MODEL_MIME, MODEL_REF};
use mixdog_ai::media_facts::{MediaBytes, MediaPart, learn_stored, seconds_of};
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::domain::ext::{DocumentText, ImageProfile, ProfiledImageResizer, ResizedImage};
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::provider::{BinarySource, ContentPart};
use mixdog_core_session::session::composer_image::{node_base64_decode, sizes_line};
use mixdog_core_session::session::prompt_submission::{mime_of_bytes, reference_of};
use mixdog_core_session::session::{IntakeRefusal, PromptIntake};
use mixdog_imaging::full::mark_full;
use mixdog_imaging::openai_image_patch_count;
use mixdog_imaging::policy::outgrows_every_model;
use mixdog_protocol::ThreadId;
use serde_json::Value;

use super::attachment_placement::{AttachmentPlacement, no_inline_form};
use super::media::pdf_intake_facts;
use super::recipient_media::{RouteMedia, file_label};

/// The most pages of a PDF a provider takes (`MAX_PDF_PAGES`, attachments/limits.mjs).
const MAX_PDF_PAGES: u64 = 100;

/// The intake over the attachment store, the document inspector and what the routes take.
pub struct PdfPromptIntake {
    pub reader: Arc<dyn AttachmentReader>,
    pub docs: Arc<dyn DocumentText>,
    pub media: Arc<dyn RouteMedia>,
    /// Whether a provider takes PDFs as they are.
    pub native_pdf: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    pub placement: AttachmentPlacement,
    pub resizer: Arc<dyn ProfiledImageResizer>,
}

/// The composer's line on a picture's sizes with those of the picture sent in its place; every other line as it is.
fn resized_metadata(line: &str, sized: &ResizedImage) -> Option<String> {
    let at = line.find(&format!("{}x{}, displayed at ", sized.original_w, sized.original_h))?;
    let rest = line[at..].split_once(']').map_or("", |(_, rest)| rest);
    let sizes = sizes_line(sized, "")?;
    Some(format!("{}{}{rest}", &line[..at], sizes.strip_prefix("[Image: ")?))
}

/// Takes from each picture of `parts` the copy an earlier send made for its own model, and from the line before it that copy's size.
fn drop_model_copies(parts: &mut [Value]) {
    for at in 0..parts.len() {
        let Some(part) = parts[at].as_object_mut().filter(|part| part.contains_key(MODEL_REF)) else { continue };
        part.shift_remove(MODEL_REF);
        part.shift_remove(MODEL_MIME);
        if let Some(caption) = part.shift_remove(COMPOSER_CAPTION)
            && let Some(line) = at.checked_sub(1).and_then(|before| parts[before].get_mut("text"))
        {
            *line = caption;
        }
    }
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
    /// The model's own copy of the attached picture `part`: its original, or the attached one where it has none, as `profile` has
    /// it, stored and marked for every later send. `None` where that is no more than what is sent anyway, or it cannot be made:
    /// the attached picture is sent.
    async fn own_copy(&self, thread: &ThreadId, part: &Value, model: &str, profile: ImageProfile) -> Option<(String, ResizedImage)> {
        if part["type"] != "image" {
            return None;
        }
        let attached = reference_of(part)?;
        let bytes = self.reader.read(part["originalRef"].as_str().unwrap_or(attached)).await.ok()?;
        let mut sized = self.resizer.resize_profiled(thread, &bytes, "png", profile).await.ok()??;
        if !outgrows_every_model(sized.display_w, sized.display_h) {
            return None;
        }
        // Unless marked, Claude's pictures are made smaller again at each send, and one over the `high` detail of a model that has
        // to be asked for more is by the provider.
        let needs_mark = profile == ImageProfile::ClaudeHigh
            || (ImageProfile::asks_for_original(model)
                && (sized.display_w.max(sized.display_h) > 2048 || openai_image_patch_count(sized.display_w, sized.display_h) > 2500));
        if !needs_mark
            && let Some((width, _)) = self.placement.facts.facts(attached).await.and_then(|facts| facts.drawn)
            && width >= f64::from(sized.display_w)
        {
            return None;
        }
        let marked = STANDARD.encode(mark_full(STANDARD.decode(&sized.data_base64).ok()?)?);
        sized.data_base64 = String::new();
        let stored = self.placement.files.store_inline(&marked, &sized.mime, part["filename"].as_str().unwrap_or_default()).await?;
        self.placement.files.refusal_of(&stored.reference).await.is_none().then_some((stored.reference, sized))
    }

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
        let mut refused = Vec::new();
        for file in files {
            let ContentPart::File { source, mime_type, filename, .. } = file else { continue };
            let name = filename.as_deref().unwrap_or_default();
            if !no_inline_form(mime_type, name, "") {
                continue;
            }
            let bytes = self.bytes_of(source).await?;
            if no_inline_form(mime_type, name, &STANDARD.encode(&bytes)) && self.placement.refuses_stored(thread, &bytes).await {
                refused.push(file_label(name, None));
            }
        }
        if refused.is_empty() || self.media.support(provider, model).await.is_none() {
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
        let Some(support) = self.media.support(provider, model).await else { return Ok(()) };
        let mut refused: Vec<(&'static str, String)> = Vec::new();
        let mut items: Vec<MediaItem> = Vec::new();
        for part in &media {
            let name = file_label(part.name, Some(part.kind));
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
            refused.push((refusal.code(), refusal.text(&file_label(last, None), model)));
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

    async fn size_pictures(&self, thread: &ThreadId, provider: &str, model: &str, content: &mut Value) {
        let Some(parts) = content.as_array_mut() else { return };
        drop_model_copies(parts);
        let Some(profile) = ImageProfile::largest(provider, model) else { return };
        let copies = futures::future::join_all(parts.iter().map(|part| self.own_copy(thread, part, model, profile))).await;
        for (at, copy) in copies.into_iter().enumerate() {
            let Some((reference, sized)) = copy else { continue };
            if let Some(caption) = at.checked_sub(1)
                && let Some(line) = parts[caption]["text"].as_str().and_then(|line| resized_metadata(line, &sized))
            {
                let composed = std::mem::replace(&mut parts[caption]["text"], Value::from(line));
                if parts[at].get(COMPOSER_CAPTION).is_none() {
                    parts[at][COMPOSER_CAPTION] = composed;
                }
            }
            parts[at][MODEL_REF] = Value::from(reference);
            parts[at][MODEL_MIME] = Value::from(sized.mime);
        }
    }

    async fn place(&self, thread: &ThreadId, prompt: Value) -> Value {
        self.placement.place(thread, prompt).await
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::ext::{ExtError, PdfCounts, PdfIntake};
    use mixdog_core_api::domain::media_input::{MediaInputs, MediaWire};
    use mixdog_core_api::domain::provider::MediaSupport;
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

    /// The codec the extension host runs.
    pub(crate) struct InProcess;
    #[async_trait]
    impl ProfiledImageResizer for InProcess {
        async fn resize_profiled(
            &self,
            _: &ThreadId,
            bytes: &[u8],
            ext: &str,
            profile: ImageProfile,
        ) -> Result<Option<ResizedImage>, mixdog_core_api::domain::ext::ProfiledResizeError> {
            let options = mixdog_imaging::ResizeOptions { profile: mixdog_imaging::Profile::from_name(profile.name()), ..Default::default() };
            let sized = mixdog_imaging::resize_image_buffer(bytes, ext, options)
                .map_err(|error| mixdog_core_api::domain::ext::ProfiledResizeError::Invalid(error.message().to_owned()))?;
            Ok(sized.map(|sized| ResizedImage {
                data_base64: STANDARD.encode(&sized.data),
                mime: sized.mime,
                original_w: sized.dimensions.original_width,
                original_h: sized.dimensions.original_height,
                display_w: sized.dimensions.display_width,
                display_h: sized.dimensions.display_height,
            }))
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

    /// `hears` alone takes audio; `acp` is an agent's own route.
    struct Models;
    #[async_trait]
    impl RouteMedia for Models {
        async fn support(&self, provider: &str, model: &str) -> Option<MediaSupport> {
            let inputs = MediaInputs { audio: Some(model == "hears"), video: Some(false) };
            (provider != "acp").then(|| MediaSupport::documents(true, None).with_media(inputs, MediaWire::Gemini))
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
            media: Arc::new(Models),
            resizer: Arc::new(InProcess),
        }
    }

    struct Kept(BlobStore, mixdog_rt::InteractiveIo);
    #[async_trait]
    impl AttachmentReader for Kept {
        async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
            super::super::attachment_store::stored_bytes(&self.0, self.1, reference).await.ok_or(ReadError::Permanent)
        }
    }

    /// A screenshot goes at the size its model reads whichever device sent it, by a copy named beside the attached picture; a
    /// model whose maximum nobody states, and one that is sent as much already, gets the attached one. Asked again, nothing changes;
    /// asked for a model that gets the attached one, the copy of the model before it and its size are gone.
    #[tokio::test]
    async fn a_picture_from_the_desktop_and_one_from_the_phone_go_at_the_models_own_size() {
        let png = |width: u32, height: u32| {
            let raster = mixdog_imaging::Raster { width, height, has_alpha: false, data: vec![70; (width * height * 3) as usize] };
            STANDARD.encode(mixdog_imaging::encode::encode_in_format(&raster, mixdog_imaging::Format::Png).unwrap())
        };
        let (dir, tokens) = (tempfile::tempdir().unwrap(), mixdog_rt::testing::tokens());
        let blobs = BlobStore::new(dir.path());
        let intake = PdfPromptIntake { reader: Arc::new(Kept(blobs.clone(), tokens.interactive_io)), ..intake_in(dir.path(), true) };
        let files = &intake.placement.files;
        let store = async |data: String| files.store_inline(&data, "image/png", "a [1].png").await.unwrap().reference;
        let line = |original: &str, shown: &str| format!("[Image: source: a [1].png, {original}, displayed at {shown}]\n[Uploaded]");
        let part = |reference: &str, original: &str| json!({ "type": "image", "attachmentRef": reference, "mimeType": "image/png", "originalRef": original });
        let original = store(png(3840, 2160)).await;
        let thread = ThreadId::from("t".to_owned());
        for (width, height) in [(1456, 819), (1568, 882)] {
            let shown = line("3840x2160", &format!("{width}x{height}. Multiply coordinates by 2.5 to map to the original image."));
            let attached = store(png(width, height)).await;
            let sent = json!([{ "type": "text", "text": shown }, part(&attached, &original)]);
            let mut content = sent.clone();
            intake.size_pictures(&thread, "gemini", "gemini-4-pro", &mut content).await;
            assert_eq!(content, sent);
            for (provider, model, want, scale) in [
                ("anthropic-oauth", "claude-opus-5-6", (2576, 1449), "2576x1449. Multiply coordinates by 1.49 to map to the original image."),
                ("openai", "gpt-5.2", (2048, 1152), "2048x1152. Multiply coordinates by 1.88 to map to the original image."),
                ("openai-oauth", "gpt-5.6-sol", (3840, 2160), "3840x2160"),
            ] {
                let mut content = sent.clone();
                intake.size_pictures(&thread, provider, model, &mut content).await;
                assert_eq!(content[0]["text"], line("3840x2160", scale));
                assert_eq!((&content[1]["attachmentRef"], &content[1]["metadataText"]), (&json!(attached), &sent[0]["text"]));
                let copy = intake.reader.read(content[1]["modelRef"].as_str().unwrap()).await.ok().unwrap();
                assert_eq!((mixdog_imaging::drawn_size(&copy), mixdog_imaging::full::is_full(&copy)), (Some(want), true));
                let settled = content.clone();
                intake.size_pictures(&thread, provider, model, &mut content).await;
                assert_eq!(content, settled);
                intake.size_pictures(&thread, "gemini", "gemini-4-pro", &mut content).await;
                assert_eq!(content, sent);
            }
        }
        // A WebP is no format that can be marked: its copy is a PNG.
        let raster = mixdog_imaging::Raster { width: 2560, height: 1440, has_alpha: false, data: vec![70; 2560 * 1440 * 3] };
        let webp = STANDARD.encode(mixdog_imaging::encode::encode_in_format(&raster, mixdog_imaging::Format::Webp).unwrap());
        let picked = files.store_inline(&webp, "image/webp", "a.webp").await.unwrap().reference;
        let mut content = json!([part(&store(png(1456, 819)).await, &picked)]);
        intake.size_pictures(&thread, "anthropic", "claude-opus-5-6", &mut content).await;
        assert_eq!(content[0]["modelMimeType"], "image/png");
        let copy = intake.reader.read(content[0]["modelRef"].as_str().unwrap()).await.ok().unwrap();
        assert_eq!((mixdog_imaging::drawn_size(&copy), mixdog_imaging::full::is_full(&copy)), (Some((2560, 1440)), true));
        // The same sent as it is, as a bot does: GPT-5.4 has to be asked to read it whole, later ones read it so.
        let sent = json!([{ "type": "image", "attachmentRef": picked, "mimeType": "image/webp" }]);
        for (model, copied) in [("gpt-5.4", content[0]["modelRef"].as_str()), ("gpt-5.6-sol", None)] {
            let mut content = sent.clone();
            intake.size_pictures(&thread, "openai", model, &mut content).await;
            assert_eq!(content[0].get("modelRef").and_then(Value::as_str), copied, "{model}");
        }
        // One picked at 2,000 px and sent as it is stays that file, whose path it is known by, and no second one is stored.
        let bytes = png(2000, 900);
        let marked = mark_full(STANDARD.decode(&bytes).unwrap()).unwrap();
        let picked = store(bytes).await;
        let mut content = json!([part(&picked, &picked)]);
        for model in ["gpt-5.6-sol", "gpt-5.4"] {
            intake.size_pictures(&thread, "openai", model, &mut content).await;
            assert_eq!(content, json!([part(&picked, &picked)]));
        }
        assert!(intake.reader.read(mixdog_store::blobs::hex(&mixdog_store::blobs::digest_of(&marked))).await.is_err());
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
