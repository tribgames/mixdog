//! Media in a request (Node `providers/media-normalization.mjs`, `shared/inline-file-kind.mjs`,
//! and the allowances of `session/context-utils.mjs`): how an attached file lowers to text, what
//! media costs in tokens, and how many bytes tool-result media puts on the wire.
//!
//! Extraction is the extension host's ([`DocumentText`]: Node's own `officeTextForFile` and
//! `extractPdfText`), so the limits, the `None` and the fixed unreadable text are Node's. The
//! labels and wrapping are here. The agent's seams are synchronous and the extraction is not,
//! so [`MediaLowering::prepare_pdf_text`] (awaited on every attempt, as Node awaits
//! `preparePdfTextForProvider`) also reads and extracts every file of the messages into a memo that
//! the synchronous [`MediaText::text_form`] and [`MediaMeter::part`] read. A part that was not
//! prepared is an error, never silently priced as something else.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use super::media_route::MediaRoute;
use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_agent::compact::estimate::{IMAGE_TOKEN_ALLOWANCE, MediaMeter, PartMeter};
use mixdog_agent::compact::pressure::{ImageDescriptor, ImageIdentities, clean_image_mime, image_descriptor as json_image_descriptor, image_identity};
use mixdog_agent::compact::triggers::ToolMediaMeter;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::text_only::{MediaText, UnreadFile};
use mixdog_ai::media_facts::{MediaBytes, MediaPart, learn_stored, media_tokens};
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::domain::ext::{DocumentText, ExtError, PdfIntake};
use mixdog_core_api::domain::prepared_request::OMITTED_IMAGE;
use mixdog_core_api::domain::provider::{
    BinarySource, Content, ContentPart, DeliveryState, DocumentSource, ErrorKind, ImageSource, MediaSupport, Message, ProviderError, Role,
};
use mixdog_exthost::{PDF_INTAKE_TIMEOUT_MS, PDF_UNREADABLE_TEXT};
use mixdog_protocol::{ProviderId, ThreadId};
use mixdog_rt::scoped::{Scope, Scoped};
use serde_json::Value;
use sha2::{Digest, Sha256};

// The kinds of a file and their classification are the provider builders': one function for both sides.
pub use mixdog_ai::providers::file_text::{FileKind, MAX_PDF_BYTES, base64_byte_length, inline_file_kind};
use mixdog_ooxml_text::hangul::HangulFormat;
use mixdog_ooxml_text::legacy::{is_legacy_office_buffer, legacy_office_label_package, ooxml_label_package, ooxml_mime_by_package};
use mixdog_ooxml_text::media::hangul_format_of_base64;

/// What the attachment store recorded about a stored attachment (Node keeps these on the part).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct StoredFacts {
    pub size_bytes: u64,
    /// A PDF's page count and text-layer character count.
    pub page_count: Option<u64>,
    pub text_chars: Option<u64>,
    /// How many pages have a text layer.
    pub text_pages: Option<u64>,
    /// An image's pixel size.
    pub width: Option<f64>,
    pub height: Option<f64>,
    /// The pixel size a stored image's own header states.
    pub drawn: Option<(f64, f64)>,
    /// It is sent as large as its model reads a picture (`mixdog_imaging::full`), not held to the box of the others.
    pub full: bool,
}

/// Facts of the stored attachments, by the reference's 64 hex digits. The synchronous meters read
/// them from [`MediaLowering`]'s memo, filled by [`MediaMeter::prepare`] (the messages about to be
/// measured, new input included) or [`MediaText::prepare_pdf_text`] first.
#[async_trait]
pub trait AttachmentFacts: Send + Sync {
    async fn facts(&self, reference: &str) -> Option<StoredFacts>;

    /// The page and text-layer counts of an inline PDF, which Node's read tool records on the document block it answers
    /// with (`extractPdfText`: `inspectPdfBuffer` with `measureText`): `data` is its base64 and `key` names it as a
    /// reference names a blob (the payload's hash). `None` when nothing counts it.
    async fn inline_pdf_facts(&self, key: &str, data: &str) -> Option<StoredFacts> {
        let _ = (key, data);
        None
    }
}

/// Why a PDF is not taken in: `code` is the reason a client words, none for a failed inspection.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PdfRefusal {
    pub code: Option<&'static str>,
    pub message: String,
}

/// PDF intake (preparePromptSubmissionForProvider, attachments/store.mjs): the text-layer counts
/// that price a stored PDF and tell the model which pages read as text. A refusal is the intake's
/// error, as in Node: over the size limit or unreadable. A long PDF goes by its path
/// ([`super::attachment_placement`]), so no page count refuses it. An environment failure or the intake timeout is an
/// error too.
pub async fn pdf_intake_facts(docs: &dyn DocumentText, thread: &ThreadId, data_base64: &str, size_bytes: u64) -> Result<StoredFacts, PdfRefusal> {
    if size_bytes > MAX_PDF_BYTES {
        return Err(PdfRefusal { code: Some("media-pdf-size"), message: format!("PDF exceeds the {} MiB input limit", MAX_PDF_BYTES / 1024 / 1024) });
    }
    // A failed inspection fails the intake with the error's own message, as Node's intake throws it (the deadline's
    // "PDF inspection timed out after 60000 ms" among them).
    let counts = docs.pdf_counts(thread, data_base64).await.map_err(|e| match e {
        ExtError::Failed { message, .. } => PdfRefusal { code: None, message },
        other => PdfRefusal { code: None, message: format!("PDF inspection failed: {other:?}") },
    })?;
    // The parser rejected the bytes: the message is exactly what Node\'s intake throws.
    let counts = match counts {
        PdfIntake::Counts(counts) => counts,
        PdfIntake::Rejected(message) => return Err(PdfRefusal { code: Some("media-pdf-unreadable"), message }),
    };
    Ok(StoredFacts {
        size_bytes,
        page_count: (counts.page_count > 0).then_some(counts.page_count),
        text_pages: Some(counts.text_pages),
        text_chars: Some(counts.text_chars),
        ..StoredFacts::default()
    })
}

pub(crate) fn intake_bound() -> Scope<'static> {
    Scope::new().within(Duration::from_millis(PDF_INTAKE_TIMEOUT_MS))
}

#[derive(Clone)]
struct FileInfo {
    data: String,
    mime: String,
    filename: String,
    key: String,
}

#[derive(Clone)]
enum Resolved {
    Bytes(String),
    /// A picture whose bytes are there: its send reads them.
    Image,
    /// Missing, corrupt or impossible: the part lowers to its placeholder.
    Gone,
}

/// Kept whole for as long as the messages it was read for are lowered and priced: an entry gone in between changes what they
/// are sent as.
#[derive(Default)]
struct Memo {
    resolved: HashMap<String, Resolved>,
    office: HashMap<String, Option<String>>,
    /// Each legacy Office file's conversion, by [`file_key`].
    legacy: HashMap<String, Legacy>,
    /// Each PDF's text, with the reason when it is only the unreadable text.
    pdf: HashMap<String, (String, Option<&'static str>)>,
    /// What the store recorded of each reference read so far, and the counts of each inline PDF by its payload's hash
    /// (`None`: nothing recorded).
    facts: HashMap<String, Option<StoredFacts>>,
    /// Each stored text attachment's part as its row holds it: a gone blob prices as the stored part's JSON
    /// (`rawJsonFallbackFromPart` stringifies the part itself, `sizeBytes` and all).
    stored_parts: HashMap<String, Value>,
    /// The documents the last lowering could not read ([`MediaText::take_unread`]).
    unread: Vec<UnreadFile>,
}

/// What a legacy Office attachment became for the model (`packageLegacyOfficePart` of `attachments/store.mjs`): the package
/// LibreOffice saved it as, or the converter's message, which stands for the file. The stored attachment is untouched.
#[derive(Clone)]
enum Legacy {
    Package(FileInfo),
    Failed(String),
}

enum Lookup {
    NotFile,
    Gone,
    Cold,
    Info(FileInfo),
    /// The file is stood for by this text (a legacy Office file that could not be converted).
    Text(String),
}

/// The package kind (`docx`, `xlsx`, `pptx`) `file` converts to when it is a legacy Office file: labelled legacy by MIME type or
/// extension (always converted, or explained), or labelled as an OOXML package while its bytes are an OLE file (a renamed one).
fn legacy_kind(file: &FileInfo) -> Option<&'static str> {
    legacy_package_kind(&file.mime, &file.filename, &file.data)
}

/// [`legacy_kind`] by the file's sniffed type, name and base64.
pub(crate) fn legacy_package_kind(mime: &str, filename: &str, data: &str) -> Option<&'static str> {
    if HangulFormat::of_mime(mime).is_some() {
        return None;
    }
    let legacy = legacy_office_label_package(mime, filename);
    let kind = if legacy.is_empty() { ooxml_label_package(mime, filename) } else { legacy };
    if kind.is_empty() {
        return None;
    }
    // Eight bytes of OLE signature are the first twelve base64 characters.
    let head = STANDARD.decode(data.get(..12).unwrap_or(data)).unwrap_or_default();
    (!legacy.is_empty() || is_legacy_office_buffer(&head)).then_some(kind)
}

/// The key a file's conversion or extraction is remembered under.
fn file_key(file: &FileInfo) -> String {
    format!("{}\0{}", file.key, file.filename)
}

/// The text standing for a legacy file whose conversion failed: `--- name ---` and the converter's message.
fn legacy_failure_text(file: &FileInfo, message: &str) -> String {
    let name = file.filename.rsplit(['/', '\\']).next().filter(|n| !n.is_empty()).unwrap_or("attachment");
    format!("--- {name} ---\n{message}")
}

pub struct MediaLowering {
    thread: ThreadId,
    docs: Arc<dyn DocumentText>,
    reader: Arc<dyn AttachmentReader>,
    facts: Arc<dyn AttachmentFacts>,
    /// The route takes no document block of any kind (`nativeDocuments === false`).
    no_documents: bool,
    /// The route's provider: Node keeps one providerReplay per message (a route change strips the
    /// previous provider's), so only this provider's envelopes are the replayed blocks.
    provider: ProviderId,
    /// The route's model, whose rate prices audio and video; empty when the caller knows none.
    model: String,
    /// Where the messages go: images priced for a route that reads none are the text sent for them.
    route: Option<Arc<MediaRoute>>,
    memo: Mutex<Memo>,
}

