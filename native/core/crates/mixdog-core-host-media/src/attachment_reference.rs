//! Attachments sent by reference instead of inline (Node `attachments/attachment-reference.mjs`).
//!
//! A PDF or image the user attached already lives in the content-addressed store. When inlining
//! it would crowd the context window, the message carries a short text part instead: the file's
//! name, size, page count and text-layer status, and the path the model reads it from, so the
//! model pulls in only the pages the request needs. Compaction uses this for the attachments of
//! the latest message when they do not fit, and for every earlier message.
//!
//! Between compactions what was sent inline is not touched lightly: a provider's prompt cache
//! answers only an unchanged prefix, so taking out an old image is paid for with everything after
//! it. Old media goes, many at once, when a request would pass a hard limit, when reading it on
//! every request has cost more than that ([`ReferencedMedia::overread`]), or when the cache ran out.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use mixdog_agent::boundary::{CompactSettings, model_window_trigger_cap};
use mixdog_agent::compact::estimate::{MediaMeter, MessageMeter};
use mixdog_agent::compact::fresh::{AttachmentSeam, Preflight};
use mixdog_agent::compact::messages::request_start;
use mixdog_agent::compact::text_utils::StoredText;
use mixdog_agent::compact::triggers::{REQUEST_MEDIA_COMPACT_BYTES, REQUEST_MEDIA_COMPACT_COUNT, ToolMediaMeter};
use mixdog_agent::message::AgentMessage;
use mixdog_ai::service::model_proxy_inline::{AttachmentReader, ReadError};
use mixdog_core_api::domain::provider::{BinarySource, Content, ContentPart, DocumentSource, ImageSource, Role};
use mixdog_protocol::ProviderId;
use mixdog_protocol::message_class::user_text::attachment_text;

use super::media::{AttachmentFacts, FileKind, inline_file_kind};
use super::media_route::MediaRoute;

// Up to this many pages per read call: the cap the read tool enforces.
pub use mixdog_tools::fs::READ_PDF_MAX_PAGES_PER_CALL;

/// A payload written to the store.
#[derive(Clone, PartialEq, Debug)]
pub struct StoredFile {
    pub reference: String,
    pub size_bytes: u64,
}

/// The store's form of an image part: a reference with its picture type, no bytes and no text.
fn stored_image(reference: String, mime_type: &str) -> ContentPart {
    ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type: mime_type.to_owned(), filename: None, text: None }
}

/// `record.original`: the file as picked, behind a stored converted copy.
#[derive(Clone, PartialEq, Debug)]
pub struct OriginalFile {
    pub attachment_ref: String,
    pub mime_type: Option<String>,
}

/// A reference that names no blob: Node's `attachmentPath` throws a TypeError for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidReference;

/// The attachment store's files: where the bytes live and under what name.
#[async_trait]
pub trait AttachmentFiles: Send + Sync {
    /// `storeInlineImagePart` / `storeInlineDocumentPart`: writes an inline payload so it gets a
    /// path too; `None` when the store cannot take it.
    async fn store_inline(&self, base64: &str, mime_type: &str, filename: &str) -> Option<StoredFile>;
    /// The store's refusal text for a stored image it judged unusable (its verdict is permanent); `None` for any other
    /// reference. A refused image is referenced by the store, never carried inline and never turned into text.
    async fn refusal_of(&self, reference: &str) -> Option<String> {
        let _ = reference;
        None
    }
    /// `namedAttachmentFile`: the copy under the file's own name and extension, for a file
    /// chooser or an office tool.
    ///
    /// `original` is the file as it was picked, when the stored copy is a converted form of it
    /// (`record.original`).
    async fn named_file(&self, reference: &str, filename: &str, mime_type: &str, original: Option<&OriginalFile>) -> Result<String, ()>;
    /// `attachmentFilePath`: the bare blob path, the fallback when the named copy cannot be made.
    /// A reference that names no blob is an error, as it is a throw in Node.
    fn blob_path(&self, reference: &str) -> Result<String, InvalidReference>;
    /// Whether `path` was found to be where the file `reference` names was picked, whatever it holds by now.
    async fn is_origin(&self, reference: &str, path: &str) -> bool {
        let _ = (reference, path);
        false
    }
    /// Remembers that the file `reference` names was picked at `path`, which held its bytes.
    async fn note_origin(&self, reference: &str, path: &str) {
        let _ = (reference, path);
    }
}

/// `sizeLabel`.
pub(crate) fn size_label(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    if bytes as f64 >= MB {
        format!("{:.1} MB", bytes as f64 / MB)
    } else if bytes >= 1024 {
        format!("{} KB", ((bytes as f64 / 1024.0).round() as u64).max(1))
    } else {
        format!("{bytes} bytes")
    }
}

/// `quotedName`.
pub(crate) fn quoted_name(name: &str, fallback: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base.chars().filter(|c| !matches!(c, '"' | '\r' | '\n')).collect();
    let base = mixdog_js::js_trim(&cleaned);
    format!("\"{}\"", if base.is_empty() { fallback } else { base })
}

/// `textLayerLabel`: how much of a PDF reads as text, in words the model can act on.
fn text_layer_label(pages: u64, text_pages: Option<u64>) -> String {
    match text_pages {
        Some(with_text) if pages > 0 => {
            if with_text == 0 {
                "no text layer (scanned pages)".to_owned()
            } else if with_text >= pages {
                "text layer on every page".to_owned()
            } else {
                format!("text layer on {with_text} of {pages} pages; the rest are scanned")
            }
        }
        _ => "text layer not checked".to_owned(),
    }
}

pub(crate) struct Info {
    pub filename: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub page_count: u64,
    pub text_pages: Option<u64>,
}

/// The text that stands for a file the model reads from `path`: what it is, where it is, how to read it.
pub(crate) fn kept_on_disk(head: &str, path: &str, how: &str) -> String {
    format!("[{head}\nPath: {path}\n{how}]")
}

