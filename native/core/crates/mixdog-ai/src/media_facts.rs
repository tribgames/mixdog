//! What an attached audio or video file is, how long it runs and what it costs in tokens. A file is probed once for as long as the
//! process remembers it, however many requests carry it.

use std::collections::HashMap;
use std::hash::DefaultHasher;
use std::hash::Hash as _;
use std::hash::Hasher as _;
use std::io::Cursor;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_protocol::media::MediaKind;
use mixdog_protocol::media::identify_media;
use mixdog_protocol::media::probe_media;

use crate::providers::file_text::FileKind;
use crate::providers::file_text::file_kind;
use crate::service::model_proxy_inline::AttachmentReader;
use crate::service::model_proxy_inline::ReadError;

/// Where a file's bytes are.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaBytes<'a> {
    Inline(&'a str),
    Stored(&'a str),
}

/// A content part that is an audio or video file, by its label, its name and the start of its bytes: the files the wire encoders
/// take for one.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MediaPart<'a> {
    pub kind: MediaKind,
    pub name: &'a str,
    pub mime: &'a str,
    pub bytes: MediaBytes<'a>,
}

impl<'a> MediaPart<'a> {
    pub fn of(part: &'a ContentPart) -> Option<Self> {
        let (name, mime, bytes) = match part {
            ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, text: None } => (filename, mime_type, MediaBytes::Inline(data)),
            ContentPart::File { source: BinarySource::AttachmentRef(reference), mime_type, filename, text: None } => {
                (filename, mime_type, MediaBytes::Stored(reference))
            }
            ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, title } => (title, media_type, MediaBytes::Inline(data)),
            _ => return None,
        };
        let head = if let MediaBytes::Inline(data) = bytes { data } else { "" };
        let kind = match file_kind(mime, head, name.as_deref()) {
            FileKind::Audio => MediaKind::Audio,
            FileKind::Video => MediaKind::Video,
            _ => return None,
        };
        Some(Self { kind, name: name.as_deref().unwrap_or(""), mime, bytes })
    }

    /// The file as a route's checks need it. Bytes that are no audio or video are `None`; a stored file nobody has read is known
    /// by its label and name alone.
    pub fn item(&self) -> Option<MediaItem> {
        match self.bytes {
            MediaBytes::Inline(data) => inline_item(self.mime, self.name, data),
            MediaBytes::Stored(reference) => remembered(&key(reference, self.mime, self.name)).unwrap_or_else(|| self.labelled()),
        }
    }

    /// Whether [`Self::item`] answers from the file's bytes.
    pub(crate) fn is_known(&self) -> bool {
        match self.bytes {
            MediaBytes::Inline(_) => true,
            MediaBytes::Stored(reference) => remembered(&key(reference, self.mime, self.name)).is_some(),
        }
    }

    fn labelled(&self) -> Option<MediaItem> {
        identify_media(self.mime, self.name, &[]).map(|format| MediaItem { format, bytes: 0, seconds: None })
    }
}

static KNOWN: LazyLock<Mutex<HashMap<String, Option<MediaItem>>>> = LazyLock::new(Mutex::default);
const KNOWN_CAP: usize = 4096;

/// A new process knows no file yet.
#[cfg(any(test, feature = "test-support"))]
pub(crate) fn reset_known() {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).clear();
}

fn key(id: &str, mime: &str, name: &str) -> String {
    format!("{id}\0{mime}\0{name}")
}

fn remembered(key: &str) -> Option<Option<MediaItem>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).get(key).copied()
}

fn remember(key: String, item: Option<MediaItem>) -> Option<MediaItem> {
    let mut known = KNOWN.lock().unwrap_or_else(PoisonError::into_inner);
    if known.len() >= KNOWN_CAP {
        known.clear();
    }
    known.insert(key, item);
    item
}

fn probe(bytes: &[u8], mime: &str, name: &str) -> Option<MediaItem> {
    probe_media(Cursor::new(bytes), mime, name).map(|facts| MediaItem { format: facts.format, bytes: bytes.len() as u64, seconds: facts.seconds })
}