fn failure(message: String) -> Box<ProviderError> {
    let mut error = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
    error.message = message;
    Box::new(error)
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn decoded_text(data: &str) -> String {
    String::from_utf8_lossy(&STANDARD.decode(data).unwrap_or_default()).into_owned()
}

/// `fileLabel`.
fn file_label(file: &FileInfo) -> String {
    let name = if file.filename.is_empty() { String::new() } else { format!("{} ", file.filename) };
    format!("{name}({}, {} bytes)", file.mime, base64_byte_length(&file.data))
}

/// The reference of a stored text attachment (`{type: 'text', attachmentRef}`).
fn stored_text_ref(part: &ContentPart) -> Option<&str> {
    match part {
        ContentPart::File { source: BinarySource::AttachmentRef(reference), text: Some(_), .. } => Some(reference),
        _ => None,
    }
}

/// `attachmentTextForPart` over a stored text attachment's bytes: a file is wrapped in its name.
fn stored_text(part: &ContentPart, bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).into_owned();
    let ContentPart::File { filename, text: Some(kind), .. } = part else { return text };
    if kind.kind.as_deref() != Some("file") {
        return text;
    }
    let name = filename.as_deref().filter(|n| !n.is_empty()).unwrap_or("attachment");
    let name: String = name.chars().map(|c| if matches!(c, '<' | '>' | '"' | '\'') { '_' } else { c }).collect();
    format!("<file name=\"{name}\">\n{text}\n</file>")
}

/// `unavailableAttachmentText`.
fn unavailable_text(part: &ContentPart) -> String {
    let (filename, mime, kind) = match part {
        ContentPart::File { filename, mime_type, .. } => (filename.clone().unwrap_or_default(), mime_type.clone(), "file"),
        _ => (String::new(), String::new(), "document"),
    };
    let name = filename.rsplit(['/', '\\']).next().unwrap_or("").to_owned();
    let label = [name, mime].into_iter().find(|v| !v.is_empty()).unwrap_or_else(|| kind.to_owned());
    format!("[attachment unavailable: {label}]")
}

fn mime_of(raw: &str) -> String {
    let m = mixdog_js::js_trim(raw).to_lowercase();
    if m.is_empty() { "application/pdf".to_owned() } else { m }
}

/// `fileInfo`'s MIME type: the label, or the type the bytes have when they are a PDF or a Hangul document.
pub(crate) fn sniffed_mime(raw: &str, data: &str) -> String {
    let mime = mime_of(raw);
    if inline_file_kind(&mime, data, "") == FileKind::Pdf {
        return "application/pdf".to_owned();
    }
    hangul_format_of_base64(data).map_or(mime, |format| format.mime().to_owned())
}

/// `fileFallbackText` for a text file or a description; an Office file passes its extraction.
fn fallback_text(file: &FileInfo, kind: FileKind, office: Option<&str>) -> String {
    match kind {
        FileKind::Text => format!("--- {} ---\n{}", file_label(file), decoded_text(&file.data)),
        FileKind::Office if office.is_some() => format!("--- {} ---\n{}", file_label(file), office.unwrap_or_default()),
        _ => format!("[file not sent inline: {} — this type has no inline form; open it from disk with read]", file_label(file)),
    }
}

impl MediaLowering {
    pub fn new(
        thread: ThreadId,
        docs: Arc<dyn DocumentText>,
        reader: Arc<dyn AttachmentReader>,
        facts: Arc<dyn AttachmentFacts>,
        no_documents: bool,
        provider: ProviderId,
    ) -> Self {
        Self { thread, docs, reader, facts, no_documents, provider, model: String::new(), route: None, memo: Mutex::new(Memo::default()) }
    }

    #[must_use]
    pub fn with_model(mut self, model: &str) -> Self {
        model.clone_into(&mut self.model);
        self
    }

    #[must_use]
    pub fn with_route(self, route: Arc<MediaRoute>) -> Self {
        Self { route: Some(route), ..self }
    }

    /// Whether `part` is an image the route is sent the omission text for.
    fn is_omitted_image(&self, part: &ContentPart) -> bool {
        (matches!(part, ContentPart::Image(_)) || is_image_ref(part).is_some()) && self.route.as_ref().is_some_and(|route| !route.takes_images())
    }

    fn memo(&self) -> std::sync::MutexGuard<'_, Memo> {
        self.memo.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `fileInfo` on what is known without a read, a legacy Office file as the package it was converted to (or the text that
    /// stands for it): one conversion for every later lowering, estimate and attempt of the turn.
    fn lookup(&self, part: &ContentPart) -> Lookup {
        let file = match self.raw(part) {
            Lookup::Info(file) if legacy_kind(&file).is_some() => file,
            other => return other,
        };
        let converted = self.memo().legacy.get(&file_key(&file)).cloned();
        match converted {
            None => Lookup::Cold,
            Some(Legacy::Package(package)) => Lookup::Info(package),
            Some(Legacy::Failed(message)) => Lookup::Text(legacy_failure_text(&file, &message)),
        }
    }

    /// `packageLegacyOfficePart`: saves a legacy Office file as its OOXML package through the document engine, once. A
    /// conversion that cannot run (no LibreOffice, a damaged file, bytes that are not a legacy file) is remembered as the
    /// converter's message, the text the model gets for the file; a cancelled call or a dead host is the turn's error and
    /// remembers nothing.
    async fn convert_legacy(&self, file: &FileInfo, kind: &str) -> Result<(), Box<ProviderError>> {
        let key = file_key(file);
        if self.memo().legacy.contains_key(&key) {
            return Ok(());
        }
        let converted = match self.docs.legacy_office(&self.thread, &file.filename, kind, &file.data).await {
            // The package's identity is its own bytes' hash: the key the lowered part derives from it ([`Self::raw`]), so what is
            // prepared for the original (the extracted text) is found again for the package it was replaced by.
            Ok(package) => Legacy::Package(FileInfo {
                key: sha256_hex(&package.data_base64),
                mime: ooxml_mime_by_package(kind).unwrap_or_default().to_owned(),
                filename: package.filename,
                data: package.data_base64,
            }),
            Err(ExtError::Failed { message, .. }) => Legacy::Failed(message),
            Err(other) => return Err(failure(format!("legacy Office conversion failed: {other:?}"))),
        };
        self.memo().legacy.insert(key, converted);
        Ok(())
    }

    /// The part a converted legacy Office file is for the request: a file part of its package, or its failure as text.
    fn converted_part(&self, part: &ContentPart) -> Option<ContentPart> {
        let Lookup::Info(file) = self.raw(part) else { return None };
        legacy_kind(&file)?;
        let converted = self.memo().legacy.get(&file_key(&file)).cloned()?;
        Some(match converted {
            Legacy::Package(package) => {
                ContentPart::File { source: BinarySource::Base64(package.data), mime_type: package.mime, filename: Some(package.filename), text: None }
            }
            Legacy::Failed(message) => ContentPart::Text(legacy_failure_text(&file, &message), None),
        })
    }

    /// The file as stored, before any conversion.
    fn raw(&self, part: &ContentPart) -> Lookup {
        match part {
            ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, title } if !data.is_empty() => Lookup::Info(FileInfo {
                key: sha256_hex(data),
                data: data.clone(),
                mime: sniffed_mime(media_type, data),
                filename: title.clone().unwrap_or_default(),
            }),
            ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, text: None } if !data.is_empty() => Lookup::Info(FileInfo {
                key: sha256_hex(data),
                data: data.clone(),
                mime: sniffed_mime(mime_type, data),
                filename: filename.clone().unwrap_or_default(),
            }),
            ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type, filename, text: None } => {
                match self.memo().resolved.get(reference) {
                    None => Lookup::Cold,
                    Some(Resolved::Gone) => Lookup::Gone,
                    Some(Resolved::Image) => Lookup::NotFile,
                    Some(Resolved::Bytes(data)) => Lookup::Info(FileInfo {
                        key: reference.clone(),
                        data: data.clone(),
                        mime: sniffed_mime(mime_type, data),
                        filename: filename.clone().unwrap_or_default(),
                    }),
                }
            }
            _ => Lookup::NotFile,
        }
    }

    /// Reads a stored file into the memo. A permanently unreadable blob is remembered as gone; any
    /// other failure propagates and nothing is remembered.
    async fn resolve(&self, part: &ContentPart) -> Result<(), Box<ProviderError>> {
        let ContentPart::File { source: BinarySource::AttachmentRef(reference), text: None, .. } = part else { return Ok(()) };
        self.resolve_ref(reference, is_image_ref(part).is_some()).await.map_err(failure)
    }

    /// [`Self::resolve`] by reference; the error is the read's own message.
    async fn resolve_ref(&self, reference: &str, image: bool) -> Result<(), String> {
        if self.memo().resolved.contains_key(reference) {
            return Ok(());
        }
        // A picture with facts is there; only one without them is asked of the store, which tells why.
        if image && self.stored_facts(reference).is_some() {
            self.memo().resolved.insert(reference.to_owned(), Resolved::Image);
            return Ok(());
        }
        let resolved = match self.reader.read(reference).await {
            Ok(_) if image => Resolved::Image,
            Ok(bytes) => Resolved::Bytes(STANDARD.encode(bytes)),
            Err(ReadError::Permanent) => Resolved::Gone,
            Err(ReadError::Other(message)) => return Err(message),
        };
        self.memo().resolved.insert(reference.to_owned(), resolved);
        Ok(())
    }

    /// `budget` is one bound for the pass's documents, as for its PDFs ([`Self::pdf`]). A document not read by it, or one
    /// that ends the worker reading it, is remembered as one that cannot be read: the next attempt would meet the same.
    async fn office(&self, file: &FileInfo, budget: &mut Option<Scope<'static>>) -> Result<Option<String>, Box<ProviderError>> {
        let key = file_key(file);
        if let Some(hit) = self.memo().office.get(&key) {
            return Ok(hit.clone());
        }
        let scope = *budget.get_or_insert_with(intake_bound);
        let text = match scope.run(self.docs.office_text(&self.thread, &file.filename, &file.data)).await {
            Scoped::Done(Err(ExtError::HostExited { .. } | ExtError::UnknownWorker)) => None,
            Scoped::Done(extracted) => extracted.map_err(|e| failure(format!("office text extraction failed: {e:?}")))?,
            _ => None,
        };
        self.memo().office.insert(key, text.clone());
        Ok(text)
    }

    /// `budget` is the one bound of the pass's PDF extractions, set when the first is asked for. Node's extraction has
    /// no deadline and waits; here a PDF not read by the bound is the fixed unreadable text, what Node's own
    /// `extractPdfText` gives a PDF it cannot read, so the turn goes on and the model is told the document could not be
    /// read. The bound is Node's PDF intake deadline (`PDF_INTAKE_TIMEOUT_MS`), which Node's intake of a submission ends
    /// the submission at for the first PDF that reaches it: all the turn's PDFs share it, so none adds its own, and the
    /// text is kept (memo) so every attempt sends the same words.
    async fn pdf(&self, file: &FileInfo, budget: &mut Option<Scope<'static>>) -> Result<(String, Option<&'static str>), Box<ProviderError>> {
        // An inline part and the reference stored for it share one entry in Node (the bytes'
        // hash); here the key is the reference or the payload's own hash.
        if let Some(hit) = self.memo().pdf.get(&file.key) {
            return Ok(hit.clone());
        }
        let scope = *budget.get_or_insert_with(intake_bound);
        let read = match scope.run(self.docs.pdf_text(&self.thread, &file.data)).await {
            Scoped::Done(extracted) => {
                let text = extracted.map_err(|e| failure(format!("pdf text extraction failed: {e:?}")))?;
                let unread = (text == PDF_UNREADABLE_TEXT).then_some(UnreadFile::UNREADABLE);
                (text, unread)
            }
            _ => (PDF_UNREADABLE_TEXT.to_owned(), Some(UnreadFile::TIMEOUT)),
        };
        self.memo().pdf.insert(file.key.clone(), read.clone());
        Ok(read)
    }

    /// `documentSourceText`: the text of a document whose source is not base64 bytes.
    fn document_source_text(part: &ContentPart) -> Option<String> {
        let ContentPart::Document { source, title } = part else { return None };
        let text = match source {
            DocumentSource::Text { data, .. } => data.clone(),
            DocumentSource::Content(content) => content_to_text(content),
            DocumentSource::Base64 { .. } => return None,
        };
        Some(match title.as_deref().filter(|t| !t.is_empty()) {
            Some(title) => format!("--- {title} ---\n{text}"),
            None => text,
        })
    }

    /// Reads the store's facts of `reference` into the memo, once; with `inline` (an inline PDF's payload, `reference`
    /// its hash), the counts of that PDF.
    async fn prime(&self, reference: &str, inline: Option<&str>) {
        if self.memo().facts.contains_key(reference) {
            return;
        }
        let facts = match inline {
            Some(data) => self.facts.inline_pdf_facts(reference, data).await,
            None => self.facts.facts(reference).await,
        };
        self.memo().facts.insert(reference.to_owned(), facts);
    }

    /// The memoized facts of a primed reference or inline PDF; `None` when nothing is recorded or it was not primed.
    fn stored_facts(&self, reference: &str) -> Option<StoredFacts> {
        self.memo().facts.get(reference).copied().flatten()
    }

    /// The base64 size a stored attachment expands to, from its recorded size.
    fn stored_wire_bytes(&self, reference: Option<&str>) -> u64 {
        reference.and_then(|r| self.stored_facts(r)).map_or(0, |f| f.size_bytes.div_ceil(3) * 4)
    }

    /// Learns what a stored audio or video file is, which leaves its bytes unkept; one that is gone is remembered as gone.
    async fn learn_clip(&self, media: &MediaPart<'_>) -> Result<(), String> {
        if let MediaBytes::Stored(reference) = media.bytes
            && !learn_stored(self.reader.as_ref(), reference, media.mime, media.name).await?
        {
            self.memo().resolved.insert(reference.to_owned(), Resolved::Gone);
        }
        Ok(())
    }

    /// Reads and extracts every file part of `messages` into the memo, but the audio and video.
    async fn warm(&self, messages: &[Message]) -> Result<(), Box<ProviderError>> {
        let mut budget = None;
        for message in messages {
            let Content::Parts(parts) = &message.content else { continue };
            for part in parts {
                if let Some(reference) = is_image_ref(part).or_else(|| is_pdf_ref(part)) {
                    self.prime(reference, None).await;
                }
                if let Some(media) = MediaPart::of(part) {
                    self.learn_clip(&media).await.map_err(failure)?;
                    continue;
                }
                self.resolve(part).await?;
                if let Lookup::Info(file) = self.raw(part)
                    && let Some(kind) = legacy_kind(&file)
                {
                    self.convert_legacy(&file, kind).await?;
                }
                if let Lookup::Info(file) = self.lookup(part)
                    && inline_file_kind(&file.mime, &file.data, &file.filename) == FileKind::Office
                {
                    self.office(&file, &mut budget).await?;
                }
            }
        }
        Ok(())
    }
}