/// `pdfReferenceText`: what a PDF is and how to read it, for [`kept_on_disk`].
pub(crate) fn pdf_words(info: &Info) -> (String, String) {
    let plural = if info.page_count == 1 { "" } else { "s" };
    let pages = if info.page_count > 0 { format!("{} page{plural}, ", info.page_count) } else { String::new() };
    (
        format!(
            "Attachment kept on disk, not inlined: {} (PDF, {pages}{}, {})",
            quoted_name(&info.filename, "document.pdf"),
            text_layer_label(info.page_count, info.text_pages),
            size_label(info.size_bytes)
        ),
        format!(
            "Read only what the request needs: read this path with pages, e.g. pages=\"1-5\" (up to {READ_PDF_MAX_PAGES_PER_CALL} pages per call). Pages with a text layer come back as text; scanned pages come back as page images, or as OCR text when the model is text-only."
        ),
    )
}

fn pdf_reference_text(info: &Info, path: &str) -> String {
    let (head, how) = pdf_words(info);
    kept_on_disk(&head, path, &how)
}

/// `imageReferenceText`.
fn image_reference_text(info: &Info, path: &str) -> String {
    let mime = if info.mime_type.is_empty() { "image" } else { info.mime_type.as_str() };
    [
        format!("[Image kept on disk, not inlined: {} ({mime}, {})", quoted_name(&info.filename, "image"), size_label(info.size_bytes)),
        format!("Path: {path}"),
        "View it with read on this path when the request needs it.]".to_owned(),
    ]
    .join("\n")
}

fn is_image_mime(mime: &str) -> bool {
    mixdog_js::js_trim(mime).to_lowercase().starts_with("image/")
}

fn mime_or_pdf(mime: &str) -> String {
    let m = mixdog_js::js_trim(mime).to_lowercase();
    if m.is_empty() { "application/pdf".to_owned() } else { m }
}

/// `isReferencableMediaPart`.
pub fn is_referencable(part: &ContentPart) -> bool {
    match part {
        ContentPart::Image(ImageSource::Base64 { .. }) => true,
        ContentPart::Image(_) | ContentPart::Text(_, _) => false,
        ContentPart::Document { source, .. } => matches!(source, DocumentSource::Base64 { .. }),
        ContentPart::File { source, mime_type, filename, text: None } => match source {
            BinarySource::AttachmentRef(_) => {
                is_image_mime(mime_type) || inline_file_kind(&mime_or_pdf(mime_type), "", filename.as_deref().unwrap_or("")) == FileKind::Pdf
            }
            BinarySource::Base64(data) => inline_file_kind(&mime_or_pdf(mime_type), data, filename.as_deref().unwrap_or("")) == FileKind::Pdf,
        },
        ContentPart::File { .. } => false,
    }
}

/// `ATTACHMENT_INLINE_SHARE`: the attachments of one message may take at most this share of the model window inline.
const ATTACHMENT_INLINE_SHARE: f64 = 0.25;
/// The newest messages with attachments that stay inline while older ones are taken out for what reading them costs.
const LATEST_KEPT: usize = 8;
/// About what the text standing for one attachment costs.
const REFERENCE_TOKENS: u64 = 80;
/// How often the taken-out tokens have been read from the cache for each token written anew behind them. Written at 1.25
/// times the input price instead of read at 0.1, a token costs what 11.5 reads of one do (19 at the double price of a cache
/// of an hour). Four times the first is asked for: nothing tells how much longer the conversation goes on, so a rebuild at
/// its very end loses at most a quarter of what the reads had cost, while waiting for it gives up little of what is saved
/// (`attachment_spend_tests`).
const READS_PER_REBUILT_TOKEN: u64 = 46;
/// `PDF_TEXT_MAX_BYTES / 4`: what a PDF costs at most when it lowers to text.
const PDF_TEXT_MAX_TOKENS: u64 = 256 * 1024 / 4;

fn is_image_part(part: &ContentPart) -> bool {
    match part {
        ContentPart::Image(_) => true,
        ContentPart::File { mime_type, .. } => is_image_mime(mime_type),
        _ => false,
    }
}

/// How a request is priced against the window of a session that never compacts on its own: nothing else makes room there.
struct UncompactedWindow {
    reserve_tokens: u64,
    token_calibration: f64,
}

/// Which of `messages` the user attached their media to for the request in progress, steering messages included.
fn attached_now(messages: &[AgentMessage]) -> impl Fn(usize) -> bool {
    let start = messages.len().checked_sub(1).and_then(|last| request_start(messages, last));
    move |index| start.is_some_and(|start| index >= start) && messages[index].role() == Role::User
}

/// What messages add to a request of each hard limit; `tokens` only where no compaction keeps them within the window.
#[derive(Clone, Copy)]
struct Load {
    bytes: u64,
    count: u64,
    tokens: u64,
}

impl Load {
    /// This load with one message's share of it replaced.
    fn replacing(self, before: Self, after: Self) -> Self {
        let swap = |whole: u64, before: u64, after: u64| whole.saturating_sub(before) + after;
        Self {
            bytes: swap(self.bytes, before.bytes, after.bytes),
            count: swap(self.count, before.count, after.count),
            tokens: swap(self.tokens, before.tokens, after.tokens),
        }
    }
}

/// The compaction seam over the attachment store.
pub struct ReferencedMedia {
    files: Arc<dyn AttachmentFiles>,
    facts: Arc<dyn AttachmentFacts>,
    meter: Arc<dyn MediaMeter>,
    /// The same media as the wire carries it.
    wire: Arc<dyn ToolMediaMeter>,
    window: Option<UncompactedWindow>,
    /// Where the messages go, and whether it takes PDFs natively.
    route: Option<(Arc<MediaRoute>, bool)>,
    /// The next request writes the conversation anew whatever is in it.
    lapsed: AtomicBool,
    /// The store's bytes, for the summarizer's stored text attachments.
    reader: Option<Arc<dyn AttachmentReader>>,
}

