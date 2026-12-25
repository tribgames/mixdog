//! The one rule for what an attached file is to the model: its content while that is small, else a short text that says
//! what the file is and the path of the store's own copy, which holds what was attached whatever became of the file since.
//! Either way a file picked on this PC names its original path: one the user's window on this PC gave and that held these
//! very bytes. What came from anywhere else is known by its stored copy alone. A session that may not read the copy is sent
//! the content, or told that the file is not readable there when its content has no inline form.
//!
//! The parts keep their stored attachment, so the transcript, a queued prompt, a hand-back and a fork carry the file as
//! before; only what the model is sent changes ([`mixdog_agent::message_row`] reads a part's `reference` in the content's
//! place). Placing a prompt again starts over from the parts.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_agent::message_row::part_row;
use mixdog_ai::service::model_proxy_inline::AttachmentReader;
use mixdog_core_api::domain::ext::DocumentText;
use mixdog_core_base::support::on_lane_wait;
use mixdog_ooxml_text::legacy::ooxml_mime_by_package;
use mixdog_protocol::{MAX_BLOB_BYTES, ThreadId};
use mixdog_rt::InteractiveIo;
use mixdog_rt::scoped::Scoped;
use mixdog_store::blobs::{digest_of, digest_of_reference};
use mixdog_tools::fs::{PDF_WHOLE_READ_MAX_PAGES, is_large_text};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::attachment_reference::{AttachedFile, AttachmentFiles, Info, files_note, kept_on_disk, pdf_words, quoted_name, size_label};
use super::media::{AttachmentFacts, FileKind, base64_byte_length, inline_file_kind, intake_bound, legacy_package_kind, sniffed_mime};

/// The size a page is taken to have in a PDF whose pages cannot be counted, so that its size alone still tells a long one.
const PDF_BYTES_PER_PAGE: u64 = 100 * 1024;

/// Whether a session reads a file with its own `read`, without asking anyone: `None` where it cannot be known yet, as before
/// the session is made or loaded, which is no refusal.
#[async_trait]
pub trait ReadAccess: Send + Sync {
    async fn may_read(&self, thread: &ThreadId, path: &str) -> Option<bool>;
}

pub struct AttachmentPlacement {
    pub files: Arc<dyn AttachmentFiles>,
    pub facts: Arc<dyn AttachmentFacts>,
    pub docs: Arc<dyn DocumentText>,
    pub reader: Arc<dyn AttachmentReader>,
    pub access: Arc<dyn ReadAccess>,
    pub interactive: InteractiveIo,
    /// The base a picked path is judged against: a share is admitted only where a session works on it.
    pub data_dir: PathBuf,
}

/// How an attachment reaches the model.
enum Fit {
    Inline,
    /// Inline as today, which gives the model no content: its path is all there is to work from.
    Unread,
    /// By path: what it is, how to read it, and the file to read when that is not the attached one but what it was
    /// converted to.
    Kept {
        head: String,
        how: String,
        converted: Option<AttachedFile>,
    },
    /// By path or not at all: its content has no inline form.
    PathOnly {
        head: String,
        how: String,
    },
}

/// Whether a file, by its label, name and base64, can only be read from disk: nothing of its content goes in a message.
pub fn no_inline_form(mime: &str, name: &str, data: &str) -> bool {
    let mime = sniffed_mime(mime, data);
    legacy_package_kind(&mime, name, data).is_none() && inline_file_kind(&mime, data, name) == FileKind::Binary
}