/// `contentToText(source.content, '')` for a document's content source: its text blocks.
fn content_to_text(content: &serde_json::Value) -> String {
    match content {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Array(parts) => parts
            .iter()
            .map(|p| match p {
                serde_json::Value::String(s) => s.clone(),
                other => other.get("text").and_then(|t| t.as_str()).map_or_else(|| other.to_string(), str::to_owned),
            })
            .filter(|t| !t.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// What one route turns the files of a request into text for.
struct Lowered {
    /// A PDF is sent as its text (`nativePdf === false`, or no document at all).
    pdf: bool,
    /// No document block of any kind (`nativeDocuments === false`).
    no_documents: bool,
    /// The route takes media, so the lowering of an Office file and of a stored file whose blob is gone is the
    /// route's own; a text-only route leaves both to its degrade step.
    route_files: bool,
}

impl MediaLowering {
    /// `preparePdfTextForProvider`: the messages with each file part that has a text form replaced by it.
    async fn lower(&self, messages: Vec<Message>, how: Lowered) -> Result<Vec<Message>, Box<ProviderError>> {
        self.warm(&messages).await?;
        self.memo().unread.clear();
        let mut budget = None;
        let mut out = Vec::with_capacity(messages.len());
        for mut message in messages {
            if let Content::Parts(parts) = &mut message.content {
                for part in parts.iter_mut() {
                    // An audio or video file stays what it is: the provider boundary refuses it or leaves it out.
                    let media = MediaPart::of(part);
                    if media.is_some_and(|media| !self.is_gone(&media)) {
                        continue;
                    }
                    self.note_unread(part);
                    // A legacy Office file is the package it was converted to (or its failure text) on every route, as
                    // Node's intake replaced the part; the stored attachment the user sees is untouched.
                    if let Some(converted) = self.converted_part(part) {
                        *part = converted;
                    }
                    let replacement = match self.lookup(part) {
                        Lookup::Text(text) => Some(text),
                        Lookup::Info(file) => match inline_file_kind(&file.mime, &file.data, &file.filename) {
                            FileKind::Pdf if how.pdf => {
                                let (text, unread) = self.pdf(&file, &mut budget).await?;
                                if let Some(reason) = unread {
                                    self.memo().unread.push(UnreadFile::new(Some(&file.filename), &file.mime, reason, ""));
                                }
                                Some(format!("--- {} ---\n{text}", file_label(&file)))
                            }
                            FileKind::Pdf => None,
                            kind if how.no_documents || (how.route_files && kind == FileKind::Office) => self.text_form(part)?,
                            _ => None,
                        },
                        Lookup::Gone if how.route_files => Some(unavailable_text(part)),
                        Lookup::NotFile if how.no_documents => Self::document_source_text(part),
                        _ => None,
                    };
                    if let Some(text) = replacement {
                        *part = ContentPart::Text(text, None);
                    }
                }
            }
            out.push(message);
        }
        Ok(out)
    }

    fn is_gone(&self, media: &MediaPart<'_>) -> bool {
        matches!(media.bytes, MediaBytes::Stored(reference) if matches!(self.memo().resolved.get(reference), Some(Resolved::Gone)))
    }

    /// Notes a stored file that is gone, a legacy Office file that could not be converted and an Office file that gave no text.
    fn note_unread(&self, part: &ContentPart) {
        let ContentPart::File { filename, mime_type, .. } = part else { return };
        let raw = self.raw(part);
        let (reason, detail) = {
            let memo = self.memo();
            match &raw {
                Lookup::Gone if is_image_ref(part).is_none() => (UnreadFile::MISSING, String::new()),
                Lookup::Info(file) => {
                    let package = match memo.legacy.get(&file_key(file)) {
                        Some(Legacy::Package(package)) => package,
                        _ => file,
                    };
                    match (memo.legacy.get(&file_key(file)), memo.office.get(&file_key(package))) {
                        (Some(Legacy::Failed(message)), _) => (UnreadFile::CONVERSION, message.clone()),
                        (_, Some(None)) => (UnreadFile::UNREADABLE, String::new()),
                        _ => return,
                    }
                }
                _ => return,
            }
        };
        self.memo().unread.push(UnreadFile::new(filename.as_deref(), mime_type, reason, &detail));
    }
}

#[async_trait]
impl MediaText for MediaLowering {
    async fn prepare_pdf_text(&self, messages: Vec<Message>) -> Result<Vec<Message>, Box<ProviderError>> {
        self.lower(messages, Lowered { pdf: true, no_documents: self.no_documents, route_files: false }).await
    }

    async fn prepare_for_route(&self, messages: Vec<Message>, support: MediaSupport) -> Result<Vec<Message>, Box<ProviderError>> {
        let no_documents = support.native_documents == Some(false);
        self.lower(messages, Lowered { pdf: !support.native_pdf || no_documents, no_documents, route_files: true }).await
    }

    fn take_unread(&self) -> Vec<UnreadFile> {
        std::mem::take(&mut self.memo().unread)
    }

    fn text_form(&self, part: &ContentPart) -> Result<Option<String>, Box<ProviderError>> {
        if MediaPart::of(part).is_some_and(|media| matches!(media.bytes, MediaBytes::Stored(_)) && !self.is_gone(&media)) {
            return Ok(None);
        }
        match self.lookup(part) {
            Lookup::NotFile => Ok(None),
            Lookup::Gone => Ok(Some(unavailable_text(part))),
            Lookup::Text(text) => Ok(Some(text)),
            Lookup::Cold => {
                Err(failure("internal error: a stored file reached text lowering unread (await prepare_pdf_text before building the request)".to_owned()))
            }
            Lookup::Info(file) => {
                let kind = inline_file_kind(&file.mime, &file.data, &file.filename);
                match kind {
                    FileKind::Pdf => Err(failure(
                        "internal error: a PDF part reached text lowering unprepared (await preparePdfTextForProvider before building the request)".to_owned(),
                    )),
                    FileKind::Office => {
                        let key = file_key(&file);
                        let memo = self.memo();
                        match memo.office.get(&key) {
                            Some(text) => Ok(Some(fallback_text(&file, kind, text.as_deref()))),
                            None => Err(failure(
                                "internal error: an Office file reached text lowering unprepared (await prepare_pdf_text before building the request)"
                                    .to_owned(),
                            )),
                        }
                    }
                    _ => Ok(Some(fallback_text(&file, kind, None))),
                }
            }
        }
    }
}

// ---- token allowances (`context-utils.mjs`) ----

const FILE_TOKEN_ALLOWANCE_FLOOR: u64 = 1_500;
const FILE_MAX_TOKEN_ALLOWANCE: u64 = 300_000;
const PDF_TEXT_CHARS_PER_TOKEN: u64 = 2;
const FILE_TOKENS_PER_PAGE_UNMEASURED: u64 = 2_500;
/// `PDF_TEXT_MAX_BYTES / 4`: a PDF that lowers to text costs at most its extraction budget.
const PDF_TEXT_MAX_TOKENS: u64 = 256 * 1024 / 4;

/// `fileDescriptorAllowance`.
fn pdf_allowance(size_bytes: u64, pages: Option<u64>, text_chars: Option<u64>, native: bool) -> u64 {
    let pages = pages.unwrap_or(0);
    let native_tokens = match text_chars {
        Some(chars) if pages > 0 => pages * IMAGE_TOKEN_ALLOWANCE + chars.div_ceil(PDF_TEXT_CHARS_PER_TOKEN),
        _ if pages > 0 => pages * FILE_TOKENS_PER_PAGE_UNMEASURED,
        _ => FILE_TOKEN_ALLOWANCE_FLOOR.max(size_bytes.div_ceil(16)),
    }
    .min(FILE_MAX_TOKEN_ALLOWANCE);
    if native { native_tokens } else { native_tokens.min(PDF_TEXT_MAX_TOKENS) }
}

/// `imageDescriptorAllowance`.
fn image_allowance(width: Option<f64>, height: Option<f64>) -> u64 {
    match (width, height) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => IMAGE_TOKEN_ALLOWANCE.min((w * h / 750.0).ceil() as u64),
        _ => IMAGE_TOKEN_ALLOWANCE,
    }
}

fn is_image_ref(part: &ContentPart) -> Option<&str> {
    match part {
        ContentPart::File { source: BinarySource::AttachmentRef(r), mime_type, text: None, .. } if mime_type.trim().to_lowercase().starts_with("image/") => {
            Some(r)
        }
        _ => None,
    }
}

fn is_pdf_ref(part: &ContentPart) -> Option<&str> {
    match part {
        ContentPart::File { source: BinarySource::AttachmentRef(r), mime_type, text: None, .. }
            if inline_file_kind(&mime_of(mime_type), "", "") == FileKind::Pdf =>
        {
            Some(r)
        }
        _ => None,
    }
}

/// The base64 payload of an inline PDF: a file or document part that carries the PDF's bytes, which `fileInfo` would
/// label `application/pdf`. Borrowed, so the meter's prepare copies no payload to find the PDFs it counts.
fn inline_pdf_payload(part: &ContentPart) -> Option<&str> {
    let (data, mime_type) = match part {
        ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, .. } => (data, media_type),
        ContentPart::File { source: BinarySource::Base64(data), mime_type, text: None, .. } => (data, mime_type),
        _ => return None,
    };
    (!data.is_empty() && inline_file_kind(&mime_of(mime_type), data, "") == FileKind::Pdf).then_some(data.as_str())
}

#[async_trait]
impl MediaMeter for MediaLowering {
    /// Reads the facts of every stored image or PDF the messages carry into the memo, and the counts of every inline PDF, and
    /// learns the length of every stored audio and video file.
    async fn prepare(&self, messages: &[AgentMessage]) -> Result<(), String> {
        if let Some(route) = &self.route {
            route.learn().await;
        }
        let mut references: Vec<String> = Vec::new();
        let mut clips: Vec<MediaPart<'_>> = Vec::new();
        let mut inline: Vec<&str> = Vec::new();
        let mut texts: Vec<&ContentPart> = Vec::new();
        for message in messages {
            if let Content::Parts(parts) = &message.message.content {
                references.extend(parts.iter().filter_map(|part| is_image_ref(part).or_else(|| is_pdf_ref(part))).map(str::to_owned));
                clips.extend(parts.iter().filter_map(MediaPart::of));
                inline.extend(parts.iter().filter_map(inline_pdf_payload));
                texts.extend(parts.iter().filter(|part| stored_text_ref(part).is_some()));
                // The row's parts, one per typed part (`message_of` reads them in order), envelope or not.
                let content = message.stored.as_ref().and_then(|row| row.get("content"));
                let rows = content.and_then(|c| c.as_array().or_else(|| c.get("content").and_then(Value::as_array)));
                for (part, row) in parts.iter().zip(rows.into_iter().flatten()) {
                    if let Some(reference) = stored_text_ref(part) {
                        self.memo().stored_parts.insert(reference.to_owned(), row.clone());
                    }
                }
            }
        }
        for reference in references {
            self.prime(&reference, None).await;
        }
        for clip in clips {
            if let MediaBytes::Stored(reference) = clip.bytes {
                self.prime(reference, None).await;
            }
            self.learn_clip(&clip).await?;
        }
        // One payload hashed at a time, under the key `lookup` gives the part.
        for data in inline {
            self.prime(&sha256_hex(data), Some(data)).await;
        }
        for reference in texts.into_iter().filter_map(stored_text_ref) {
            self.resolve_ref(reference, false).await?;
        }
        Ok(())
    }

    fn text_pdf_discount(&self, part: &ContentPart) -> u64 {
        let (size_bytes, facts) = if let Some(reference) = is_pdf_ref(part) {
            let facts = self.stored_facts(reference).unwrap_or_default();
            (facts.size_bytes, facts)
        } else if let Lookup::Info(file) = self.lookup(part) {
            if inline_file_kind(&file.mime, &file.data, &file.filename) != FileKind::Pdf {
                return 0;
            }
            (base64_byte_length(&file.data), self.stored_facts(&file.key).unwrap_or_default())
        } else {
            return 0;
        };
        pdf_allowance(size_bytes, facts.page_count, facts.text_chars, true) - pdf_allowance(size_bytes, facts.page_count, facts.text_chars, false)
    }

    /// `rawJsonFallbackFromPart` and the image and document allowances, for a part of a stored
    /// message. A stored file is read from the memo, so [`MediaText::prepare_pdf_text`] (or the
    /// host's warm of the history) comes first.
    fn part(&self, part: &ContentPart) -> PartMeter {
        if let Some(reference) = stored_text_ref(part) {
            // `attachmentTextForPart`; a blob gone for good prices as the part's own JSON (`rawJsonFallbackFromPart`).
            let memo = self.memo();
            let text = match memo.resolved.get(reference) {
                Some(Resolved::Bytes(data)) => stored_text(part, &STANDARD.decode(data).unwrap_or_default()),
                Some(Resolved::Gone | Resolved::Image) => {
                    mixdog_js::json_stringify(&memo.stored_parts.get(reference).cloned().unwrap_or_else(|| mixdog_agent::message_row::part_row(part)))
                }
                None => String::new(),
            };
            return PartMeter { text, tokens: 0 };
        }
        if self.is_omitted_image(part) {
            return PartMeter { text: OMITTED_IMAGE.to_owned(), tokens: 0 };
        }
        match part {
            ContentPart::Text(text, _) => PartMeter { text: text.clone(), tokens: 0 },
            ContentPart::Image(ImageSource::Base64 { width, height, .. }) => {
                PartMeter { text: String::new(), tokens: image_allowance(width.map(f64::from), height.map(f64::from)) }
            }
            ContentPart::Image(_) => PartMeter { text: String::new(), tokens: IMAGE_TOKEN_ALLOWANCE },
            _ => {
                if let Some(reference) = is_image_ref(part) {
                    let f = self.stored_facts(reference).unwrap_or_default();
                    let (width, height) = f.width.zip(f.height).or(f.drawn).unzip();
                    let tokens = match (f.full, width.zip(height)) {
                        (true, Some((width, height))) => (width * height / 750.0).ceil() as u64,
                        _ => image_allowance(width, height),
                    };
                    return PartMeter { text: String::new(), tokens };
                }
                if let Some(reference) = is_pdf_ref(part) {
                    let f = self.stored_facts(reference).unwrap_or_default();
                    return PartMeter { text: String::new(), tokens: pdf_allowance(f.size_bytes, f.page_count, f.text_chars, true) };
                }
                if let Some(media) = MediaPart::of(part)
                    && !self.is_gone(&media)
                    && let Some(item) = media.item()
                {
                    return PartMeter { text: String::new(), tokens: media_tokens(self.provider.as_str(), &self.model, &item) };
                }
                match self.lookup(part) {
                    Lookup::Info(file) => {
                        let kind = inline_file_kind(&file.mime, &file.data, &file.filename);
                        match kind {
                            // `pdfDescriptor`: an inline PDF's counts ride on Node's part; here they are its payload's, primed.
                            FileKind::Pdf => {
                                let f = self.stored_facts(&file.key).unwrap_or_default();
                                PartMeter { text: String::new(), tokens: pdf_allowance(base64_byte_length(&file.data), f.page_count, f.text_chars, true) }
                            }
                            _ => PartMeter { text: self.text_form(part).ok().flatten().unwrap_or_default(), tokens: 0 },
                        }
                    }
                    // A stored file with no blob is priced as the part itself.
                    Lookup::Gone => PartMeter { text: unavailable_text(part), tokens: 0 },
                    Lookup::Text(text) => PartMeter { text, tokens: 0 },
                    Lookup::Cold | Lookup::NotFile => PartMeter { text: String::new(), tokens: 0 },
                }
            }
        }
    }
}

impl ToolMediaMeter for MediaLowering {
    fn bytes(&self, content: &Content, native_pdf: bool) -> u64 {
        let Content::Parts(parts) = content else { return 0 };
        parts
            .iter()
            .map(|part| match part {
                _ if self.is_omitted_image(part) => 0,
                ContentPart::Image(ImageSource::Base64 { data, .. }) => mixdog_js::utf16_len(data) as u64,
                ContentPart::Image(ImageSource::Url(url)) if url.starts_with("data:") => mixdog_js::utf16_len(url) as u64,
                ContentPart::Image(_) => 0,
                _ if is_image_ref(part).is_some() => self.stored_wire_bytes(is_image_ref(part)),
                _ if native_pdf && is_pdf_ref(part).is_some() => self.stored_wire_bytes(is_pdf_ref(part)),
                ContentPart::File { source: BinarySource::Base64(data), mime_type, text: None, .. }
                    if native_pdf && inline_file_kind(&mime_of(mime_type), data, "") == FileKind::Pdf =>
                {
                    mixdog_js::utf16_len(data) as u64
                }
                ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, .. }
                    if native_pdf && inline_file_kind(&mime_of(media_type), data, "") == FileKind::Pdf =>
                {
                    mixdog_js::utf16_len(data) as u64
                }
                _ => 0,
            })
            .sum()
    }

    fn count(&self, content: &Content, native_pdf: bool) -> u64 {
        let Content::Parts(parts) = content else { return 0 };
        let by_pages = self.route.as_ref().is_some_and(|route| route.rules().counts_pdf_pages);
        let pages = |facts: Option<StoredFacts>| facts.and_then(|f| f.page_count).unwrap_or(1).max(1);
        // An inline PDF's facts are kept under the key `lookup` gives it, which costs a hash of its payload.
        let inline_pages = |part: &ContentPart| match by_pages.then(|| self.lookup(part)) {
            Some(Lookup::Info(file)) => pages(self.stored_facts(&file.key)),
            _ => 1,
        };
        parts
            .iter()
            .map(|part| match part {
                _ if self.is_omitted_image(part) => 0,
                ContentPart::Image(_) => 1,
                _ if is_image_ref(part).is_some() => 1,
                _ if !native_pdf => 0,
                _ if is_pdf_ref(part).is_some() => pages(is_pdf_ref(part).filter(|_| by_pages).and_then(|reference| self.stored_facts(reference))),
                ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, text: None }
                    if inline_file_kind(&mime_of(mime_type), data, filename.as_deref().unwrap_or("")) == FileKind::Pdf =>
                {
                    inline_pages(part)
                }
                ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, .. }
                    if inline_file_kind(&mime_of(media_type), data, "") == FileKind::Pdf =>
                {
                    inline_pages(part)
                }
                _ => 0,
            })
            .sum()
    }

    fn other_bytes(&self, content: &Content) -> u64 {
        let Content::Parts(parts) = content else { return mixdog_agent::message::content_text(content).len() as u64 };
        parts
            .iter()
            .map(|part| match (part, MediaPart::of(part).map(|media| media.bytes)) {
                (ContentPart::Text(text, _), _) => text.len() as u64,
                (_, Some(MediaBytes::Stored(reference))) => self.stored_wire_bytes(Some(reference)),
                (_, Some(MediaBytes::Inline(data))) => data.len() as u64,
                _ => 0,
            })
            .sum()
    }
}