/// An inline file is told by its length and both its ends, which hold all a probe reads the format and the length from.
fn inline_id(data: &str) -> String {
    const END: usize = 64 * 1024;
    let bytes = data.as_bytes();
    let mut hasher = DefaultHasher::new();
    bytes[..bytes.len().min(END)].hash(&mut hasher);
    bytes[bytes.len().saturating_sub(END)..].hash(&mut hasher);
    format!("inline:{}:{:016x}", bytes.len(), hasher.finish())
}

fn inline_item(mime: &str, name: &str, data: &str) -> Option<MediaItem> {
    let key = key(&inline_id(data), mime, name);
    if let Some(item) = remembered(&key) {
        return item;
    }
    let item = STANDARD.decode(data).ok().and_then(|bytes| probe(&bytes, mime, name));
    remember(key, item)
}

/// Reads a stored audio or video file once and remembers what it is, so that [`MediaPart::item`] answers from its bytes. `false`
/// when the file is gone for good; a failed read remembers nothing.
pub async fn learn_stored(reader: &dyn AttachmentReader, reference: &str, mime: &str, name: &str) -> Result<bool, String> {
    let key = key(reference, mime, name);
    if remembered(&key).is_some() {
        return Ok(true);
    }
    match reader.read(reference).await {
        Ok(bytes) => {
            remember(key, probe(&bytes, mime, name));
            Ok(true)
        }
        Err(ReadError::Permanent) => Ok(false),
        Err(ReadError::Other(message)) => Err(message),
    }
}

/// What `data`, the bytes of a stored file, is, remembered for the file and for the part that carries `data` itself.
pub(crate) fn learn_read(reference: &str, mime: &str, name: &str, data: &str) {
    let stored = key(reference, mime, name);
    match remembered(&stored) {
        Some(item) => remember(key(&inline_id(data), mime, name), item),
        None => remember(stored, inline_item(mime, name, data)),
    };
}

/// The stored file turned out to be gone: the next request looks for it again.
pub(crate) fn forget(reference: &str, mime: &str, name: &str) {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner).remove(&key(reference, mime, name));
}

/// How long a file runs: its own length, else what its size makes at 64 kbit/s of audio or 1 Mbit/s of video, and at least a
/// second.
pub fn seconds_of(item: &MediaItem) -> f64 {
    let bytes_per_second = match item.format.kind {
        MediaKind::Audio => 8_000.0,
        MediaKind::Video => 125_000.0,
    };
    item.seconds.unwrap_or_else(|| (item.bytes as f64 / bytes_per_second).max(1.0))
}

/// The N of a `gemini-N…` model id, whatever vendor prefix it carries.
fn gemini_generation(model: &str) -> Option<u32> {
    let rest = model.rsplit('/').next()?.strip_prefix("gemini-")?;
    rest.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// What a file costs in input tokens. OpenAI counts 10 tokens for a second of audio. Gemini counts 25 (Gemini 4) or 32, and a
/// video as one frame a second (70 tokens from Gemini 3 on, 258 before) beside its soundtrack. Any other model, and one that is
/// not known, is counted at the highest of these.
pub fn media_tokens(provider: &str, model: &str, item: &MediaItem) -> u64 {
    let model = model.trim().to_ascii_lowercase();
    let generation = gemini_generation(&model);
    let openai = generation.is_none() && (matches!(provider, "openai" | "openai-oauth") || model.rsplit('/').next().is_some_and(|id| id.starts_with("gpt-")));
    let audio = match generation {
        Some(4..) => 25.0,
        _ if openai => 10.0,
        _ => 32.0,
    };
    let per_second = match item.format.kind {
        MediaKind::Audio => audio,
        MediaKind::Video => audio + if generation.is_some_and(|generation| generation >= 3) { 70.0 } else { 258.0 },
    };
    (seconds_of(item) * per_second).ceil() as u64
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A WAV of `seconds` of silence at 8 bytes a second.
    pub(crate) fn wav(seconds: u32) -> Vec<u8> {
        let data = seconds * 8;
        let mut out = b"RIFF".to_vec();
        out.extend((36 + data).to_le_bytes());
        out.extend(b"WAVEfmt ");
        out.extend(16u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(8u32.to_le_bytes());
        out.extend(1u16.to_le_bytes());
        out.extend(8u16.to_le_bytes());
        out.extend(b"data");
        out.extend(data.to_le_bytes());
        out.resize(out.len() + data as usize, 128);
        out
    }
}
