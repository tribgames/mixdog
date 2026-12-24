//! The part an inline audio or video file is on the wire its route is sent on: one form per [`MediaWire`] row, written only for
//! a file the route's own [`MediaSupport`] takes. For any other file there is no part, and the caller writes the text it is on
//! a wire without media ([`super::file_text`]).

use std::io;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_protocol::media::MediaKind;
use mixdog_protocol::media::probe_media;
use serde_json::Value;
use serde_json::json;

use super::file_text::FileKind;
use super::file_text::base64_byte_length;
use super::file_text::file_kind;

/// The audio and video one request can carry, and the form they take. The default carries none.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MediaRoute {
    wire: MediaWire,
    support: MediaSupport,
}

impl Default for MediaRoute {
    fn default() -> Self {
        Self { wire: MediaWire::None, support: MediaSupport::documents(false, None) }
    }
}

impl MediaRoute {
    /// The route of `request` on `wire`, by the same table and the same model inputs `media_support` answers from.
    pub fn of(wire: MediaWire, request: &ModelRequest) -> Self {
        Self { wire, support: MediaSupport::documents(false, None).with_media(request.options.media_inputs, wire) }
    }

    /// All that `wire` carries, for a request whose files are settled for its model already.
    pub fn settled(wire: MediaWire) -> Self {
        let both = MediaInputs { audio: Some(true), video: Some(true) };
        Self { wire, support: MediaSupport::documents(false, None).with_media(both, wire) }
    }

    /// The route for a tool result's own content: only OpenAI documents an audio part there.
    pub fn in_tool_result(self) -> Self {
        if self.wire == MediaWire::OpenAiResponses { self } else { Self::default() }
    }

    /// The native part of a file, or `None` when it is no audio or video or the route does not take it.
    pub fn part(&self, filename: Option<&str>, mime_type: &str, data: &str) -> Option<Value> {
        if !is_media(filename, mime_type, data) {
            return None;
        }
        let facts = probe_media(Base64File { text: data.as_bytes(), len: base64_byte_length(data), at: 0 }, mime_type, filename.unwrap_or(""))?;
        let item = MediaItem { format: facts.format, bytes: base64_byte_length(data), seconds: facts.seconds };
        let name = self.support.check_media(&item).ok()?.wire;
        let url = |mime: &str| format!("data:{mime};base64,{data}");
        Some(match (self.wire, facts.format.kind) {
            (MediaWire::None | MediaWire::Unlearned | MediaWire::Unlisted, _) => return None,
            (MediaWire::Gemini | MediaWire::VertexGemini, _) => json!({ "inlineData": { "mimeType": name, "data": data } }),
            (MediaWire::AntigravityAcp | MediaWire::AntigravityAcpAudio, MediaKind::Audio) => json!({ "type": "audio", "data": data, "mimeType": name }),
            (MediaWire::AntigravityAcp | MediaWire::AntigravityAcpAudio, MediaKind::Video) => {
                json!({ "type": "resource", "resource": { "uri": file_uri(filename.unwrap_or("video")), "mimeType": name, "blob": data } })
            }
            (MediaWire::OpenAiResponses, MediaKind::Audio) => json!({"type": "input_audio", "audio_url": url(name)}),
            (MediaWire::OpenRouterResponses | MediaWire::MetaResponses, MediaKind::Video) => json!({"type": "input_video", "video_url": url(name)}),
            (_, MediaKind::Video) => json!({"type": "video_url", "video_url": {"url": url(name)}}),
            (MediaWire::QwenChat, MediaKind::Audio) => json!({"type": "input_audio", "input_audio": {"data": url(facts.format.mime), "format": name}}),
            (MediaWire::MiMoChat | MediaWire::StepFunChat, MediaKind::Audio) => json!({"type": "input_audio", "input_audio": {"data": url(name)}}),
            (_, MediaKind::Audio) => json!({"type": "input_audio", "input_audio": {"data": data, "format": name}}),
        })
    }
}

/// The name of a file as the URI an embedded resource needs; it names no file on this machine.
fn file_uri(name: &str) -> String {
    let mut uri = url::Url::parse("file:///").expect("a file URI");
    if let Ok(mut path) = uri.path_segments_mut() {
        path.pop_if_empty().push(name);
    }
    uri.into()
}

fn is_media(filename: Option<&str>, mime_type: &str, data: &str) -> bool {
    matches!(file_kind(mime_type, data, filename), FileKind::Audio | FileKind::Video)
}

/// Whether any message holds an inline audio or video file.
pub(crate) fn holds_media(messages: &[Message]) -> bool {
    let media = |part: &ContentPart| match part {
        ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, .. } => is_media(filename.as_deref(), mime_type, data),
        ContentPart::Document { source: DocumentSource::Base64 { media_type, data }, title } => is_media(title.as_deref(), media_type, data),
        _ => false,
    };
    messages.iter().any(|message| matches!(&message.content, Content::Parts(parts) if parts.iter().any(media)))
}

/// The bytes of a base64 text, decoded only where they are read: a probe reads a few windows of a file of tens of megabytes.
struct Base64File<'a> {
    text: &'a [u8],
    len: u64,
    at: u64,
}

impl Read for Base64File<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.at >= self.len || out.is_empty() {
            return Ok(0);
        }
        let skip = (self.at % 3) as usize;
        let start = usize::try_from(self.at / 3 * 4).map_err(io::Error::other)?;
        let end = self.text.len().min(start.saturating_add((skip + out.len()).div_ceil(3) * 4));
        let bytes = STANDARD.decode(&self.text[start..end]).map_err(io::Error::other)?;
        let bytes = bytes.get(skip..).unwrap_or_default();
        let count = bytes.len().min(out.len());
        out[..count].copy_from_slice(&bytes[..count]);
        self.at += count as u64;
        Ok(count)
    }
}

impl Seek for Base64File<'_> {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let at = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(by) => self.len.checked_add_signed(by),
            SeekFrom::Current(by) => self.at.checked_add_signed(by),
        };
        self.at = at.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.at)
    }
}