fn text_of(part: &Value, key: &str) -> String {
    part.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn is_files_note(part: &Value) -> bool {
    part.get("attachmentReference").is_some_and(|mark| !mark.is_null())
}

/// The stored file a part names, a pasted or attached text among them.
fn attached(part: &Value) -> Option<AttachedFile> {
    let kind = part.get("type").and_then(Value::as_str)?;
    let default_mime = match (kind, part.get("textKind").and_then(Value::as_str)) {
        ("image", _) => "image/png",
        ("file", _) => "application/pdf",
        ("text", Some("paste" | "file")) => "text/plain",
        _ => return None,
    };
    let reference = text_of(part, "attachmentRef");
    if reference.is_empty() {
        return None;
    }
    let mime = [text_of(part, "mimeType"), text_of(part, "mediaType"), default_mime.to_owned()].into_iter().find(|mime| !mime.is_empty())?;
    let size_bytes = part.get("sizeBytes").and_then(Value::as_u64).unwrap_or(0);
    Some(AttachedFile { attachment_ref: reference, name: text_of(part, "filename"), mime_type: mime, size_bytes, original: None })
}

fn kept_head(file: &AttachedFile, what: &str, size: u64) -> String {
    format!("Attachment kept on disk, not inlined: {} ({what}, {})", quoted_name(&file.name, "attachment"), size_label(size))
}

fn kept(file: &AttachedFile, what: &str, size: u64, how: &str) -> Fit {
    Fit::Kept { head: kept_head(file, what, size), how: how.to_owned(), converted: None }
}

/// What stands for a file the session can neither be sent nor read.
fn unreadable_here(file: &AttachedFile) -> String {
    format!(
        "[Attachment not readable here: {} ({}, {}). A file of this type can only be read from disk, which this session does not allow, so you have none of its content: tell the user so.]",
        quoted_name(&file.name, "attachment"),
        file.mime_type,
        size_label(file.size_bytes)
    )
}

/// What the path a kept file is read from is to the user's own file.
fn about_copy(origin: Option<&str>) -> String {
    match origin {
        Some(origin) => format!(
            "That path is a copy of the file as attached. The user's own file, which may have changed since, is {origin}: change that one, not the copy."
        ),
        None => "That path is a copy of the file as attached: save any change as another file.".to_owned(),
    }
}

/// The text of a file as the composer sends it: UTF-16 by its byte order mark, else UTF-8, with no mark.
fn decoded_text(bytes: &[u8]) -> String {
    let utf16 = |bytes: &[u8], unit: fn([u8; 2]) -> u16| -> String {
        char::decode_utf16(bytes.as_chunks::<2>().0.iter().map(|pair| unit(*pair))).map(|unit| unit.unwrap_or(char::REPLACEMENT_CHARACTER)).collect()
    };
    match bytes {
        [0xff, 0xfe, rest @ ..] => utf16(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => utf16(rest, u16::from_be_bytes),
        _ => String::from_utf8_lossy(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes)).into_owned(),
    }
}

impl AttachmentPlacement {
    /// `prompt` with each attached file placed: a large one given its `reference`, and a note naming where the others are.
    pub async fn place(&self, thread: &ThreadId, prompt: Value) -> Value {
        let Value::Array(parts) = prompt else { return prompt };
        let mut out = Vec::with_capacity(parts.len() + 1);
        let mut named: Vec<(AttachedFile, String)> = Vec::new();
        for mut part in parts {
            if is_files_note(&part) {
                continue;
            }
            let (given, picked) = part.as_object_mut().map_or((None, None), |fields| {
                fields.shift_remove("reference");
                (fields.shift_remove("sourcePath"), fields.shift_remove("originalRef"))
            });
            let Some(file) = attached(&part) else {
                out.push(part);
                continue;
            };
            let origin = match given.as_ref().and_then(Value::as_str) {
                Some(path) if self.is_origin(&file, path, picked.as_ref().and_then(Value::as_str), part["type"] == "text").await => Some(path.to_owned()),
                _ => None,
            };
            if let Some(origin) = &origin {
                part["sourcePath"] = json!(origin);
            }
            let by_path = |path: &str, head: &str, how: String| {
                let how = if part["textKind"] == "paste" { how } else { format!("{how}\n{}", about_copy(origin.as_deref())) };
                kept_on_disk(head, path, &how)
            };
            let reference = match self.fit(thread, &part, &file).await {
                Fit::Inline => None,
                Fit::Unread => {
                    named.extend(self.readable_copy(thread, &file).await.map(|path| (file.clone(), path)));
                    None
                }
                Fit::Kept { head, how, converted } => {
                    self.readable_copy(thread, converted.as_ref().unwrap_or(&file)).await.map(|path| by_path(&path, &head, how))
                }
                Fit::PathOnly { head, how } => Some(match self.readable_copy(thread, &file).await {
                    Some(path) => by_path(&path, &head, how),
                    None => unreadable_here(&file),
                }),
            };
            if let Some(reference) = reference {
                part["reference"] = json!(reference);
                out.push(part);
                continue;
            }
            named.extend(origin.map(|path| (file, path)));
            out.push(part);
        }
        out.extend(files_note(&named).as_ref().map(part_row));
        Value::Array(out)
    }

    /// Whether `path` is where `file` was picked: a file `read` opens (nothing is contacted for a path it refuses) that holds
    /// the attached bytes, those of the picture a smaller copy was made of (`picked`), or the text the composer read from it;
    /// or a path that did when the file was attached before.
    async fn is_origin(&self, file: &AttachedFile, path: &str, picked: Option<&str>, text: bool) -> bool {
        if self.files.is_origin(&file.attachment_ref, path).await {
            return true;
        }
        let known: Vec<_> = [Some(file.attachment_ref.as_str()), picked].into_iter().flatten().filter_map(digest_of_reference).collect();
        let (named, base) = (path.to_owned(), self.data_dir.clone());
        let held = on_lane_wait(self.interactive, &CancellationToken::new(), move |lane| {
            let full = Path::new(&named).is_absolute().then(|| mixdog_tools::fs::admit_read_path(&base, &named).ok()).flatten()?;
            let found = mixdog_statefile::metadata(lane, &full).ok().filter(|found| found.is_file() && found.len() <= MAX_BLOB_BYTES)?;
            let bytes = mixdog_statefile::read_range(lane, &full, 0, usize::try_from(found.len()).ok()?).ok()?;
            Some(known.contains(&digest_of(&bytes)) || (text && known.contains(&digest_of(decoded_text(&bytes).as_bytes()))))
        })
        .await;
        let held = matches!(held, Ok(Some(true)));
        if held {
            self.files.note_origin(&file.attachment_ref, path).await;
        }
        held
    }

    /// The stored copy of `file`, unless the session's `read` does not open it.
    async fn readable_copy(&self, thread: &ThreadId, file: &AttachedFile) -> Option<String> {
        let path = self.stored_copy(file).await?;
        (self.access.may_read(thread, &path).await != Some(false)).then_some(path)
    }

    /// Whether the session's `read` refuses a file of the store, asked before that file is in it.
    pub async fn refuses_stored(&self, thread: &ThreadId, bytes: &[u8]) -> bool {
        match self.files.blob_path(mixdog_store::blobs::hex(&digest_of(bytes))) {
            Ok(path) => self.access.may_read(thread, &path).await == Some(false),
            Err(_) => true,
        }
    }

    async fn stored_copy(&self, file: &AttachedFile) -> Option<String> {
        match self.files.named_file(&file.attachment_ref, &file.name, &file.mime_type, None).await {
            Ok(path) => Some(path),
            Err(()) => self.files.blob_path(&file.attachment_ref).ok(),
        }
    }

    async fn fit(&self, thread: &ThreadId, part: &Value, file: &AttachedFile) -> Fit {
        if part["type"] == "image" {
            return Fit::Inline;
        }
        if part["type"] == "text" {
            let Ok(bytes) = self.reader.read(&file.attachment_ref).await else { return Fit::Inline };
            return Self::text_fit(file, &bytes, part["textKind"] == "paste");
        }
        match inline_file_kind(&file.mime_type, "", &file.name) {
            FileKind::Audio | FileKind::Video => return Fit::Inline,
            FileKind::Pdf => return self.pdf_fit(file).await,
            FileKind::Text | FileKind::Office | FileKind::Binary => {}
        }
        let Ok(bytes) = self.reader.read(&file.attachment_ref).await else { return Fit::Inline };
        let data = STANDARD.encode(&bytes);
        let size = bytes.len() as u64;
        let mime = sniffed_mime(&file.mime_type, &data);
        if let Some(kind) = legacy_package_kind(&mime, &file.name, &data) {
            return self.legacy_fit(thread, file, kind, &data).await;
        }
        match inline_file_kind(&mime, &data, &file.name) {
            FileKind::Audio | FileKind::Video => Fit::Inline,
            FileKind::Pdf => self.pdf_fit(file).await,
            FileKind::Text => Self::text_fit(file, &bytes, false),
            FileKind::Office => self.office_fit(thread, file, "document", &data).await,
            FileKind::Binary => {
                Fit::PathOnly { head: kept_head(file, &file.mime_type, size), how: "This type has no inline form: work on it from this path.".to_owned() }
            }
        }
    }

    async fn office_fit(&self, thread: &ThreadId, file: &AttachedFile, what: &str, data: &str) -> Fit {
        match intake_bound().run(self.docs.office_text(thread, &file.name, data)).await {
            Scoped::Done(Ok(Some(text))) if !is_large_text(&text) => Fit::Inline,
            Scoped::Done(Ok(Some(_))) => kept(
                file,
                what,
                base64_byte_length(data),
                "read on this path gives its text up to the read limit; for one sheet, slide or section, or to change it, use the office tool when you have it.",
            ),
            _ => Fit::Unread,
        }
    }

    /// A legacy Office file, which `read` does not open: a large one is read from the package it converts to.
    async fn legacy_fit(&self, thread: &ThreadId, file: &AttachedFile, kind: &str, data: &str) -> Fit {
        let Scoped::Done(Ok(package)) = intake_bound().run(self.docs.legacy_office(thread, &file.name, kind, data)).await else { return Fit::Unread };
        let mime_type = ooxml_mime_by_package(kind).unwrap_or_default();
        let mut copy = AttachedFile { name: package.filename, mime_type: mime_type.to_owned(), ..file.clone() };
        let what = format!("document, converted from {}", quoted_name(&file.name, "attachment"));
        let Fit::Kept { head, how, .. } = self.office_fit(thread, &copy, &what, &package.data_base64).await else { return Fit::Inline };
        let Some(stored) = self.files.store_inline(&package.data_base64, mime_type, &copy.name).await else { return Fit::Inline };
        copy.attachment_ref = stored.reference;
        Fit::Kept { head, how, converted: Some(copy) }
    }

    fn text_fit(file: &AttachedFile, bytes: &[u8], pasted: bool) -> Fit {
        if !is_large_text(&String::from_utf8_lossy(bytes)) {
            return Fit::Inline;
        }
        let what = format!("text, {} lines", bytes.split(|byte| *byte == b'\n').count());
        if pasted {
            return Fit::Kept {
                head: format!("Text the user pasted here, kept on disk, not inlined ({what}, {})", size_label(bytes.len() as u64)),
                how: "It is part of the user's message: read this path in parts with offset and limit, or grep it when only some of it matters.".to_owned(),
                converted: None,
            };
        }
        kept(file, &what, bytes.len() as u64, "Read only what the request needs: grep this path, or read it in parts with offset and limit.")
    }

    async fn pdf_fit(&self, file: &AttachedFile) -> Fit {
        let facts = self.facts.facts(&file.attachment_ref).await.unwrap_or_default();
        let size_bytes = if facts.size_bytes > 0 { facts.size_bytes } else { file.size_bytes };
        if facts.page_count.unwrap_or_else(|| size_bytes.div_ceil(PDF_BYTES_PER_PAGE)) <= PDF_WHOLE_READ_MAX_PAGES {
            return Fit::Inline;
        }
        let (head, how) = pdf_words(&Info {
            filename: file.name.clone(),
            mime_type: file.mime_type.clone(),
            size_bytes,
            page_count: facts.page_count.unwrap_or(0),
            text_pages: facts.text_pages,
        });
        Fit::Kept { head, how, converted: None }
    }
}