impl ReferencedMedia {
    pub fn new<M: MediaMeter + ToolMediaMeter + 'static>(files: Arc<dyn AttachmentFiles>, facts: Arc<dyn AttachmentFacts>, media: Arc<M>) -> Self {
        Self { files, facts, meter: media.clone(), wire: media, window: None, route: None, lapsed: AtomicBool::new(false), reader: None }
    }

    pub fn with_route(self, route: Arc<MediaRoute>, native_pdf: bool) -> Self {
        Self { route: Some((route, native_pdf)), ..self }
    }

    /// The session's own settings: with automatic compaction off, the request is also kept within the window.
    pub fn with_settings(self, settings: &CompactSettings) -> Self {
        let window = (!settings.auto).then_some(UncompactedWindow {
            reserve_tokens: settings.request_reserve_tokens,
            token_calibration: if settings.token_calibration > 0.0 { settings.token_calibration } else { 1.0 },
        });
        Self { window, ..self }
    }

    /// The provider let the cache of the session's last request run out: nothing is lost by taking the old attachments out
    /// of the next one.
    pub fn with_lapsed_cache(self, lapsed: bool) -> Self {
        Self { lapsed: AtomicBool::new(lapsed), ..self }
    }

    /// The session moved to another route in the middle of its turn.
    pub fn route_changed(&self, provider: &str, model: &str) {
        if let Some((route, _)) = &self.route {
            route.changed(provider, model);
        }
    }

    /// The route refused a request of `messages` for its size: media of that many bytes is over its limit from here on.
    /// `false`, and nothing learned, when the messages carry none that can be taken out.
    pub fn refused_for_size(&self, messages: &[AgentMessage]) -> bool {
        let Some((route, native_pdf)) = &self.route else { return false };
        let attached_now = attached_now(messages);
        if !messages.iter().enumerate().any(|(index, m)| !attached_now(index) && self.inline_tokens(m, *native_pdf) > 0) {
            return false;
        }
        route.refuse(messages.iter().map(|m| self.wire.bytes(&m.message.content, *native_pdf)).sum());
        true
    }

    pub fn with_reader(self, reader: Arc<dyn AttachmentReader>) -> Self {
        Self { reader: Some(reader), ..self }
    }

    /// `mediaPartToReference`: the reference text part standing for one media part, or `None` when
    /// the part cannot travel by reference (a URL image, a non-PDF file, a store failure).
    pub async fn reference_part(&self, part: &ContentPart) -> Option<ContentPart> {
        self.reference_part_with(part, None).await
    }

    /// `messageAttachmentTokens`: what a user message's own referencable media cost inline.
    fn inline_tokens(&self, message: &AgentMessage, native_pdf: bool) -> u64 {
        let Content::Parts(parts) = &message.message.content else { return 0 };
        parts
            .iter()
            .filter(|p| is_referencable(p))
            .map(|p| {
                let tokens = self.meter.part(p).tokens;
                if native_pdf || is_image_part(p) { tokens } else { tokens.min(PDF_TEXT_MAX_TOKENS) }
            })
            .sum()
    }

    /// Carries the media of `messages[index]` by reference; `false` when none of it can be.
    async fn reference_at(&self, messages: &mut [AgentMessage], index: usize) -> bool {
        let rewritten = self.reference_media(&messages[index]).await;
        let changed = rewritten != messages[index];
        messages[index] = rewritten;
        changed
    }

    fn replay_owner(&self) -> ProviderId {
        self.route.as_ref().map_or_else(|| ProviderId::from(""), |(route, _)| route.provider())
    }

    /// The media bytes a request of the session's route is refused at, as far as it is known.
    fn bytes_limit(&self) -> u64 {
        self.route.as_ref().and_then(|(route, _)| route.refused_bytes()).map_or(REQUEST_MEDIA_COMPACT_BYTES, |refused| refused.min(REQUEST_MEDIA_COMPACT_BYTES))
    }

    /// The messages of `carriers` (index and inline tokens, oldest first) whose attachments have been read from the cache so
    /// often that this alone cost more than writing anew what follows the first of them. Each reply after a message is a
    /// request that read it, so the transcript itself tells, and an answer once given stands: taken-out attachments are text
    /// from then on, and the kept ones start behind a shorter suffix. The newest stay, and those of the request in progress.
    /// With the cache `lapsed` nothing has to be paid for.
    fn overread(&self, messages: &[AgentMessage], carriers: &[(usize, u64)], lapsed: bool) -> Vec<usize> {
        let attached_now = attached_now(messages);
        let old: Vec<(usize, u64)> = carriers[..carriers.len().saturating_sub(LATEST_KEPT)]
            .iter()
            .map(|(index, tokens)| (*index, tokens.saturating_sub(REFERENCE_TOKENS)))
            .filter(|(index, saved)| *saved > 0 && !attached_now(*index))
            .collect();
        if lapsed {
            return old.into_iter().map(|(index, _)| index).collect();
        }
        let Some((oldest, _)) = old.first().copied() else { return Vec::new() };
        // Every old attachment's reads, whatever is behind it.
        let (mut most, mut after) = (0, 0);
        let mut waiting = old.iter().rev().peekable();
        for index in (oldest..messages.len()).rev() {
            after += u64::from(messages[index].role() == Role::Assistant);
            if let Some((_, saved)) = waiting.next_if(|(at, _)| *at == index) {
                most += saved * after;
            }
        }
        let owner = self.replay_owner();
        let meter = MessageMeter { media: &*self.meter, replay_owner: &owner };
        let (mut read, mut rebuilt, mut after) = (0, 0, 0);
        // The start that gains most, over what its rebuild costs.
        let mut best: Option<(u64, usize)> = None;
        let mut waiting = old.iter().rev().peekable();
        for index in (oldest..messages.len()).rev() {
            rebuilt += meter.message(&messages[index]);
            after += u64::from(messages[index].role() == Role::Assistant);
            if let Some((_, saved)) = waiting.next_if(|(at, _)| *at == index) {
                rebuilt = rebuilt.saturating_sub(*saved);
                read += saved * after;
                if let Some(gain) = read.checked_sub(rebuilt * READS_PER_REBUILT_TOKEN).filter(|gain| best.is_none_or(|(most, _)| *gain >= most)) {
                    best = Some((gain, index));
                }
            }
            // Nothing older can pay for what is behind it already.
            if rebuilt * READS_PER_REBUILT_TOKEN > most {
                break;
            }
        }
        best.map_or_else(Vec::new, |(_, first)| old.iter().map(|(index, _)| *index).filter(|index| *index >= first).collect())
    }

    fn load(&self, messages: &[AgentMessage], native_pdf: bool) -> Load {
        let content = || messages.iter().map(|m| &m.message.content);
        Load {
            bytes: content().map(|c| self.wire.bytes(c, native_pdf)).sum(),
            count: content().map(|c| self.wire.count(c, native_pdf)).sum(),
            tokens: self.window.as_ref().map_or(0, |_| {
                let owner = self.replay_owner();
                let meter = MessageMeter { media: &*self.meter, replay_owner: &owner };
                let discount = if native_pdf { 0 } else { meter.text_pdf_discount(messages) };
                meter.messages(messages).saturating_sub(discount)
            }),
        }
    }

    /// Whether the request passes `free` below the most tokens it may take of `context_window`.
    fn fills_window(&self, load: Load, context_window: u64, free: u64) -> bool {
        self.window.as_ref().filter(|_| context_window > 0).is_some_and(|w| {
            let used = ((load.tokens + w.reserve_tokens) as f64 * w.token_calibration).round() as u64;
            used >= model_window_trigger_cap(context_window).saturating_sub(free)
        })
    }

    /// The request would be refused, or leave the answer no room.
    fn is_over(&self, load: Load, context_window: u64) -> bool {
        load.bytes >= self.bytes_limit() || load.count > REQUEST_MEDIA_COMPACT_COUNT || self.fills_window(load, context_window, 0)
    }

    /// Enough is free that the next turns' media passes no limit again: half of what a request takes, a quarter of the window.
    fn has_room(&self, load: Load, context_window: u64) -> bool {
        load.bytes <= self.bytes_limit() / 2 && load.count <= REQUEST_MEDIA_COMPACT_COUNT / 2 && !self.fills_window(load, context_window, context_window / 4)
    }

    /// `carriesTextlessScan`: a stored PDF with no text layer lowers to empty text for a provider
    /// that reads PDFs as text, so inline it says nothing.
    async fn carries_textless_scan(&self, message: &AgentMessage, native_pdf: bool) -> bool {
        let Content::Parts(parts) = &message.message.content else { return false };
        if native_pdf {
            return false;
        }
        for part in parts.iter().filter(|p| is_referencable(p) && !is_image_part(p)) {
            if let ContentPart::File { source: BinarySource::AttachmentRef(r), .. } = part
                && let Some(facts) = self.facts.facts(r).await
                && facts.page_count.unwrap_or(0) > 0
                && facts.text_pages == Some(0)
            {
                return true;
            }
        }
        false
    }

    /// [`Self::reference_part`] with the message's own attachment record of the part (its name as
    /// picked and its original), which Node matches by `attachmentRef`.
    pub async fn reference_part_with(&self, part: &ContentPart, record: Option<&AttachedFile>) -> Option<ContentPart> {
        if !is_referencable(part) {
            return None;
        }
        // The stored form: (reference, size, mime, filename, is_image).
        let (reference, size, mime, filename, image) = match part {
            ContentPart::Image(ImageSource::Base64 { data, mime_type, .. }) => {
                let stored = self.files.store_inline(data, mime_type, "").await?;
                if self.files.refusal_of(&stored.reference).await.is_some() {
                    return Some(stored_image(stored.reference, mime_type));
                }
                (stored.reference, stored.size_bytes, mime_type.clone(), String::new(), true)
            }
            ContentPart::File { source: BinarySource::AttachmentRef(r), mime_type, .. }
                if is_image_mime(mime_type) && self.files.refusal_of(r).await.is_some() =>
            {
                // Already the store's own form of a refused picture: the part stays exactly as it is, for a send to name.
                return None;
            }
            ContentPart::File { source: BinarySource::AttachmentRef(r), mime_type, filename, .. } => {
                let size = self.facts.facts(r).await.map_or(0, |f| f.size_bytes);
                let image = is_image_mime(mime_type);
                (r.clone(), size, mime_type.clone(), filename.clone().unwrap_or_default(), image)
            }
            ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, .. } => {
                let name = filename.clone().unwrap_or_default();
                let stored = self.files.store_inline(data, &mime_or_pdf(mime_type), &name).await?;
                (stored.reference, stored.size_bytes, mime_or_pdf(mime_type), name, false)
            }
            ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, title } => {
                let name = title.clone().unwrap_or_default();
                let stored = self.files.store_inline(data, &mime_or_pdf(media_type), &name).await?;
                (stored.reference, stored.size_bytes, mime_or_pdf(media_type), name, false)
            }
            _ => return None,
        };
        // A file reaches here as a PDF only: the stored mime decides, never the bytes.
        if !image && inline_file_kind(&mime, "", "") != FileKind::Pdf {
            return None;
        }
        let facts = self.facts.facts(&reference).await.unwrap_or_default();
        let mime_type = if mime.is_empty() { if image { "image/png".to_owned() } else { "application/pdf".to_owned() } } else { mime };
        let filename = if filename.is_empty() { record.map(|r| r.name.clone()).unwrap_or_default() } else { filename };
        let info = Info {
            filename,
            mime_type: mime_type.clone(),
            size_bytes: if size > 0 { size } else { facts.size_bytes },
            page_count: if image { 0 } else { facts.page_count.unwrap_or(0) },
            text_pages: if image { None } else { facts.text_pages },
        };
        // The named copy is the file the model hands to a file chooser or an office tool; the bare
        // blob path is only the fallback when the copy cannot be made.
        // A reference that names no blob cannot travel by reference at all.
        let path = match self.files.named_file(&reference, &info.filename, &mime_type, record.and_then(|r| r.original.as_ref())).await {
            Ok(path) => path,
            Err(()) => self.files.blob_path(&reference).ok()?,
        };
        Some(ContentPart::Text(
            if image { image_reference_text(&info, &path) } else { pdf_reference_text(&info, &path) },
            Some(reference_meta(&reference, image, &info)),
        ))
    }
}

