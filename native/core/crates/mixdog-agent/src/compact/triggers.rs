//! The trigger that arms a compaction regardless of the token threshold: more media than the
//! provider takes, judged at the moment a request is built. (A cold transcript cache is not
//! a trigger: the session's cache owner refuses the attempt at admission, and the loop's cold pass
//! answers that refusal.)

use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::MediaHost;
use mixdog_core_api::domain::provider::Role;
use regex::Regex;

use super::fresh::AttachmentSeam;
use super::messages::latest_actual_user_instruction_index;
use crate::message::AgentMessage;

/// What one request may carry of images and native documents before old ones have to go.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RequestMediaLimit {
    /// Base64 bytes, less than the provider's limit on the whole body: the text beside them counts there too.
    pub bytes: u64,
    pub count: u64,
}

impl Default for RequestMediaLimit {
    /// Within the 30 MB of Vertex AI, and the 100 images a Claude model with a window of 200,000 tokens takes.
    fn default() -> Self {
        Self { bytes: 24_000_000, count: 100 }
    }
}

impl RequestMediaLimit {
    /// The limit for a model with `context_window` tokens on `host`: what its provider states, less room for the text of a
    /// full window. A host that states nothing has the default, and a part its provider leaves open is `u64::MAX`.
    pub fn of(host: MediaHost, context_window: u64) -> Self {
        let of_claude = if context_window > 200_000 { 600 } else { 100 };
        let (bytes, count) = match host {
            MediaHost::Unstated => return Self::default(),
            // 128 MB: <https://platform.claude.com/docs/en/api/errors#request-size-limits>, `/build-with-claude/vision#request-limits`.
            MediaHost::Anthropic => (112_000_000, of_claude),
            // 30 MB: `/build-with-claude/claude-models-on-google-cloud/google-managed`.
            MediaHost::VertexClaude => (24_000_000, of_claude),
            // 512 MB: <https://developers.openai.com/api/docs/guides/images-vision>. The backend of a ChatGPT sign-in states
            // nothing, and its own client sends it whatever fits the window.
            MediaHost::OpenAi => (496_000_000, 1_500),
            // 100 MB inline: <https://ai.google.dev/gemini-api/docs/file-input-methods>, `/image-understanding`.
            MediaHost::Gemini => (84_000_000, 3_600),
            // 500 MiB: <https://docs.cloud.google.com/gemini/platform/models/capabilities/image-understanding>.
            MediaHost::VertexGemini => (500_000_000, 3_000),
            // 50 MiB, the cap its own client keeps under.
            MediaHost::GrokProxy => (44_000_000, u64::MAX),
        };
        Self { bytes, count }
    }

    /// Whether a request with this much media would be refused.
    pub fn passed_by(&self, bytes: u64, count: u64) -> bool {
        bytes >= self.bytes || count > self.count
    }
}

/// Why old media goes out of the next request: what a provider that refused one found too much of in it, or no compaction
/// runs to keep it within what the route states.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MediaExcess {
    Bytes,
    /// More images and pages than one request takes; `most` where the refusal names it.
    Count {
        most: Option<u64>,
    },
    Stated,
}

impl MediaExcess {
    /// The refusal of a request for the number of its images and pages, in the provider's words.
    pub fn of_count(message: &str) -> Option<Self> {
        static COUNT: LazyLock<Regex> =
            LazyLock::new(|| Regex::new(r"(?i)too (?:much media|many images)(?:.*?(?:>|at most|maximum of|limit of)\s*(\d+))?").expect("static pattern"));
        let most = COUNT.captures(message)?.get(1).and_then(|most| most.as_str().parse().ok());
        Some(Self::Count { most })
    }
}

/// The wire media one message carries, as the attachment store sizes it
/// (a stored attachment by its recorded size, never by reading the blob).
pub trait ToolMediaMeter: Send + Sync {
    /// Base64 bytes of the images and native documents in `content`.
    fn bytes(&self, content: &Content, native_pdf: bool) -> u64;
    /// Images plus native documents in `content`, a PDF by its pages for a route that counts those.
    fn count(&self, content: &Content, native_pdf: bool) -> u64;
    /// Bytes of what else `content` holds that a request's size counts: its text, audio and video.
    fn other_bytes(&self, content: &Content) -> u64 {
        match content {
            Content::Text(text) => text.len() as u64,
            Content::Parts(parts) => parts.iter().map(|part| if let ContentPart::Text(text, _) = part { text.len() as u64 } else { 0 }).sum(),
        }
    }
}

/// Whether the media of `messages` passes `limit` and a compaction brings it below: one leaves no media but that of the latest
/// request, and what it cannot take out would only make it repeat.
pub fn should_compact_for_request_media(
    messages: &[AgentMessage],
    native_pdf: bool,
    media: &dyn ToolMediaMeter,
    attachments: &dyn AttachmentSeam,
    limit: RequestMediaLimit,
) -> bool {
    let latest = latest_actual_user_instruction_index(messages);
    let (mut bytes, mut count, mut kept_bytes, mut kept_count) = (0, 0, 0, 0);
    for (index, message) in messages.iter().enumerate() {
        let here = (media.bytes(&message.message.content, native_pdf), media.count(&message.message.content, native_pdf));
        bytes += here.0;
        count += here.1;
        if Some(index) == latest || (message.role() != Role::Tool && !attachments.has_referencable_media(message)) {
            kept_bytes += here.0;
            kept_count += here.1;
        }
    }
    limit.passed_by(bytes, count) && !limit.passed_by(kept_bytes, kept_count)
}