impl ImageIdentities for MediaLowering {
    /// The images of a message: its content parts, and for an assistant message the native
    /// blocks it replays (`assistantBlocks`, `providerReplay.items`).
    fn images(&self, message: &AgentMessage) -> Vec<ImageDescriptor> {
        let plain = |identity: String| ImageDescriptor { identity, width: None, height: None, detail: "auto".to_owned(), stored_size: None };
        let mut out: Vec<ImageDescriptor> = Vec::new();
        if let Content::Parts(parts) = &message.message.content {
            for part in parts.iter().filter(|part| !self.is_omitted_image(part)) {
                match part {
                    // The size its tool reported, as `part` prices it: the two readings of one image agree.
                    ContentPart::Image(ImageSource::Base64 { data, mime_type, width, height }) => out.push(ImageDescriptor {
                        width: width.map(f64::from).filter(|w| *w > 0.0),
                        height: height.map(f64::from).filter(|h| *h > 0.0),
                        ..plain(image_identity("inline", data, &clean_image_mime(mime_type)))
                    }),
                    ContentPart::Image(ImageSource::Url(url)) => out.push(plain(image_identity("url", url, ""))),
                    ContentPart::Image(ImageSource::FileId(id)) => out.push(plain(image_identity("file-id", id, ""))),
                    _ => {
                        if let Some(reference) = is_image_ref(part) {
                            let mime = match part {
                                ContentPart::File { mime_type, .. } => mime_type.as_str(),
                                _ => "",
                            };
                            let f = self.stored_facts(reference).unwrap_or_default();
                            out.push(ImageDescriptor {
                                identity: image_identity("attachment-ref", reference, mime),
                                width: f.width.filter(|w| *w > 0.0),
                                height: f.height.filter(|h| *h > 0.0),
                                detail: "auto".to_owned(),
                                stored_size: f.drawn,
                            });
                        }
                    }
                }
            }
        }
        if message.role() == Role::Assistant {
            let blocks = message.message.assistant_blocks.iter().chain(message.message.replay_for(&self.provider).map(|r| &r.items));
            for value in blocks {
                match value {
                    Value::Array(items) => out.extend(items.iter().filter_map(json_image_descriptor)),
                    other => out.extend(json_image_descriptor(other)),
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Docs;
    #[async_trait]
    impl DocumentText for Docs {
        async fn office_text(&self, _: &ThreadId, filename: &str, _: &str) -> Result<Option<String>, ExtError> {
            Ok((filename != "broken.docx").then(|| "EXTRACTED".to_owned()))
        }
        async fn pdf_text(&self, _: &ThreadId, data: &str) -> Result<String, ExtError> {
            Ok(if data == b64("%PDF-1.4 torn") { PDF_UNREADABLE_TEXT.to_owned() } else { "PDFTEXT".to_owned() })
        }
        async fn pdf_counts(&self, _: &ThreadId, data: &str) -> Result<PdfIntake, ExtError> {
            use mixdog_core_api::domain::ext::PdfCounts;
            Ok(match data {
                "unreadable" => PdfIntake::Rejected("Invalid PDF structure.".to_owned()),
                "long" => PdfIntake::Counts(PdfCounts { page_count: 101, text_pages: 100, text_chars: 9 }),
                _ => PdfIntake::Counts(PdfCounts { page_count: 3, text_pages: 2, text_chars: 4_001 }),
            })
        }
    }

    struct Store(Vec<(&'static str, Vec<u8>)>);
    #[async_trait]
    impl AttachmentReader for Store {
        async fn read(&self, reference: &str) -> Result<Vec<u8>, ReadError> {
            match reference {
                "flaky" => Err(ReadError::Other("EBUSY".into())),
                _ => self.0.iter().find(|(r, _)| *r == reference).map(|(_, b)| b.clone()).ok_or(ReadError::Permanent),
            }
        }
    }

    struct Facts;
    #[async_trait]
    impl AttachmentFacts for Facts {
        async fn facts(&self, reference: &str) -> Option<StoredFacts> {
            match reference {
                "scan" => Some(StoredFacts { size_bytes: 5_000_000, page_count: Some(37), text_chars: None, ..Default::default() }),
                "typed" => Some(StoredFacts { size_bytes: 90_000, page_count: Some(3), text_chars: Some(4_001), ..Default::default() }),
                "shot" => Some(StoredFacts { size_bytes: 300, width: Some(100.0), height: Some(50.0), ..Default::default() }),
                "full" => Some(StoredFacts { size_bytes: 300, drawn: Some((2_576.0, 1_449.0)), full: true, ..Default::default() }),
                "capture" => Some(StoredFacts { size_bytes: 300, drawn: Some((1_400.0, 500.0)), ..Default::default() }),
                _ => None,
            }
        }

        /// The read tool's short PDF counts 3 pages and 4 001 characters of text layer; any other payload is not counted.
        async fn inline_pdf_facts(&self, _: &str, data: &str) -> Option<StoredFacts> {
            (data == b64("%PDF-1.7 read")).then(|| StoredFacts {
                size_bytes: 13,
                page_count: Some(3),
                text_pages: Some(2),
                text_chars: Some(4_001),
                ..Default::default()
            })
        }
    }

    /// An inline image is priced by the size its tool reported (`imageDescriptorAllowance`), the flat allowance when it reported none.
    #[test]
    fn an_inline_image_is_priced_by_its_reported_size() {
        let l = lowering(false);
        let image = |width, height| ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/jpeg".into(), width, height });
        assert_eq!(l.part(&image(Some(50), Some(30))).tokens, 2);
        assert_eq!(l.part(&image(Some(1280), Some(720))).tokens, 1_229);
        assert_eq!(l.part(&image(None, None)).tokens, 1_568);
    }

    /// A stored image is priced by the size its header states. The size is no part of its signature: a session on record was signed
    /// without it.
    #[tokio::test]
    async fn a_stored_image_is_priced_by_the_size_in_its_header() {
        let l = lowering(false);
        let mut message = AgentMessage::user("");
        let capture = reference("capture", "image/png", None);
        message.message.content = Content::Parts(vec![capture.clone()]);
        l.prepare(std::slice::from_ref(&message)).await.unwrap();
        assert_eq!(l.part(&capture).tokens, 934);
        let full = reference("full", "image/png", None);
        l.prepare(&[AgentMessage::user_content(Content::Parts(vec![full.clone()]))]).await.unwrap();
        assert_eq!(l.part(&full).tokens, 4_977);
        let images = l.images(&message);
        assert_eq!(images.iter().map(|i| (i.width, i.height, i.stored_size)).collect::<Vec<_>>(), vec![(None, None, Some((1_400.0, 500.0)))]);
    }

    /// A route that reads no image is sent the omission text for each: what is counted is that text, and again the image once
    /// the session stands on a route that reads it.
    #[tokio::test]
    async fn an_image_a_route_does_not_read_counts_as_the_text_sent_for_it() {
        struct OnlySighted;
        #[async_trait]
        impl crate::media_route::RouteImages for OnlySighted {
            async fn takes_images(&self, _: &str, model: &str) -> bool {
                model == "sighted"
            }
        }
        let route = Arc::new(MediaRoute::new("p", "blind", Arc::new(OnlySighted)));
        let l = lowering(false).with_route(route.clone());
        let inline = ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/png".into(), width: None, height: None });
        let mut message = AgentMessage::user("");
        message.message.content = Content::Parts(vec![inline.clone(), reference("shot", "image/png", None)]);
        let counted = |l: &MediaLowering| {
            let Content::Parts(parts) = &message.message.content else { unreachable!() };
            let content = &message.message.content;
            (parts.iter().map(|part| l.part(part).tokens).sum::<u64>(), l.count(content, true), l.bytes(content, true), l.images(&message).len())
        };
        l.prepare(std::slice::from_ref(&message)).await.unwrap();
        assert_eq!(counted(&l), (0, 0, 0, 0));
        assert_eq!(l.part(&inline).text, OMITTED_IMAGE);
        route.changed("p", "sighted");
        l.prepare(std::slice::from_ref(&message)).await.unwrap();
        assert_eq!(counted(&l), (1_568 + 7, 2, 404, 2));
    }

    #[tokio::test]
    async fn a_pdf_counts_as_its_pages_where_the_provider_counts_those() {
        struct ByPages(bool);
        #[async_trait]
        impl crate::media_route::RouteImages for ByPages {
            async fn takes_images(&self, _: &str, _: &str) -> bool {
                true
            }
            async fn media_rules(&self, _: &str, _: &str) -> crate::media_route::MediaRules {
                crate::media_route::MediaRules { counts_pdf_pages: self.0, ..Default::default() }
            }
        }
        let inline = ContentPart::File {
            source: BinarySource::Base64(b64("%PDF-1.7 read")),
            mime_type: "application/pdf".into(),
            filename: Some("read.pdf".into()),
            text: None,
        };
        let mut message = AgentMessage::user("");
        let parts =
            vec![reference("scan", "application/pdf", None), reference("unknown", "application/pdf", None), inline, reference("shot", "image/png", None)];
        message.message.content = Content::Parts(parts);
        for (by_pages, count) in [(true, 37 + 1 + 3 + 1), (false, 4)] {
            let route = Arc::new(MediaRoute::new("p", "m", Arc::new(ByPages(by_pages))));
            let l = lowering(false).with_route(route);
            l.prepare(std::slice::from_ref(&message)).await.unwrap();
            assert_eq!((l.count(&message.message.content, true), l.count(&message.message.content, false)), (count, 1));
        }
    }

    /// The image's descriptor carries the same size, so a message never lists an image at more than the message is priced at.
    #[test]
    fn an_inline_images_descriptor_carries_its_reported_size() {
        let l = lowering(false);
        let sized = ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/jpeg".into(), width: Some(50), height: Some(30) });
        let mut message = AgentMessage::user("");
        message.message.content = Content::Parts(vec![sized]);
        let images = l.images(&message);
        assert_eq!(images.iter().map(|i| (i.width, i.height)).collect::<Vec<_>>(), vec![(Some(50.0), Some(30.0))]);
    }

    fn lowering(no_documents: bool) -> MediaLowering {
        let store = Store(vec![("doc", b"hello".to_vec()), ("pdf", b"%PDF-1.4 body".to_vec()), ("office", b"PK".to_vec())]);
        MediaLowering::new(ThreadId::from("t".to_owned()), Arc::new(Docs), Arc::new(store), Arc::new(Facts), no_documents, ProviderId::from("anthropic"))
    }

    fn b64(text: &str) -> String {
        STANDARD.encode(text)
    }

    fn file(data: &str, mime: &str, filename: Option<&str>) -> ContentPart {
        ContentPart::File { source: BinarySource::Base64(b64(data)), mime_type: mime.into(), filename: filename.map(str::to_owned), text: None }
    }

    fn reference(r: &str, mime: &str, filename: Option<&str>) -> ContentPart {
        ContentPart::File { source: BinarySource::AttachmentRef(r.into()), mime_type: mime.into(), filename: filename.map(str::to_owned), text: None }
    }

    /// A document whose text the model does not get is told with its name and the reason; one that was read is not.
    #[tokio::test]
    async fn a_document_that_could_not_be_read_is_noted_with_its_reason_and_a_read_one_is_not() {
        let l = lowering(false);
        let documents = vec![
            file("%PDF-1.4 torn", "application/pdf", Some("torn.pdf")),
            file("PK", DOCX, Some("broken.docx")),
            file("old", "application/msword", Some("old.doc")),
            reference("nowhere", "application/pdf", Some("lost.pdf")),
            file("%PDF-1.4 fine", "application/pdf", Some("fine.pdf")),
            file("PK", DOCX, Some("fine.docx")),
            file("plain", "text/plain", Some("notes.txt")),
            file("zip", "application/zip", Some("all.zip")),
        ];
        let send = || vec![Message::new(Role::User, Content::Parts(documents.clone()))];
        let support = MediaSupport::documents(false, None);
        for _ in 0..2 {
            l.prepare_for_route(send(), support).await.unwrap();
        }
        let unread = l.take_unread();
        let told: Vec<(&str, &str)> = unread.iter().map(|file| (file.name.as_str(), file.reason)).collect();
        assert_eq!(told, [("torn.pdf", "unreadable"), ("broken.docx", "unreadable"), ("old.doc", "conversion"), ("lost.pdf", "missing")]);
        assert!(unread[2].detail.contains("document engine"), "{}", unread[2].detail);
        assert!(l.take_unread().is_empty(), "handed over once");
    }

    /// A clip is no document: it stays a file part for the provider boundary, on a route of any kind.
    #[tokio::test]
    async fn an_audio_file_is_never_lowered_to_text() {
        let clip = file("sound", "audio/mpeg", Some("a.mp3"));
        for no_documents in [false, true] {
            let l = lowering(no_documents);
            let send = || vec![Message::new(Role::User, Content::Parts(vec![clip.clone()]))];
            let routed = l.prepare_for_route(send(), MediaSupport::documents(false, Some(!no_documents))).await.unwrap();
            assert_eq!(routed, send());
            assert_eq!(l.prepare_pdf_text(send()).await.unwrap(), send());
        }
    }

    /// A stored clip is read once, for what it is, and goes on as its reference: the provider boundary reads what it sends.
    #[tokio::test]
    async fn a_stored_clip_is_not_read_again_to_build_a_request() {
        struct Counted(std::sync::atomic::AtomicUsize);
        #[async_trait]
        impl AttachmentReader for Counted {
            async fn read(&self, _: &str) -> Result<Vec<u8>, ReadError> {
                self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok(b"ID3 sound".to_vec())
            }
        }
        let store = Arc::new(Counted(Default::default()));
        let clip = reference("read-once", "audio/mpeg", Some("a.mp3"));
        let send = || vec![Message::new(Role::User, Content::Parts(vec![clip.clone()]))];
        for _ in 0..3 {
            let l = MediaLowering::new(ThreadId::from("t".to_owned()), Arc::new(Docs), store.clone(), Arc::new(Facts), false, ProviderId::from("gemini"));
            assert_eq!(l.prepare_for_route(send(), MediaSupport::documents(true, None)).await.unwrap(), send());
            assert_eq!(l.prepare_pdf_text(send()).await.unwrap(), send());
            assert_eq!(l.text_form(&clip).unwrap(), None);
        }
        assert_eq!(store.0.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    /// Audio and video count by their length at the model's rate, a stored clip once it was read; a gone one as its stand-in.
    #[tokio::test]
    async fn a_clip_is_priced_by_its_length() {
        let mut wav = b"RIFF\x2c\x03\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x08\0\0\0\x08\0\0\0\x01\0\x08\0data\x20\x03\0\0".to_vec();
        wav.resize(44 + 800, 128);
        let store = Store(vec![("clip", wav)]);
        let l = MediaLowering::new(ThreadId::from("t".to_owned()), Arc::new(Docs), Arc::new(store), Arc::new(Facts), false, ProviderId::from("gemini"))
            .with_model("gemini-4-pro");
        let clip = reference("clip", "audio/wav", Some("a.wav"));
        let gone = reference("no-clip", "audio/wav", Some("b.wav"));
        let mut message = AgentMessage::user("");
        message.message.content = Content::Parts(vec![clip.clone(), gone.clone()]);
        l.prepare(&[message]).await.unwrap();
        assert_eq!((l.part(&clip).tokens, l.part(&clip).text), (2_500, String::new()), "100 seconds at 25 tokens");
        assert_eq!((l.part(&gone).tokens, l.part(&gone).text.as_str()), (0, "[attachment unavailable: b.wav]"));
    }

    #[tokio::test]
    async fn stored_media_is_priced_from_the_recorded_facts() {
        let l = lowering(false);
        // The meters read the memo: the messages that carry the references prime it.
        let message = |r: &str, mime: &str| {
            let mut m = AgentMessage::user("x");
            m.message.content = Content::Parts(vec![reference(r, mime, None)]);
            m
        };
        l.prepare(&[message("scan", "application/pdf"), message("typed", "application/pdf"), message("shot", "image/png"), message("unknown", "image/png")])
            .await
            .unwrap();
        let content = |p: ContentPart| Content::Parts(vec![p]);
        // 37 pages, no text layer measured: 2 500 a page; 3 pages with 4 001 chars: 3*1568 + 2001.
        assert_eq!(l.part(&reference("scan", "application/pdf", None)).tokens, 92_500);
        assert_eq!(l.part(&reference("typed", "application/pdf", None)).tokens, 3 * 1_568 + 2_001);
        assert_eq!(l.part(&reference("shot", "image/png", None)).tokens, 7);
        assert_eq!(l.part(&reference("unknown", "image/png", None)).tokens, 1_568);
        assert_eq!(l.bytes(&content(reference("shot", "image/png", None)), true), 400);
        assert_eq!(l.bytes(&content(reference("scan", "application/pdf", None)), false), 0);
        assert_eq!(l.count(&content(reference("scan", "application/pdf", None)), true), 1);
        assert_eq!(pdf_allowance(5_000_000, Some(500), None, true), 300_000);
        assert_eq!(pdf_allowance(5_000_000, Some(500), None, false), 65_536);
        // A provider that takes PDFs as text: the native meter overstates the scan by what the extraction budget cuts, a small one by nothing, an image never.
        assert_eq!(l.text_pdf_discount(&reference("scan", "application/pdf", None)), 92_500 - 65_536);
        assert_eq!(l.text_pdf_discount(&reference("typed", "application/pdf", None)), 0);
        assert_eq!(l.text_pdf_discount(&reference("shot", "image/png", None)), 0);
    }

    /// The largest request a route takes is priced whole, and none of its pictures is kept in memory for it.
    #[tokio::test]
    async fn every_picture_of_a_full_request_keeps_its_size() {
        struct All;
        #[async_trait]
        impl AttachmentFacts for All {
            async fn facts(&self, _: &str) -> Option<StoredFacts> {
                Some(StoredFacts { size_bytes: 300, width: Some(100.0), height: Some(50.0), ..Default::default() })
            }
        }
        #[async_trait]
        impl AttachmentReader for All {
            async fn read(&self, _: &str) -> Result<Vec<u8>, ReadError> {
                Ok(vec![0; 300])
            }
        }
        let l = MediaLowering::new(ThreadId::from("t".to_owned()), Arc::new(Docs), Arc::new(All), Arc::new(All), false, ProviderId::from("openai"));
        let content = Content::Parts((0..1_500).map(|n| reference(&format!("shot-{n}"), "image/png", None)).collect());
        l.prepare(&[AgentMessage::user_content(content.clone())]).await.unwrap();
        let sent = vec![Message::new(Role::User, content.clone())];
        assert_eq!(l.prepare_for_route(sent.clone(), MediaSupport::documents(true, None)).await.unwrap(), sent);
        assert_eq!(l.bytes(&content, true), 1_500 * 400);
        let Content::Parts(parts) = &content else { unreachable!() };
        assert!(parts.iter().all(|part| l.part(part).tokens == 7));
        assert!(!l.memo().resolved.values().any(|kept| matches!(kept, Resolved::Bytes(_))));
    }

    /// An inline PDF (the read tool's document) is priced with its payload's page and text-layer counts once the meter
    /// is prepared, as `pdfDescriptor` prices Node's part with the counts the read recorded on it; before that, or when
    /// nothing counts the payload, by its size.
    #[tokio::test]
    async fn an_inline_pdf_is_priced_from_its_counts() {
        let l = lowering(false);
        let (read, other) = (file("%PDF-1.7 read", "application/pdf", None), file("%PDF-1.7 other", "application/pdf", None));
        assert_eq!(l.part(&read).tokens, 1_500);
        l.prepare(&[AgentMessage::new(Message::new(Role::Tool, Content::Parts(vec![read.clone(), other.clone()])))]).await.unwrap();
        // 3 pages with 4 001 chars: 3*1568 + 2001; the payload nothing counts keeps the size floor.
        assert_eq!(l.part(&read).tokens, 3 * 1_568 + 2_001);
        assert_eq!(l.part(&other).tokens, 1_500);
    }

    #[tokio::test]
    async fn preparing_replaces_pdfs_and_warms_office_and_stored_files() {
        let l = lowering(false);
        let office = reference("office", "application/vnd.openxmlformats-officedocument.wordprocessingml.document", Some("a.docx"));
        let messages = vec![Message::new(
            Role::User,
            Content::Parts(vec![reference("pdf", "application/pdf", Some("p.pdf")), office.clone(), reference("doc", "text/plain", Some("d.txt"))]),
        )];
        // Cold: nothing read yet.
        assert!(l.text_form(&office).is_err());
        let prepared = l.prepare_pdf_text(messages).await.unwrap();
        let Content::Parts(parts) = &prepared[0].content else { panic!("parts") };
        assert_eq!(parts[0], ContentPart::Text("--- p.pdf (application/pdf, 13 bytes) ---\nPDFTEXT".into(), None));
        assert_eq!(parts[1], office, "an Office file keeps its part unless the route takes no documents");
        assert_eq!(
            l.text_form(&office).unwrap().unwrap(),
            "--- a.docx (application/vnd.openxmlformats-officedocument.wordprocessingml.document, 2 bytes) ---\nEXTRACTED"
        );
        assert_eq!(l.text_form(&reference("doc", "text/plain", Some("d.txt"))).unwrap().unwrap(), "--- d.txt (text/plain, 5 bytes) ---\nhello");
    }

    #[tokio::test]
    async fn an_unreadable_container_keeps_the_description_and_a_gone_blob_its_placeholder() {
        let l = lowering(true);
        let broken = ContentPart::File {
            source: BinarySource::Base64(b64("PK")),
            mime_type: "application/octet-stream".into(),
            filename: Some("broken.docx".into()),
            text: None,
        };
        let gone = reference("missing", "application/pdf", Some("C:\\x\\old.pdf"));
        let messages = vec![Message::new(Role::User, Content::Parts(vec![broken, gone]))];
        let prepared = l.prepare_pdf_text(messages).await.unwrap();
        let Content::Parts(parts) = &prepared[0].content else { panic!("parts") };
        assert_eq!(
            parts[0],
            ContentPart::Text(
                "[file not sent inline: broken.docx (application/octet-stream, 2 bytes) — this type has no inline form; open it from disk with read]".into(),
                None
            )
        );
        // A blob that is permanently gone is left alone by the prepare step and lowers to its placeholder.
        assert!(matches!(parts[1], ContentPart::File { .. }));
        assert_eq!(l.text_form(&parts[1]).unwrap().unwrap(), "[attachment unavailable: old.pdf]");
    }

    #[tokio::test]
    async fn a_transient_read_error_surfaces_and_nothing_is_remembered() {
        let l = lowering(false);
        let messages = vec![Message::new(Role::User, Content::Parts(vec![reference("flaky", "application/pdf", None)]))];
        let error = l.prepare_pdf_text(messages).await.unwrap_err();
        assert_eq!(error.message, "EBUSY");
        assert!(l.text_form(&reference("flaky", "application/pdf", None)).is_err());
    }

    #[tokio::test]
    async fn pdf_intake_prices_with_the_counts_and_refuses_as_node_does() {
        let thread = ThreadId::from("t".to_owned());
        let docs = Docs;
        let ok = pdf_intake_facts(&docs, &thread, "pdf", 90_000).await.unwrap();
        assert_eq!((ok.page_count, ok.text_pages, ok.text_chars, ok.size_bytes), (Some(3), Some(2), Some(4_001), 90_000));
        let refused = |code, message: &str| PdfRefusal { code: Some(code), message: message.into() };
        let large = pdf_intake_facts(&docs, &thread, "pdf", 20 * 1024 * 1024 + 1).await.unwrap_err();
        assert_eq!(large, refused("media-pdf-size", "PDF exceeds the 20 MiB input limit"));
        // No page count refuses a PDF: a long one goes by its path.
        assert_eq!(pdf_intake_facts(&docs, &thread, "long", 1).await.unwrap().page_count, Some(101));
        let unreadable = pdf_intake_facts(&docs, &thread, "unreadable", 1).await.unwrap_err();
        assert_eq!(unreadable, refused("media-pdf-unreadable", "Invalid PDF structure."));
    }

    #[test]
    fn only_the_routes_providers_envelope_is_scanned() {
        use mixdog_core_api::domain::provider::ProviderReplay;
        let l = lowering(false);
        let block = |url: &str| serde_json::json!([{ "type": "image", "source": { "type": "url", "url": url } }]);
        let mut m = AgentMessage::assistant("x", Vec::new());
        m.message.push_replay(ProviderReplay { owner: ProviderId::from("openai"), items: block("http://x/other.png") });
        m.message.push_replay(ProviderReplay { owner: ProviderId::from("anthropic"), items: block("http://x/own.png") });
        let got: Vec<String> = l.images(&m).into_iter().map(|d| d.identity).collect();
        let mut own = AgentMessage::assistant("x", Vec::new());
        own.message.push_replay(ProviderReplay { owner: ProviderId::from("anthropic"), items: block("http://x/own.png") });
        let want: Vec<String> = l.images(&own).into_iter().map(|d| d.identity).collect();
        assert_eq!(got, want);
        assert_eq!(got.len(), 1);
    }

    // ---- legacy Office attachments (`packageLegacyOfficePart`, `attachments/store.mjs`) ----

    const DOCX: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

    /// A document host whose conversion answers as scripted and records what it was asked; `gate` holds every conversion
    /// until all the parties have started theirs.
    struct LegacyDocs {
        answer: Result<mixdog_core_api::domain::ext::LegacyPackage, ExtError>,
        asked: std::sync::Mutex<Vec<(String, String, String)>>,
        gate: Option<Arc<tokio::sync::Barrier>>,
    }
    impl LegacyDocs {
        fn answering(answer: Result<mixdog_core_api::domain::ext::LegacyPackage, ExtError>) -> Arc<Self> {
            Arc::new(Self { answer, asked: std::sync::Mutex::default(), gate: None })
        }
        fn package() -> Result<mixdog_core_api::domain::ext::LegacyPackage, ExtError> {
            Ok(mixdog_core_api::domain::ext::LegacyPackage { data_base64: b64("PK"), filename: "old.docx".into() })
        }
    }
    #[async_trait]
    impl DocumentText for LegacyDocs {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            Ok(Some("EXTRACTED".to_owned()))
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            unreachable!("no PDF")
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            unreachable!("no PDF")
        }
        async fn legacy_office(&self, thread: &ThreadId, filename: &str, kind: &str, _: &str) -> Result<mixdog_core_api::domain::ext::LegacyPackage, ExtError> {
            self.asked.lock().unwrap().push((format!("{thread:?}"), filename.to_owned(), kind.to_owned()));
            if let Some(gate) = &self.gate {
                gate.wait().await;
            }
            self.answer.clone()
        }
    }

    /// A host with no document engine: the trait's own answer to a conversion.
    struct NoEngine;
    #[async_trait]
    impl DocumentText for NoEngine {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            unreachable!("nothing was converted")
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            unreachable!("no PDF")
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            unreachable!("no PDF")
        }
    }

    fn legacy_lowering(docs: Arc<dyn DocumentText>, thread: &str, no_documents: bool) -> MediaLowering {
        let ole = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 1, 2, 3];
        let store = Store(vec![("old", ole.to_vec()), ("plain", b"PK".to_vec())]);
        MediaLowering::new(ThreadId::from(thread.to_owned()), docs, Arc::new(store), Arc::new(Facts), no_documents, ProviderId::from("anthropic"))
    }

    async fn lowered(l: &MediaLowering, part: ContentPart) -> ContentPart {
        let prepared = l.prepare_pdf_text(vec![Message::new(Role::User, Content::Parts(vec![part]))]).await.unwrap();
        let Content::Parts(mut parts) = prepared.into_iter().next().unwrap().content else { panic!("parts") };
        parts.remove(0)
    }

    /// With the engine, a `.doc` attachment is the package LibreOffice saved it as: its text reads like any `.docx`, a route
    /// that takes documents is handed the package itself, and the stored attachment's own part is untouched.
    #[tokio::test]
    async fn a_legacy_attachment_with_the_engine_is_lowered_as_its_package() {
        let docs = LegacyDocs::answering(LegacyDocs::package());
        let original = reference("old", "application/msword", Some("old.doc"));
        let text = lowered(&legacy_lowering(docs.clone(), "t", true), original.clone()).await;
        assert_eq!(text, ContentPart::Text(format!("--- old.docx ({DOCX}, 2 bytes) ---\nEXTRACTED"), None));
        let part = lowered(&legacy_lowering(docs.clone(), "t", false), original.clone()).await;
        assert_eq!(part, ContentPart::File { source: BinarySource::Base64(b64("PK")), mime_type: DOCX.into(), filename: Some("old.docx".into()), text: None });
        // The meters and the later attempts of the turn read the same conversion, asked of the host once.
        let l = legacy_lowering(docs.clone(), "t", true);
        lowered(&l, original.clone()).await;
        lowered(&l, original.clone()).await;
        assert_eq!(l.text_form(&original).unwrap().unwrap(), format!("--- old.docx ({DOCX}, 2 bytes) ---\nEXTRACTED"));
        assert_eq!(docs.asked.lock().unwrap().len(), 3, "once per lowering (a lowering is one turn), never per attempt of it");
        assert_eq!(docs.asked.lock().unwrap()[0].1, "old.doc");
        assert_eq!(docs.asked.lock().unwrap()[0].2, "docx");
    }

    /// An OLE file sent under an OOXML name converts too; a real package is never sent to the converter.
    /// The regression the package's identity guards: the lowered part is the package, derived from its bytes alone, and a text
    /// route still finds the extraction prepared for it, whether the original was a stored reference or an inline part.
    #[tokio::test]
    async fn a_converted_doc_on_a_text_route_yields_its_text() {
        let want = ContentPart::Text(format!("--- old.docx ({DOCX}, 2 bytes) ---\nEXTRACTED"), None);
        let docs = LegacyDocs::answering(LegacyDocs::package());
        let stored = lowered(&legacy_lowering(docs.clone(), "t", true), reference("old", "application/msword", Some("old.doc"))).await;
        assert_eq!(stored, want);
        let ole = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1, 1, 2, 3];
        let inline = ContentPart::File {
            source: BinarySource::Base64(STANDARD.encode(ole)),
            mime_type: "application/msword".into(),
            filename: Some("old.doc".into()),
            text: None,
        };
        let inline = lowered(&legacy_lowering(docs.clone(), "t", true), inline).await;
        assert_eq!(inline, want);
        // The route that takes documents gets the package, and a text-only route's own degrade step reads it the same way.
        let l = legacy_lowering(docs, "t", false);
        let package = lowered(&l, reference("old", "application/msword", Some("old.doc"))).await;
        assert_eq!(l.text_form(&package).unwrap(), Some(format!("--- old.docx ({DOCX}, 2 bytes) ---\nEXTRACTED")));
    }

    #[tokio::test]
    async fn a_renamed_ole_file_converts_and_a_real_package_does_not() {
        let docs = LegacyDocs::answering(LegacyDocs::package());
        let l = legacy_lowering(docs.clone(), "t", true);
        lowered(&l, reference("old", DOCX, Some("renamed.docx"))).await;
        assert_eq!(docs.asked.lock().unwrap().len(), 1);
        lowered(&l, reference("plain", DOCX, Some("real.docx"))).await;
        assert_eq!(docs.asked.lock().unwrap().len(), 1, "a package labelled as one is not converted");
    }

    /// A conversion that fails is the converter's message, never the binary note followed by a `read` refusal.
    #[tokio::test]
    async fn a_failed_conversion_is_the_converters_message() {
        let message = "LibreOffice produced no .docx from old.doc; the file may be damaged or password-protected.";
        let docs = LegacyDocs::answering(Err(ExtError::Failed { code: "failed".into(), message: message.into() }));
        let part = lowered(&legacy_lowering(docs, "t", false), reference("old", "application/msword", Some("old.doc"))).await;
        assert_eq!(part, ContentPart::Text(format!("--- old.doc ---\n{message}"), None));
    }

    /// A host whose document reader dies or never answers, and how often it was asked.
    struct LostDocs {
        dies: bool,
        asked: std::sync::atomic::AtomicUsize,
    }
    #[async_trait]
    impl DocumentText for LostDocs {
        async fn office_text(&self, _: &ThreadId, _: &str, _: &str) -> Result<Option<String>, ExtError> {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if self.dies {
                return Err(ExtError::HostExited { exit: mixdog_core_api::domain::ext::ExtExit::Code(1) });
            }
            std::future::pending().await
        }
        async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
            unreachable!("no PDF")
        }
        async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
            unreachable!("no PDF")
        }
    }

    /// The turn goes on with the words an unreadable document gets, and a retry neither waits nor kills a worker again.
    #[tokio::test(start_paused = true)]
    async fn a_document_that_hangs_or_kills_its_reader_does_not_end_the_turn() {
        for dies in [true, false] {
            let docs = Arc::new(LostDocs { dies, asked: std::sync::atomic::AtomicUsize::new(0) });
            let l = legacy_lowering(docs.clone(), "t", true);
            let started = tokio::time::Instant::now();
            let file = |name| reference("plain", "application/x-hwp", Some(name));
            let messages = vec![Message::new(Role::User, Content::Parts(vec![file("a.hwp"), file("b.hwp")]))];
            for _ in 0..2 {
                let prepared = l.prepare_pdf_text(messages.clone()).await.unwrap();
                let Content::Parts(parts) = &prepared[0].content else { panic!("parts") };
                for (part, name) in parts.iter().zip(["a.hwp", "b.hwp"]) {
                    let ContentPart::Text(text, _) = part else { panic!("text") };
                    assert!(text.starts_with(&format!("[file not sent inline: {name} (")), "{text}");
                }
            }
            assert_eq!(docs.asked.load(std::sync::atomic::Ordering::SeqCst), if dies { 2 } else { 1 }, "no file twice, and none past the bound");
            // One bound for both files, not one each.
            assert_eq!(started.elapsed(), Duration::from_millis(if dies { 0 } else { PDF_INTAKE_TIMEOUT_MS }));
        }
    }

    /// With no engine the model is told what is missing and how to go on.
    #[tokio::test]
    async fn a_legacy_attachment_without_the_engine_says_so() {
        let l = legacy_lowering(Arc::new(NoEngine), "t", false);
        let part = lowered(&l, reference("old", "application/msword", Some("old.doc"))).await;
        let ContentPart::Text(text, _) = part else { panic!("text") };
        assert!(text.starts_with("--- old.doc ---\nconverting a legacy Office file to .docx needs the document engine"), "{text}");
        assert!(!text.contains("[file not sent inline") && !text.contains("open it from disk with read"), "{text}");
    }

    /// A cancelled call or a dead host is the turn's error, and nothing is remembered for the next attempt.
    #[tokio::test]
    async fn a_cancelled_conversion_fails_the_turn_and_is_asked_again() {
        let docs = LegacyDocs::answering(Err(ExtError::Cancelled));
        let l = legacy_lowering(docs.clone(), "t", false);
        let messages = || vec![Message::new(Role::User, Content::Parts(vec![reference("old", "application/msword", Some("old.doc"))]))];
        assert!(l.prepare_pdf_text(messages()).await.is_err());
        assert!(l.prepare_pdf_text(messages()).await.is_err());
        assert_eq!(docs.asked.lock().unwrap().len(), 2);
    }

    /// The part a downloaded file of the `browser` tool renders as (`ToolPart::File` through `render_output`: the inline file part an
    /// attachment is, with its name) reaches the model as the file's text, and an Office file as its extraction: the one classifier.
    #[tokio::test]
    async fn a_downloaded_text_or_office_file_lowers_like_an_attachment() {
        let l = lowering(false);
        let csv = file("a,b", "text/csv", Some("a.csv"));
        assert_eq!(l.text_form(&csv).unwrap(), Some("--- a.csv (text/csv, 3 bytes) ---\na,b".to_owned()));
        let docx = file("PKdocx", DOCX, Some("a.docx"));
        // An Office file named by its extension under a generic label is Office too.
        let xlsx = file("PKxlsx", "application/octet-stream", Some("a.xlsx"));
        let prepared =
            l.prepare_for_route(vec![Message::new(Role::User, Content::Parts(vec![docx, xlsx]))], MediaSupport::documents(true, None)).await.unwrap();
        let Content::Parts(parts) = &prepared[0].content else { panic!("parts") };
        assert_eq!(parts[0], ContentPart::Text(format!("--- a.docx ({DOCX}, 6 bytes) ---\nEXTRACTED"), None));
        assert_eq!(parts[1], ContentPart::Text("--- a.xlsx (application/octet-stream, 6 bytes) ---\nEXTRACTED".to_owned(), None));
    }

    /// A Hangul document is the text of its extraction whatever it is called: one with a `.doc` name and label is no legacy
    /// Office file to convert.
    #[tokio::test]
    async fn a_hangul_document_lowers_to_its_text_under_any_label() {
        let mut hwp = vec![0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
        hwp.resize(512, 0);
        hwp.extend(b"HWP Document File");
        let stored = |name: &'static str, bytes: Vec<u8>, mime: &str| (name, bytes, mime.to_owned());
        let mut hwpx = b"PK\x03\x04".to_vec();
        hwpx.resize(30, 0);
        hwpx.extend(b"mimetypeapplication/hwp+zip");
        for (name, bytes, mime) in [
            stored("a.hwp", hwp.clone(), "application/haansofthwp"),
            stored("b.hwp", hwp.clone(), "application/octet-stream"),
            stored("c.doc", hwp, "application/msword"),
            stored("d.zip", hwpx, "application/zip"),
        ] {
            let docs = LegacyDocs::answering(LegacyDocs::package());
            let data = STANDARD.encode(bytes);
            let part = ContentPart::File { source: BinarySource::Base64(data), mime_type: mime, filename: Some(name.into()), text: None };
            let l = legacy_lowering(docs.clone(), "t", true);
            let ContentPart::Text(text, _) = lowered(&l, part).await else { panic!("{name} has no text form") };
            assert!(text.starts_with(&format!("--- {name} (application/")) && text.ends_with("---\nEXTRACTED"), "{text}");
            assert!(docs.asked.lock().unwrap().is_empty(), "{name} went to the legacy converter");
        }
    }

    /// Two sessions attaching at once: each conversion is its own call, so neither waits for the other (a gate that opens only
    /// when both are in flight would hold a serialised pair forever).
    #[tokio::test]
    async fn two_sessions_convert_at_once() {
        let gate = Arc::new(tokio::sync::Barrier::new(2));
        let docs = Arc::new(LegacyDocs { answer: LegacyDocs::package(), asked: std::sync::Mutex::default(), gate: Some(gate) });
        let part = reference("old", "application/msword", Some("old.doc"));
        let (a, b) = (legacy_lowering(docs.clone(), "a", true), legacy_lowering(docs.clone(), "b", true));
        let both = async { tokio::join!(lowered(&a, part.clone()), lowered(&b, part.clone())) };
        let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(5), both).await.expect("both conversions in flight together");
        assert_eq!(first, second);
        assert_eq!(docs.asked.lock().unwrap().len(), 2);
    }
}