fn reference_meta(reference: &str, image: bool, info: &Info) -> serde_json::Map<String, serde_json::Value> {
    let mut meta = serde_json::Map::new();
    meta.insert("attachmentRef".into(), serde_json::Value::String(reference.to_owned()));
    meta.insert("kind".into(), serde_json::Value::String(if image { "image" } else { "pdf" }.to_owned()));
    meta.insert("filename".into(), serde_json::Value::String(info.filename.clone()));
    meta.insert("mimeType".into(), serde_json::Value::String(info.mime_type.clone()));
    meta.insert("sizeBytes".into(), serde_json::Value::from(info.size_bytes));
    if info.page_count > 0 {
        meta.insert("pageCount".into(), serde_json::Value::from(info.page_count));
    }
    if let Some(pages) = info.text_pages {
        meta.insert("textPages".into(), serde_json::Value::from(pages));
    }
    meta
}

#[async_trait]
impl AttachmentSeam for ReferencedMedia {
    async fn stored_text(&self, part: &ContentPart) -> Result<Option<StoredText>, String> {
        let ContentPart::File { source: BinarySource::AttachmentRef(reference), filename, text: Some(text), .. } = part else {
            return Ok(None);
        };
        let Some(reader) = &self.reader else { return Ok(None) };
        match reader.read(reference).await {
            Ok(bytes) => Ok(Some(StoredText::Text(attachment_text(&String::from_utf8_lossy(&bytes), text.kind.as_deref(), filename.as_deref())))),
            Err(ReadError::Permanent) => Ok(Some(StoredText::Gone)),
            Err(ReadError::Other(message)) => Err(message),
        }
    }

    /// `referenceMessageMedia`: a user message with every referencable media part of its own
    /// content replaced by its reference text (other roles and tool results stay as they are).
    async fn reference_media(&self, message: &AgentMessage) -> AgentMessage {
        // The message's own attachment records name each file as picked.
        let records = attached_records(message);
        let Content::Parts(parts) = &message.message.content else { return message.clone() };
        let mut changed = false;
        let mut next: Vec<ContentPart> = Vec::with_capacity(parts.len());
        for part in parts {
            let record = records.iter().find(|r| matches!(part, ContentPart::File { source: BinarySource::AttachmentRef(a), .. } if *a == r.attachment_ref));
            match self.reference_part_with(part, record).await {
                Some(reference) => {
                    changed = true;
                    next.push(reference);
                }
                None => next.push(part.clone()),
            }
        }
        if !changed {
            return message.clone();
        }
        let mut out = message.clone();
        out.message.content = Content::Parts(next);
        out
    }

    /// `messageHasReferencableMedia`.
    fn has_referencable_media(&self, message: &AgentMessage) -> bool {
        matches!(&message.message.content, Content::Parts(parts) if parts.iter().any(is_referencable))
    }

    async fn preflight(&self, messages: &[AgentMessage], context_window: u64, native_pdf: bool) -> Option<Preflight> {
        let lapsed = self.lapsed.swap(false, Ordering::Relaxed);
        let budget = (context_window as f64 * ATTACHMENT_INLINE_SHARE).floor() as u64;
        let mut next = messages.to_vec();
        // (index, inline tokens) of each message carrying attachments, oldest first.
        let mut carriers: Vec<(usize, u64)> = next.iter().enumerate().map(|(i, m)| (i, self.inline_tokens(m, native_pdf))).filter(|c| c.1 > 0).collect();
        if carriers.is_empty() {
            return None;
        }
        let inline_tokens_before = carriers.iter().map(|c| c.1).sum();
        let mut referenced = 0;
        // Judged by the message alone: decided before it is first sent, and the same on every later request.
        for (index, tokens) in &mut carriers {
            if ((budget > 0 && *tokens > budget) || self.carries_textless_scan(&next[*index], native_pdf).await) && self.reference_at(&mut next, *index).await {
                *tokens = self.inline_tokens(&next[*index], native_pdf);
                referenced += 1;
            }
        }
        carriers.retain(|c| c.1 > 0);
        for index in self.overread(&next, &carriers, lapsed) {
            referenced += usize::from(self.reference_at(&mut next, index).await);
        }
        carriers.retain(|c| self.has_referencable_media(&next[c.0]));
        let mut load = self.load(&next, native_pdf);
        if self.is_over(load, context_window) {
            let latest = carriers.last().map(|c| c.0);
            let attached_now = attached_now(messages);
            carriers.retain(|c| !attached_now(c.0));
            for (index, _) in carriers {
                if self.has_room(load, context_window) || (Some(index) == latest && !self.is_over(load, context_window)) {
                    break;
                }
                let before = self.load(&next[index..=index], native_pdf);
                if self.reference_at(&mut next, index).await {
                    load = load.replacing(before, self.load(&next[index..=index], native_pdf));
                    referenced += 1;
                }
            }
        }
        (referenced > 0).then_some(Preflight { messages: next, referenced_messages: referenced, inline_tokens_before, budget_tokens: budget })
    }
    /// `messageAttachmentBreakdown(message).tokens`: the image and document allowances.
    fn attachment_tokens(&self, message: &AgentMessage) -> u64 {
        match &message.message.content {
            Content::Parts(parts) => parts.iter().filter(|p| !matches!(p, ContentPart::Text(_, _))).map(|p| self.meter.part(p).tokens).sum(),
            Content::Text(_) => 0,
        }
    }
}

/// One attachment of a submission, as `attachmentsForIntake` lists it.
#[derive(Clone, PartialEq, Debug)]
pub struct AttachedFile {
    pub attachment_ref: String,
    pub name: String,
    pub mime_type: String,
    pub size_bytes: u64,
    pub original: Option<OriginalFile>,
}

/// `message.meta.transcript.attachments`.
fn attached_records(message: &AgentMessage) -> Vec<AttachedFile> {
    let list = message.stored.as_ref().and_then(|row| row.get("meta")).and_then(|m| m.pointer("/transcript/attachments")).and_then(|a| a.as_array());
    list.into_iter()
        .flatten()
        .filter_map(|record| {
            let text = |key: &str| record.get(key).and_then(|v| v.as_str()).map(str::to_owned);
            Some(AttachedFile {
                attachment_ref: text("attachmentRef")?,
                name: text("name").unwrap_or_default(),
                mime_type: text("mimeType").unwrap_or_default(),
                size_bytes: record.get("size").and_then(|v| v.as_u64()).unwrap_or(0),
                original: record.get("original").and_then(|o| {
                    Some(OriginalFile {
                        attachment_ref: o.get("attachmentRef")?.as_str()?.to_owned(),
                        mime_type: o.get("mimeType").and_then(|m| m.as_str()).map(str::to_owned),
                    })
                }),
            })
        })
        .collect()
}

impl ReferencedMedia {
    /// `attachedFilesNote`: the text part naming where a submission's attached files live on this
    /// PC, each under its original name. `pasted` are the pasted texts, which are not files; a file
    /// whose named copy cannot be made is left out. `None` when nothing is left to name. The part's
    /// object is `{kind: "files", files: [...]}`, as Node stores it.
    pub async fn attached_files_note(&self, records: &[AttachedFile], pasted: &std::collections::HashSet<String>) -> Option<ContentPart> {
        let mut files = Vec::new();
        for record in records.iter().filter(|record| !pasted.contains(&record.attachment_ref)) {
            if let Ok(path) = self.files.named_file(&record.attachment_ref, &record.name, &record.mime_type, record.original.as_ref()).await {
                files.push((record.clone(), path));
            }
        }
        files_note(&files)
    }
}

/// The text part that names each file and its path on this PC, `None` for none.
pub(crate) fn files_note(files: &[(AttachedFile, String)]) -> Option<ContentPart> {
    use serde_json::json;
    if files.is_empty() {
        return None;
    }
    let lines: Vec<String> = files.iter().map(|(_, path)| format!("- {path}\n")).collect();
    let entries: Vec<serde_json::Value> = files
        .iter()
        .map(|(file, path)| json!({ "attachmentRef": file.attachment_ref, "name": file.name, "mimeType": file.mime_type, "sizeBytes": file.size_bytes, "path": path }))
        .collect();
    let mut meta = serde_json::Map::new();
    meta.insert("kind".into(), json!("files"));
    meta.insert("files".into(), json!(entries));
    Some(ContentPart::Text(format!("[Attached files on this PC:\n{}]", lines.concat()), Some(meta)))
}

#[cfg(test)]
mod refusal_tests {
    use std::sync::Arc;

    use async_trait::async_trait;
    use mixdog_agent::compact::estimate::{MediaMeter, PartMeter};
    use mixdog_agent::message::ToolKind;

    use super::*;
    use crate::media::StoredFacts;

    const REFUSED: &str = "aa";
    const FINE: &str = "bb";

    /// A store whose verdicts are fixed: the image "aa" is refused, every other one is usable.
    struct Files;
    #[async_trait]
    impl AttachmentFiles for Files {
        async fn store_inline(&self, base64: &str, _: &str, _: &str) -> Option<StoredFile> {
            Some(StoredFile { reference: if base64 == "refused" { REFUSED } else { FINE }.to_owned(), size_bytes: 3 })
        }
        async fn refusal_of(&self, reference: &str) -> Option<String> {
            (reference == REFUSED).then(|| "damaged".to_owned())
        }
        async fn named_file(&self, reference: &str, _: &str, _: &str, _: Option<&OriginalFile>) -> Result<String, ()> {
            Ok(format!("/files/{reference}"))
        }
        fn blob_path(&self, reference: &str) -> Result<String, InvalidReference> {
            Ok(format!("/blobs/{reference}"))
        }
    }

    struct Facts;
    #[async_trait]
    impl AttachmentFacts for Facts {
        async fn facts(&self, _: &str) -> Option<StoredFacts> {
            None
        }
    }

    struct Meter;
    impl MediaMeter for Meter {
        fn part(&self, _: &ContentPart) -> PartMeter {
            PartMeter { text: String::new(), tokens: 1_000 }
        }
    }
    impl ToolMediaMeter for Meter {
        fn bytes(&self, content: &Content, native_pdf: bool) -> u64 {
            self.count(content, native_pdf) * 100_000
        }
        fn count(&self, content: &Content, _: bool) -> u64 {
            let Content::Parts(parts) = content else { return 0 };
            parts.iter().filter(|part| is_image_part(part)).count() as u64
        }
    }

    struct Sees;
    #[async_trait]
    impl crate::media_route::RouteImages for Sees {
        async fn takes_images(&self, _: &str, _: &str) -> bool {
            true
        }
    }

    fn seam() -> ReferencedMedia {
        ReferencedMedia::new(Arc::new(Files), Arc::new(Facts), Arc::new(Meter))
    }

    fn inline(data: &str) -> ContentPart {
        ContentPart::Image(ImageSource::Base64 { data: data.into(), mime_type: "image/png".into(), width: None, height: None })
    }

    #[tokio::test]
    async fn a_refused_image_becomes_the_stores_reference_never_text_and_never_stays_inline() {
        let got = seam().reference_part(&inline("refused")).await.expect("replaced");
        assert_eq!(got, ContentPart::File { source: BinarySource::AttachmentRef(REFUSED.into()), mime_type: "image/png".into(), filename: None, text: None });
        assert!(matches!(seam().reference_part(&inline("fine")).await, Some(ContentPart::Text(..))), "a usable image is referenced by its path as before");
        // The store's own form of a refused picture is left exactly as it is (a send names it).
        assert_eq!(seam().reference_part(&got).await, None);
    }

    #[tokio::test]
    async fn every_role_is_referenced_and_a_tool_result_keeps_its_call() {
        for message in [AgentMessage::user("x"), AgentMessage::tool_text("c1", "x", ToolKind::Normal)] {
            let mut message = message;
            message.message.content = Content::Parts(vec![ContentPart::Text("see".into(), None), inline("fine"), inline("refused")]);
            let out = seam().reference_media(&message).await;
            let Content::Parts(parts) = &out.message.content else { panic!("parts") };
            assert_eq!(parts.len(), 3, "no part is dropped or merged");
            assert!(matches!(&parts[1], ContentPart::Text(..)));
            assert!(matches!(&parts[2], ContentPart::File { source: BinarySource::AttachmentRef(r), .. } if r == REFUSED));
            assert_eq!(out.tool_call_id(), message.tool_call_id());
        }
    }

    fn screenshots(count: usize) -> Vec<AgentMessage> {
        (0..count)
            .map(|_| {
                let mut message = AgentMessage::tool_text("c1", "x", ToolKind::Normal);
                message.message.content = Content::Parts(vec![inline("fine")]);
                message
            })
            .collect()
    }

    fn inline_count(messages: &[AgentMessage]) -> usize {
        messages.iter().filter(|m| seam().has_referencable_media(m)).count()
    }

    /// A window of 400,000 tokens and images of 1,000 tokens and 100 KB each, unless the test says otherwise.
    const WINDOW: u64 = 400_000;

    fn uncompacted() -> ReferencedMedia {
        seam().with_settings(&CompactSettings { request_reserve_tokens: 20_000, token_calibration: 1.0, ..CompactSettings::default() })
    }

    #[tokio::test]
    async fn media_within_what_a_request_takes_stays_as_it_was_sent() {
        assert_eq!(seam().preflight(&screenshots(100), 200_000, true).await, None, "half the window in images is the compaction's to take out");
    }

    /// `count` captures, each answered, with `words` words of text in each answer.
    fn answered(count: usize, words: usize) -> Vec<AgentMessage> {
        screenshots(count).into_iter().flat_map(|shot| [shot, AgentMessage::assistant("word ".repeat(words), Vec::new())]).collect()
    }

    #[tokio::test]
    async fn captures_read_more_than_a_rebuild_costs_are_referenced_but_the_latest() {
        let got = seam().preflight(&answered(40, 10), 200_000, true).await.expect("their reads paid for it");
        assert_eq!(inline_count(&got.messages), LATEST_KEPT);
        assert_eq!(inline_count(&got.messages[..64]), 0);
        let mut later = got.messages;
        later.extend(answered(4, 10));
        assert_eq!(seam().preflight(&later, 200_000, true).await, None, "the next captures rewrite nothing");
    }

    #[tokio::test]
    async fn captures_in_front_of_much_text_stay_for_what_it_costs_to_write_anew() {
        assert_eq!(seam().preflight(&answered(38, 10_000), 1_000_000, true).await, None);
    }

    /// Behind much text there may be a later start that pays.
    #[tokio::test]
    async fn only_the_captures_behind_the_text_go_when_the_text_is_what_costs() {
        let mut messages = answered(4, 10);
        messages.push(AgentMessage::assistant("word ".repeat(300_000), Vec::new()));
        messages.extend(answered(40, 10));
        let got = seam().preflight(&messages, 1_000_000, true).await.expect("the later ones pay");
        assert_eq!(inline_count(&got.messages[..9]), 4, "in front of the text");
        assert_eq!(inline_count(&got.messages), 4 + LATEST_KEPT);
    }

    #[tokio::test]
    async fn what_the_request_in_progress_came_with_stays() {
        let mut messages = vec![AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("build this".into(), None), inline("fine")]))];
        messages.extend(answered(40, 10));
        let got = seam().preflight(&messages, 200_000, true).await.expect("the captures pay");
        assert_eq!(got.messages[0], messages[0]);
        messages.push(AgentMessage::user("and now this"));
        let got = seam().preflight(&messages, 200_000, true).await.expect("the captures pay");
        assert_eq!(inline_count(&got.messages[..1]), 0, "the picture of an earlier request goes with the others");
    }

    /// A route refused a request for its size: the next one of the session is made smaller, and none grows to that size again.
    #[tokio::test]
    async fn a_refused_size_is_the_sessions_limit_on_that_provider() {
        let refused: Arc<crate::media_route::RefusedSizes> = Arc::default();
        let on = |thread: &str, provider: &str| {
            let route = MediaRoute::new(mixdog_core_api::ids::ThreadId::from(thread.to_owned()), provider, "m", Arc::new(Sees)).remembering(refused.clone());
            seam().with_route(Arc::new(route), true)
        };
        let gateway = on("t", "gateway");
        assert_eq!(gateway.preflight(&screenshots(41), WINDOW, true).await, None);
        assert!(!gateway.refused_for_size(&[AgentMessage::user("text alone")]), "nothing to take out");
        assert!(gateway.refused_for_size(&screenshots(41)));
        let again = gateway.preflight(&screenshots(41), WINDOW, true).await.expect("smaller");
        assert_eq!(inline_count(&again.messages), 20, "down to half of what was refused");

        let next_turn = on("t", "gateway");
        assert_eq!(next_turn.preflight(&screenshots(40), WINDOW, true).await, None);
        assert!(next_turn.preflight(&screenshots(41), WINDOW, true).await.is_some(), "before it is refused again");
        assert_eq!(on("t", "anthropic").preflight(&screenshots(41), WINDOW, true).await, None, "another provider");
        assert_eq!(on("u", "gateway").preflight(&screenshots(41), WINDOW, true).await, None, "another session");
        next_turn.route_changed("anthropic", "m");
        assert_eq!(next_turn.preflight(&screenshots(41), WINDOW, true).await, None, "the turn moved to another provider");
    }

    #[tokio::test]
    async fn past_the_image_count_the_oldest_half_is_referenced_and_the_next_captures_rewrite_nothing() {
        let first = seam().preflight(&screenshots(101), WINDOW, true).await.expect("over the count");
        assert_eq!(inline_count(&first.messages[..51]), 0, "the oldest are referenced");
        assert_eq!(inline_count(&first.messages[51..]), 50, "the latest stay inline");

        let mut later = first.messages;
        later.extend(screenshots(50));
        assert_eq!(seam().preflight(&later, WINDOW, true).await, None, "fifty more captures leave the earlier messages as sent");
    }

    /// A route refuses a picture beside a text too large for it: taking the picture out is no answer, and its size no limit.
    #[tokio::test]
    async fn what_the_user_attached_to_the_request_in_progress_is_not_taken_out_for_its_size() {
        let refused: Arc<crate::media_route::RefusedSizes> = Arc::default();
        let seam = || {
            let route = MediaRoute::new(mixdog_core_api::ids::ThreadId::from("t".to_owned()), "gateway", "m", Arc::new(Sees)).remembering(refused.clone());
            seam().with_route(Arc::new(route), true)
        };
        let request =
            |shots: usize| AgentMessage::user_content(Content::Parts([vec![ContentPart::Text("fix this".into(), None)], vec![inline("fine"); shots]].concat()));
        let mut steer = request(1);
        steer.source = Some(mixdog_agent::message::Source::Steering);
        for messages in [vec![request(1)], vec![request(1), AgentMessage::assistant("I look", Vec::new()), steer.clone()]] {
            assert!(!seam().refused_for_size(&messages));
            assert_eq!(seam().preflight(&messages, WINDOW, true).await, None);
        }

        let mut messages = answered(3, 10);
        messages.extend([request(2), AgentMessage::assistant("I look", Vec::new()), steer]);
        assert_eq!(seam().preflight(&messages, WINDOW, true).await, None, "no limit was learned");
        assert!(seam().refused_for_size(&messages));
        let got = seam().preflight(&messages, WINDOW, true).await.expect("the older ones go");
        assert_eq!((inline_count(&got.messages[..6]), &got.messages[6..]), (0, &messages[6..]));
        assert_eq!(seam().preflight(&[request(101)], 1_000_000, true).await, None, "over the count by itself");
    }

    /// Writing the conversation anew is paid for already: once, for the request that does it.
    #[tokio::test]
    async fn a_lapsed_cache_lets_the_old_captures_go_whatever_is_behind_them() {
        let messages = answered(20, 10_000);
        assert_eq!(seam().preflight(&messages, 1_000_000, true).await, None);
        let seam = seam().with_lapsed_cache(true);
        let mut later = seam.preflight(&messages, 1_000_000, true).await.expect("nothing is lost").messages;
        assert_eq!((inline_count(&later), inline_count(&later[..24])), (LATEST_KEPT, 0));
        later.extend(answered(3, 10));
        assert_eq!(seam.preflight(&later, 1_000_000, true).await, None, "that request wrote the cache");
    }

    /// A user's images count with the tools': the provider counts the request.
    #[tokio::test]
    async fn the_images_a_person_sent_count_too() {
        let mut messages = screenshots(60);
        messages.splice(0..0, (0..41).map(|_| AgentMessage::user_content(Content::Parts(vec![inline("fine")]))));
        let got = seam().preflight(&messages, WINDOW, true).await.expect("over the count");
        assert_eq!(inline_count(&got.messages), 50);
    }

    #[tokio::test]
    async fn without_automatic_compaction_images_make_room_before_the_window_is_full() {
        let mut messages = vec![AgentMessage::user("word ".repeat(260_000))];
        messages.extend(screenshots(80));
        assert_eq!(seam().preflight(&messages, WINDOW, true).await, None, "a compaction comes at its trigger");
        let got = uncompacted().preflight(&messages, WINDOW, true).await.expect("nothing else makes room");
        let left = inline_count(&got.messages);
        assert!(left < 40, "{left}");
        assert_eq!(uncompacted().preflight(&got.messages, WINDOW, true).await, None);
        assert_eq!(uncompacted().preflight(&screenshots(100), WINDOW, true).await, None, "there is room for these");
    }

    #[tokio::test]
    async fn a_message_too_large_for_its_share_is_referenced_whatever_else_there_is_and_the_others_stay() {
        let mut messages = screenshots(3);
        messages[1].message.content = Content::Parts(vec![inline("fine"); 26]);
        let got = seam().preflight(&messages, 100_000, true).await.expect("26,000 tokens against 25,000");
        assert_eq!(got.referenced_messages, 1);
        assert!(!seam().has_referencable_media(&got.messages[1]));
        assert_eq!(got.messages[0], messages[0]);
        assert_eq!(got.messages[2], messages[2]);
    }

    #[tokio::test]
    async fn the_latest_attachment_stays_inline_when_it_fits() {
        let mut messages = screenshots(2);
        messages[1].message.content = Content::Parts(vec![inline("fine"); 100]);
        let got = seam().preflight(&messages, 1_000_000, true).await.expect("101 images");
        assert!(!seam().has_referencable_media(&got.messages[0]));
        assert!(seam().has_referencable_media(&got.messages[1]), "a hundred are taken");
    }
}
