//! Which audio and video a route takes inline, and what a refused file is told.
//!
//! The answer is the model's own input ([`MediaInputs`]: what a listing or a catalog states for it) and what the endpoint its
//! request goes to carries ([`MediaWire`], one row of [`carried`] each). Neither implies the other, and neither is read from
//! vision, from output modalities or from a provider's name. A model no source speaks for takes neither.

use mixdog_protocol::media::MediaFormat;
use mixdog_protocol::media::MediaKind;
use mixdog_protocol::media::media_format;
use serde_json::Map;
use serde_json::Value;

use super::provider::MediaSupport;

/// What a model reads, as the source that lists it states it; `None` is not stated.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct MediaInputs {
    pub audio: Option<bool>,
    pub video: Option<bool>,
}

const AUDIO_KEY: &str = "supportsAudioInput";
const VIDEO_KEY: &str = "supportsVideoInput";

impl MediaInputs {
    pub const BOTH: Self = Self { audio: Some(true), video: Some(true) };

    /// Of a stored or listed row, `field` giving the value it has under a key.
    pub fn of_row<'a>(field: impl Fn(&str) -> Option<&'a Value>) -> Self {
        let stated = |key: &str| field(key).and_then(Value::as_bool);
        Self { audio: stated(AUDIO_KEY), video: stated(VIDEO_KEY) }
    }

    /// Adds what is stated to a row, as [`Self::of_row`] reads it.
    pub fn write_to(self, row: &mut Map<String, Value>) {
        for (key, stated) in [(AUDIO_KEY, self.audio), (VIDEO_KEY, self.video)] {
            if let Some(on) = stated {
                row.insert(key.to_owned(), Value::Bool(on));
            }
        }
    }

    /// Of a list of input modalities (`["text", "image", "audio"]`), which states what it leaves out too.
    pub fn of_modalities<'a>(modalities: impl IntoIterator<Item = &'a str>) -> Self {
        let mut stated = Self { audio: Some(false), video: Some(false) };
        for modality in modalities {
            match modality {
                "audio" => stated.audio = Some(true),
                "video" => stated.video = Some(true),
                _ => {}
            }
        }
        stated
    }

    pub fn of(self, kind: MediaKind) -> Option<bool> {
        match kind {
            MediaKind::Audio => self.audio,
            MediaKind::Video => self.video,
        }
    }

    /// Each kind as `self` states it, else as `other` does.
    pub fn or(self, other: Self) -> Self {
        Self { audio: self.audio.or(other.audio), video: self.video.or(other.video) }
    }

    pub fn complete(self) -> bool {
        self.audio.is_some() && self.video.is_some()
    }
}

/// The endpoint form an inline audio or video file is written in. An adapter declares it for the request it is given.
/// The model proxy carries it by name.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MediaWire {
    /// No audio and no video.
    #[default]
    None,
    /// Not known before `ProviderAdapter::learn_media`; nothing goes until then.
    Unlearned,
    /// As [`Self::Unlearned`], and what the model reads is learned with it.
    Unlisted,
    /// OpenAI Responses, with an API key and by ChatGPT sign-in.
    OpenAiResponses,
    /// Gemini `inlineData`, on the Gemini API and by Antigravity sign-in.
    Gemini,
    VertexGemini,
    OpenRouterChat,
    OpenRouterResponses,
    QwenChat,
    MiniMaxChat,
    MetaChat,
    MetaResponses,
    MistralChat,
    MiMoChat,
    StepFunChat,
    /// Any other Chat Completions endpoint: the standard `input_audio` part.
    CompatibleChat,
    /// The prompt blocks of `agy acp`: an `audio` block, and a video as an embedded resource.
    AntigravityAcp,
    /// An `agy acp` that takes audio and is not known to take video.
    AntigravityAcpAudio,
}

fn host_of(base_url: &str) -> &str {
    let rest = base_url.split_once("://").map_or(base_url, |(_, rest)| rest);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    host.split_once(':').map_or(host, |(host, _)| host)
}

fn under(host: &str, domains: &[&str]) -> bool {
    domains.iter().any(|domain| {
        let Some(at) = host.len().checked_sub(domain.len()) else { return false };
        host.is_char_boundary(at) && host[at..].eq_ignore_ascii_case(domain) && (at == 0 || host.as_bytes()[at - 1] == b'.')
    })
}

impl MediaWire {
    /// The Chat Completions form of the endpoint at `base_url`.
    pub fn chat(base_url: &str) -> Self {
        let host = host_of(base_url);
        // Endpoints whose documentation has no inline form: a public URL or an uploaded file only (Z.ai, Moonshot), or no audio
        // or video at all.
        const NONE: &[&str] = &[
            "z.ai",
            "bigmodel.cn",
            "moonshot.ai",
            "moonshot.cn",
            "kimi.com",
            "deepseek.com",
            "x.ai",
            "grok.com",
            "anthropic.com",
            "opencode.ai",
            "commandcode.ai",
        ];
        let known: [(&[&str], Self); 8] = [
            (NONE, Self::None),
            (&["openrouter.ai"], Self::OpenRouterChat),
            (&["aliyuncs.com"], Self::QwenChat),
            (&["minimax.io", "minimaxi.com"], Self::MiniMaxChat),
            (&["meta.ai"], Self::MetaChat),
            (&["mistral.ai"], Self::MistralChat),
            (&["xiaomimimo.com"], Self::MiMoChat),
            (&["stepfun.ai", "stepfun.com"], Self::StepFunChat),
        ];
        known.iter().find(|(domains, _)| under(host, domains)).map_or(Self::CompatibleChat, |(_, wire)| *wire)
    }

    /// The Responses form of the endpoint at `base_url`: only of one whose documentation has it.
    pub fn responses(base_url: &str) -> Self {
        let host = host_of(base_url);
        let known: [(&[&str], Self); 3] =
            [(&["openai.com"], Self::OpenAiResponses), (&["openrouter.ai"], Self::OpenRouterResponses), (&["meta.ai"], Self::MetaResponses)];
        known.iter().find(|(domains, _)| under(host, domains)).map_or(Self::None, |(_, wire)| *wire)
    }
}

/// One format a route takes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct InlineFormat {
    /// The canonical MIME type ([`MediaFormat::mime`]).
    pub mime: &'static str,
    /// What the endpoint calls it: the MIME type of the data URL or inline data, or the `format` word of an `input_audio` part.
    pub wire: &'static str,
}

/// What an endpoint takes of one kind. A limit the documentation does not state is `None`.
#[derive(PartialEq, Eq, Debug)]
pub struct InlineMedia {
    pub formats: &'static [InlineFormat],
    /// The longest data URL of one file, prefix and base64 included.
    pub item_bytes: Option<u64>,
    pub item_seconds: Option<u64>,
    /// The longest request, everything else in it included.
    pub request_bytes: Option<u64>,
    /// The most decoded audio of one request, earlier turns included.
    pub request_decoded_bytes: Option<u64>,
}

const fn f(mime: &'static str, wire: &'static str) -> InlineFormat {
    InlineFormat { mime, wire }
}

const fn takes(formats: &'static [InlineFormat]) -> InlineMedia {
    InlineMedia { formats, item_bytes: None, item_seconds: None, request_bytes: None, request_decoded_bytes: None }
}

const MB: u64 = 1_000_000;
const MIB: u64 = 1024 * 1024;

/// Decoded audio is counted as 24 kHz mono 16-bit.
const DECODED_BYTES_PER_SECOND: u64 = 48_000;

static OPENAI_AUDIO: InlineMedia = InlineMedia {
    item_bytes: Some(50 * MIB),
    item_seconds: Some(20 * 60),
    request_decoded_bytes: Some(64 * MIB),
    ..takes(&[
        f("audio/wav", "audio/wav"),
        f("audio/mpeg", "audio/mpeg"),
        f("audio/mp4", "audio/mp4"),
        f("audio/webm", "audio/webm"),
        f("audio/ogg", "audio/ogg"),
    ])
};
static GEMINI_AUDIO: InlineMedia = InlineMedia {
    request_bytes: Some(100 * MB),
    ..takes(&[
        f("audio/wav", "audio/wav"),
        f("audio/mpeg", "audio/mp3"),
        f("audio/aiff", "audio/aiff"),
        f("audio/aac", "audio/aac"),
        f("audio/ogg", "audio/ogg"),
        f("audio/flac", "audio/flac"),
        f("audio/mp4", "audio/m4a"),
        f("audio/webm", "audio/webm"),
    ])
};
const GEMINI_VIDEO_FORMATS: &[InlineFormat] = &[
    f("video/mp4", "video/mp4"),
    f("video/mpeg", "video/mpeg"),
    f("video/quicktime", "video/mov"),
    f("video/x-msvideo", "video/avi"),
    f("video/x-flv", "video/x-flv"),
    f("video/webm", "video/webm"),
    f("video/x-ms-wmv", "video/wmv"),
    f("video/3gpp", "video/3gpp"),
];
static GEMINI_VIDEO: InlineMedia = InlineMedia { request_bytes: Some(100 * MB), ..takes(GEMINI_VIDEO_FORMATS) };
/// agy gives the model a line of text in place of an AIFF file, and of any file past 24 MiB of base64 in one request, images
/// included, and tells nobody.
const ANTIGRAVITY_ACP_BYTES: Option<u64> = Some(24 * MIB);
static ANTIGRAVITY_ACP_AUDIO: InlineMedia = InlineMedia {
    request_bytes: ANTIGRAVITY_ACP_BYTES,
    ..takes(&[
        f("audio/wav", "audio/wav"),
        f("audio/mpeg", "audio/mp3"),
        f("audio/aac", "audio/aac"),
        f("audio/ogg", "audio/ogg"),
        f("audio/flac", "audio/flac"),
        f("audio/mp4", "audio/m4a"),
        f("audio/webm", "audio/webm"),
    ])
};
static ANTIGRAVITY_ACP_VIDEO: InlineMedia = InlineMedia { request_bytes: ANTIGRAVITY_ACP_BYTES, ..takes(GEMINI_VIDEO_FORMATS) };
static VERTEX_AUDIO: InlineMedia = InlineMedia {
    request_bytes: Some(100 * MB),
    ..takes(&[
        f("audio/wav", "audio/wav"),
        f("audio/mpeg", "audio/mpeg"),
        f("audio/aac", "audio/x-aac"),
        f("audio/ogg", "audio/ogg"),
        f("audio/flac", "audio/flac"),
        f("audio/mp4", "audio/m4a"),
        f("audio/webm", "audio/webm"),
    ])
};
static VERTEX_VIDEO: InlineMedia = InlineMedia {
    request_bytes: Some(100 * MB),
    ..takes(&[
        f("video/mp4", "video/mp4"),
        f("video/mpeg", "video/mpeg"),
        f("video/quicktime", "video/quicktime"),
        f("video/x-msvideo", "video/avi"),
        f("video/x-flv", "video/x-flv"),
        f("video/webm", "video/webm"),
        f("video/x-ms-wmv", "video/wmv"),
        f("video/3gpp", "video/3gpp"),
    ])
};
static OPENROUTER_AUDIO: InlineMedia = takes(&[
    f("audio/wav", "wav"),
    f("audio/mpeg", "mp3"),
    f("audio/aiff", "aiff"),
    f("audio/aac", "aac"),
    f("audio/ogg", "ogg"),
    f("audio/flac", "flac"),
    f("audio/mp4", "m4a"),
]);
static OPENROUTER_VIDEO: InlineMedia =
    takes(&[f("video/mp4", "video/mp4"), f("video/mpeg", "video/mpeg"), f("video/quicktime", "video/mov"), f("video/webm", "video/webm")]);
static QWEN_AUDIO: InlineMedia =
    InlineMedia { item_bytes: Some(10 * MB), ..takes(&[f("audio/wav", "wav"), f("audio/mpeg", "mp3"), f("audio/aac", "aac"), f("audio/3gpp", "3gp")]) };
static QWEN_VIDEO: InlineMedia = InlineMedia {
    item_bytes: Some(10 * MB),
    ..takes(&[
        f("video/mp4", "video/mp4"),
        f("video/x-msvideo", "video/x-msvideo"),
        f("video/x-matroska", "video/x-matroska"),
        f("video/quicktime", "video/quicktime"),
        f("video/x-flv", "video/x-flv"),
        f("video/x-ms-wmv", "video/x-ms-wmv"),
    ])
};
static MINIMAX_VIDEO: InlineMedia = InlineMedia {
    item_bytes: Some(50 * MB),
    item_seconds: Some(30 * 60),
    request_bytes: Some(128 * MB),
    ..takes(&[
        f("video/mp4", "video/mp4"),
        f("video/x-msvideo", "video/x-msvideo"),
        f("video/quicktime", "video/quicktime"),
        f("video/x-matroska", "video/x-matroska"),
    ])
};
/// The format words of the standard `input_audio` part.
const WAV_MP3: &[InlineFormat] = &[f("audio/wav", "wav"), f("audio/mpeg", "mp3")];
static STANDARD_AUDIO: InlineMedia = takes(WAV_MP3);
static META_AUDIO: InlineMedia = InlineMedia { item_bytes: Some(50 * MB), ..takes(WAV_MP3) };
static META_VIDEO: InlineMedia = InlineMedia { item_bytes: Some(50 * MB), ..takes(&[f("video/mp4", "video/mp4")]) };
static MIMO_AUDIO: InlineMedia = InlineMedia {
    item_bytes: Some(50 * MB),
    ..takes(&[
        f("audio/wav", "audio/wav"),
        f("audio/mpeg", "audio/mpeg"),
        f("audio/flac", "audio/flac"),
        f("audio/mp4", "audio/mp4"),
        f("audio/ogg", "audio/ogg"),
    ])
};
static MIMO_VIDEO: InlineMedia = InlineMedia {
    item_bytes: Some(50 * MB),
    ..takes(&[
        f("video/mp4", "video/mp4"),
        f("video/quicktime", "video/quicktime"),
        f("video/x-msvideo", "video/x-msvideo"),
        f("video/x-ms-wmv", "video/x-ms-wmv"),
    ])
};
static STEPFUN_AUDIO: InlineMedia = takes(&[f("audio/wav", "audio/wav"), f("audio/mpeg", "audio/mpeg")]);

/// What each endpoint carries: `(audio, video)`.
#[rustfmt::skip]
pub fn carried(wire: MediaWire) -> (Option<&'static InlineMedia>, Option<&'static InlineMedia>) {
    match wire {
        MediaWire::None
        | MediaWire::Unlearned
        | MediaWire::Unlisted          => (None, None),
        MediaWire::OpenAiResponses     => (Some(&OPENAI_AUDIO), None),
        MediaWire::Gemini              => (Some(&GEMINI_AUDIO), Some(&GEMINI_VIDEO)),
        MediaWire::VertexGemini        => (Some(&VERTEX_AUDIO), Some(&VERTEX_VIDEO)),
        MediaWire::OpenRouterChat      => (Some(&OPENROUTER_AUDIO), Some(&OPENROUTER_VIDEO)),
        MediaWire::OpenRouterResponses => (Some(&STANDARD_AUDIO), Some(&OPENROUTER_VIDEO)),
        MediaWire::QwenChat            => (Some(&QWEN_AUDIO), Some(&QWEN_VIDEO)),
        MediaWire::MiniMaxChat         => (None, Some(&MINIMAX_VIDEO)),
        MediaWire::MetaChat
        | MediaWire::MetaResponses     => (Some(&META_AUDIO), Some(&META_VIDEO)),
        MediaWire::MistralChat         => (Some(&STANDARD_AUDIO), None),
        MediaWire::MiMoChat            => (Some(&MIMO_AUDIO), Some(&MIMO_VIDEO)),
        MediaWire::StepFunChat         => (Some(&STEPFUN_AUDIO), None),
        MediaWire::CompatibleChat      => (Some(&STANDARD_AUDIO), None),
        MediaWire::AntigravityAcp      => (Some(&ANTIGRAVITY_ACP_AUDIO), Some(&ANTIGRAVITY_ACP_VIDEO)),
        MediaWire::AntigravityAcpAudio => (Some(&ANTIGRAVITY_ACP_AUDIO), None),
    }
}

/// Why a route takes nothing of a kind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NoMedia {
    /// The model's listing says it does not read the kind.
    Model,
    /// No source says whether the model reads it.
    Unknown,
    /// The endpoint has no inline form for it.
    Endpoint,
}

pub type InlineSupport = Result<&'static InlineMedia, NoMedia>;

fn effective(stated: Option<bool>, carried: Option<&'static InlineMedia>) -> InlineSupport {
    match (stated, carried) {
        (Some(false), _) => Err(NoMedia::Model),
        (_, None) => Err(NoMedia::Endpoint),
        (None, Some(_)) => Err(NoMedia::Unknown),
        (Some(true), Some(media)) => Ok(media),
    }
}

/// One audio or video file as a check needs it: `format` and `seconds` from [`mixdog_protocol::media::probe_media`].
#[derive(Clone, Copy, Debug)]
pub struct MediaItem {
    pub format: &'static MediaFormat,
    /// The file's own size.
    pub bytes: u64,
    pub seconds: Option<f64>,
}

const fn prefix_bytes(mime: &str) -> u64 {
    "data:;base64,".len() as u64 + mime.len() as u64
}

impl MediaItem {
    /// The length of the file as a data URL.
    pub fn data_url_bytes(&self) -> u64 {
        prefix_bytes(self.format.mime) + self.bytes.div_ceil(3) * 4
    }
}

/// What a limit is counted over.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum MediaScope {
    File,
    Request,
}

/// Why an audio or video file was not taken. Sizes are of the files themselves, before base64.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum MediaReason {
    None(NoMedia),
    Format { accepted: &'static [InlineFormat] },
    TooLarge { scope: MediaScope, bytes: u64, limit: u64 },
    TooLong { scope: MediaScope, seconds: f64, limit: u64 },
}

/// One refused file: the same for the entrance that will not attach it and the gate that will not send it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct MediaRefusal {
    pub kind: MediaKind,
    pub format: &'static MediaFormat,
    pub reason: MediaReason,
}

fn megabytes_down(bytes: u64) -> String {
    format!("{:.1} MB", (bytes / (MB / 10)) as f64 / 10.0)
}

fn megabytes_up(bytes: u64) -> String {
    megabytes_down(bytes.next_multiple_of(MB / 10))
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn labels(formats: &[InlineFormat]) -> String {
    let names: Vec<&str> = formats.iter().map(|format| media_format(format.mime).map_or(format.mime, |known| known.label)).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} or {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

impl MediaRefusal {
    /// A stable name of the reason, for a client that words it itself.
    pub fn code(&self) -> &'static str {
        match self.reason {
            MediaReason::None(NoMedia::Model) => "media-model",
            MediaReason::None(NoMedia::Unknown) => "media-model-unknown",
            MediaReason::None(NoMedia::Endpoint) => "media-endpoint",
            MediaReason::Format { .. } => "media-format",
            MediaReason::TooLarge { scope: MediaScope::File, .. } => "media-too-large",
            MediaReason::TooLarge { scope: MediaScope::Request, .. } => "media-request-too-large",
            MediaReason::TooLong { scope: MediaScope::File, .. } => "media-too-long",
            MediaReason::TooLong { scope: MediaScope::Request, .. } => "media-request-too-long",
        }
    }

    /// The default English text, naming the file and the model.
    pub fn text(&self, file: &str, model: &str) -> String {
        let kind = self.kind.name();
        let why = match self.reason {
            MediaReason::None(NoMedia::Model) => format!("{model} takes no {kind}."),
            MediaReason::None(NoMedia::Unknown) => format!("{model} is not known to take {kind}."),
            MediaReason::None(NoMedia::Endpoint) => format!("the connection to {model} cannot carry {kind} files."),
            MediaReason::Format { accepted } => format!("{model} takes {kind} as {} here, not {}.", labels(accepted), self.format.label),
            MediaReason::TooLarge { scope: MediaScope::File, bytes, limit } => {
                format!("it is {}, and {model} takes at most {} per {kind} file.", megabytes_up(bytes), megabytes_down(limit))
            }
            MediaReason::TooLarge { scope: MediaScope::Request, bytes, limit } => {
                format!(
                    "the audio and video of this request come to {}, and {model} takes at most {} beside the rest of it.",
                    megabytes_up(bytes),
                    megabytes_down(limit)
                )
            }
            MediaReason::TooLong { scope: MediaScope::File, seconds, limit } => {
                format!("it runs {}, and {model} takes at most {} per {kind} file.", clock(seconds.ceil() as u64), clock(limit))
            }
            MediaReason::TooLong { scope: MediaScope::Request, seconds, limit } => {
                format!("the {kind} of this request runs {}, and {model} takes at most {}.", clock(seconds.ceil() as u64), clock(limit))
            }
        };
        format!("{file} was not sent to {model}: {why}")
    }
}

/// The file size whose base64 fits `encoded` bytes.
fn decoded(encoded: u64) -> u64 {
    encoded / 4 * 3
}

impl MediaSupport {
    /// A route's documents alone; it takes no audio and no video.
    pub const fn documents(native_pdf: bool, native_documents: Option<bool>) -> Self {
        Self { native_pdf, native_documents, audio: Err(NoMedia::Endpoint), video: Err(NoMedia::Endpoint) }
    }

    /// The audio and video a model of `inputs` can be sent on `wire`.
    pub fn with_media(self, inputs: MediaInputs, wire: MediaWire) -> Self {
        let (audio, video) = carried(wire);
        Self { audio: effective(inputs.audio, audio), video: effective(inputs.video, video), ..self }
    }

    pub const fn media(&self, kind: MediaKind) -> InlineSupport {
        match kind {
            MediaKind::Audio => self.audio,
            MediaKind::Video => self.video,
        }
    }

    /// Whether one file can be sent, and the name the endpoint gives its format. An unknown length passes the length check.
    pub fn check_media(&self, item: &MediaItem) -> Result<&'static InlineFormat, MediaRefusal> {
        let kind = item.format.kind;
        let refuse = |reason| MediaRefusal { kind, format: item.format, reason };
        let media = self.media(kind).map_err(|none| refuse(MediaReason::None(none)))?;
        let format = media.formats.iter().find(|format| format.mime == item.format.mime);
        let format = format.ok_or_else(|| refuse(MediaReason::Format { accepted: media.formats }))?;
        if let Some(limit) = media.item_bytes.into_iter().chain(media.request_bytes).min()
            && item.data_url_bytes() > limit
        {
            let limit = decoded(limit - prefix_bytes(item.format.mime));
            return Err(refuse(MediaReason::TooLarge { scope: MediaScope::File, bytes: item.bytes, limit }));
        }
        if let (Some(limit), Some(seconds)) = (media.item_seconds, item.seconds)
            && seconds > limit as f64
        {
            return Err(refuse(MediaReason::TooLong { scope: MediaScope::File, seconds, limit }));
        }
        Ok(format)
    }

    /// Whether the files fit one request together, each having passed [`Self::check_media`]. `items` are every audio and video
    /// file the request carries, earlier turns included, and `other_bytes` the rest of its body. The refusal names the last
    /// file of the kind over the limit; dropping an earlier one and asking again is the caller's choice.
    pub fn check_media_request(&self, items: &[MediaItem], other_bytes: u64) -> Result<(), MediaRefusal> {
        let Some(last) = items.last() else { return Ok(()) };
        let limits = items.iter().filter_map(|item| self.media(item.format.kind).ok()?.request_bytes);
        if let Some(limit) = limits.min()
            && items.iter().map(MediaItem::data_url_bytes).sum::<u64>() + other_bytes > limit
        {
            let bytes = items.iter().map(|item| item.bytes).sum();
            let prefixes: u64 = items.iter().map(|item| prefix_bytes(item.format.mime)).sum();
            let limit = decoded(limit.saturating_sub(other_bytes + prefixes));
            let reason = MediaReason::TooLarge { scope: MediaScope::Request, bytes, limit };
            return Err(MediaRefusal { kind: last.format.kind, format: last.format, reason });
        }
        let audio = || items.iter().filter(|item| item.format.kind == MediaKind::Audio);
        let budget = self.audio.ok().and_then(|media| media.request_decoded_bytes).map(|bytes| bytes / DECODED_BYTES_PER_SECOND);
        let seconds: f64 = audio().filter_map(|item| item.seconds).sum();
        if let (Some(limit), Some(last)) = (budget, audio().next_back())
            && seconds > limit as f64
        {
            let reason = MediaReason::TooLong { scope: MediaScope::Request, seconds, limit };
            return Err(MediaRefusal { kind: MediaKind::Audio, format: last.format, reason });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: MediaInputs = MediaInputs::BOTH;

    fn on(wire: MediaWire, inputs: MediaInputs) -> MediaSupport {
        MediaSupport::documents(true, None).with_media(inputs, wire)
    }

    fn item(mime: &str, bytes: u64, seconds: Option<f64>) -> MediaItem {
        MediaItem { format: media_format(mime).unwrap(), bytes, seconds }
    }

    fn mimes(support: InlineSupport) -> Vec<&'static str> {
        support.map(|media| media.formats.iter().map(|format| format.mime).collect()).unwrap_or_default()
    }

    #[test]
    fn support_needs_the_model_and_the_endpoint() {
        let audio_only = MediaInputs { audio: Some(true), video: Some(false) };
        let support = on(MediaWire::Gemini, audio_only);
        assert!(support.audio.is_ok());
        assert_eq!(support.video, Err(NoMedia::Model));
        assert_eq!(on(MediaWire::OpenAiResponses, BOTH).video, Err(NoMedia::Endpoint));
        assert_eq!(on(MediaWire::Gemini, MediaInputs::default()).audio, Err(NoMedia::Unknown));
        let none = on(MediaWire::None, BOTH);
        assert_eq!((none.audio, none.video), (Err(NoMedia::Endpoint), Err(NoMedia::Endpoint)));
        assert_eq!(on(MediaWire::None, MediaInputs { audio: Some(false), video: None }).audio, Err(NoMedia::Model));
    }

    #[test]
    fn every_row_names_canonical_formats_of_its_own_kind() {
        let wires = [
            MediaWire::OpenAiResponses,
            MediaWire::Gemini,
            MediaWire::VertexGemini,
            MediaWire::OpenRouterChat,
            MediaWire::OpenRouterResponses,
            MediaWire::QwenChat,
            MediaWire::MiniMaxChat,
            MediaWire::MetaChat,
            MediaWire::MetaResponses,
            MediaWire::MistralChat,
            MediaWire::MiMoChat,
            MediaWire::StepFunChat,
            MediaWire::CompatibleChat,
            MediaWire::AntigravityAcp,
            MediaWire::AntigravityAcpAudio,
        ];
        for wire in wires {
            let (audio, video) = carried(wire);
            for (kind, media) in [(MediaKind::Audio, audio), (MediaKind::Video, video)] {
                for format in media.into_iter().flat_map(|media| media.formats) {
                    let known = media_format(format.mime).unwrap();
                    assert_eq!((known.mime, known.kind), (format.mime, kind), "{wire:?}");
                }
            }
        }
    }

    #[test]
    fn the_rows_the_documentation_decides() {
        assert_eq!(mimes(on(MediaWire::OpenAiResponses, BOTH).audio), ["audio/wav", "audio/mpeg", "audio/mp4", "audio/webm", "audio/ogg"]);
        assert!(!mimes(on(MediaWire::Gemini, BOTH).video).contains(&"video/x-matroska"));
        assert!(!mimes(on(MediaWire::VertexGemini, BOTH).audio).contains(&"audio/aiff"));
        assert_eq!(on(MediaWire::MiniMaxChat, BOTH).audio, Err(NoMedia::Endpoint));
        assert_eq!(on(MediaWire::MistralChat, BOTH).video, Err(NoMedia::Endpoint));
        assert_eq!(on(MediaWire::StepFunChat, BOTH).video, Err(NoMedia::Endpoint));
        assert_eq!(mimes(on(MediaWire::MetaChat, BOTH).video), ["video/mp4"]);
        assert_eq!(mimes(on(MediaWire::CompatibleChat, BOTH).audio), ["audio/wav", "audio/mpeg"]);
        assert!(!mimes(on(MediaWire::AntigravityAcp, BOTH).audio).contains(&"audio/aiff"));
        assert_eq!(on(MediaWire::AntigravityAcpAudio, BOTH).video, Err(NoMedia::Endpoint));
        let responses = on(MediaWire::OpenRouterResponses, BOTH);
        assert_eq!(mimes(responses.audio), ["audio/wav", "audio/mpeg"]);
        assert_eq!(mimes(responses.video), ["video/mp4", "video/mpeg", "video/quicktime", "video/webm"]);
    }

    #[test]
    fn the_endpoint_is_told_by_its_host() {
        for (url, wire) in [
            ("https://openrouter.ai/api/v1", MediaWire::OpenRouterChat),
            ("https://dashscope-intl.aliyuncs.com/compatible-mode/v1", MediaWire::QwenChat),
            ("https://API.MiniMax.io/v1", MediaWire::MiniMaxChat),
            ("https://api.meta.ai/v1", MediaWire::MetaChat),
            ("https://api.mistral.ai/v1", MediaWire::MistralChat),
            ("https://api.xiaomimimo.com/v1", MediaWire::MiMoChat),
            ("https://api.stepfun.ai/step_plan/v1", MediaWire::StepFunChat),
            ("http://user@localhost:8080/v1", MediaWire::CompatibleChat),
            ("https://notopenrouter.ai/v1", MediaWire::CompatibleChat),
            ("https://api.z.ai/api/paas/v4", MediaWire::None),
            ("https://api.moonshot.ai/v1", MediaWire::None),
            ("https://api.x.ai/v1", MediaWire::None),
            ("https://api.deepseek.com", MediaWire::None),
            ("https://opencode.ai/inference/go/openai/v1", MediaWire::None),
        ] {
            assert_eq!(MediaWire::chat(url), wire, "{url}");
        }
        for (url, wire) in [
            ("https://api.openai.com/v1", MediaWire::OpenAiResponses),
            ("https://openrouter.ai/api/v1", MediaWire::OpenRouterResponses),
            ("https://api.meta.ai/v1", MediaWire::MetaResponses),
            ("https://api.x.ai/v1", MediaWire::None),
            ("https://gateway.example/v1", MediaWire::None),
        ] {
            assert_eq!(MediaWire::responses(url), wire, "{url}");
        }
    }

    #[test]
    fn one_file_is_measured_as_its_data_url() {
        let openai = on(MediaWire::OpenAiResponses, BOTH);
        let largest = decoded(50 * MIB - prefix_bytes("audio/wav"));
        assert_eq!(openai.check_media(&item("audio/wav", largest, None)).unwrap().wire, "audio/wav");
        let refusal = openai.check_media(&item("audio/wav", largest + 3, None)).unwrap_err();
        assert_eq!(refusal.reason, MediaReason::TooLarge { scope: MediaScope::File, bytes: largest + 3, limit: largest });
        assert_eq!(refusal.text("a.wav", "gpt-x"), "a.wav was not sent to gpt-x: it is 39.4 MB, and gpt-x takes at most 39.3 MB per audio file.");
        let refusal = openai.check_media(&item("audio/mpeg", 10, Some(1200.5))).unwrap_err();
        assert_eq!(refusal.text("a.mp3", "gpt-x"), "a.mp3 was not sent to gpt-x: it runs 20:01, and gpt-x takes at most 20:00 per audio file.");
        // Gemini states only a request limit, which one file cannot pass either.
        let refusal = on(MediaWire::Gemini, BOTH).check_media(&item("video/mp4", 80 * MB, None)).unwrap_err();
        assert_eq!(refusal.code(), "media-too-large");
        let agy = on(MediaWire::AntigravityAcp, BOTH);
        assert!(agy.check_media(&item("audio/wav", 18 * MIB - 100, None)).is_ok());
        let refusal = agy.check_media(&item("audio/wav", 20 * MB, None)).unwrap_err();
        assert_eq!(refusal.text("a.wav", "m"), "a.wav was not sent to m: it is 20.0 MB, and m takes at most 18.8 MB per audio file.");
    }

    #[test]
    fn a_request_is_measured_over_all_its_files() {
        let openai = on(MediaWire::OpenAiResponses, BOTH);
        let clip = item("audio/mpeg", 1000, Some(700.0));
        assert_eq!(openai.check_media_request(&[clip], 0), Ok(()));
        let refusal = openai.check_media_request(&[clip, clip], 0).unwrap_err();
        assert_eq!(refusal.code(), "media-request-too-long");
        assert_eq!(refusal.text("b.mp3", "gpt-x"), "b.mp3 was not sent to gpt-x: the audio of this request runs 23:20, and gpt-x takes at most 23:18.");
        assert_eq!(openai.check_media_request(&[item("audio/mpeg", 1000, None), clip], 0), Ok(()));

        let gemini = on(MediaWire::Gemini, BOTH);
        let film = item("video/mp4", 30 * MB, None);
        assert_eq!(gemini.check_media_request(&[film, film], MB), Ok(()));
        assert_eq!(gemini.check_media_request(&[film, film], 21 * MB).unwrap_err().code(), "media-request-too-large");
        assert_eq!(gemini.check_media_request(&[], 200 * MB), Ok(()));
    }

    #[test]
    fn a_refusal_names_the_file_the_model_and_the_reason() {
        let clip = item("audio/flac", 10, None);
        let film = item("video/x-matroska", 10, None);
        let said = |support: MediaSupport, item: &MediaItem| support.check_media(item).unwrap_err().text("x", "m");
        let silent = MediaInputs { audio: Some(false), video: None };
        assert_eq!(said(on(MediaWire::Gemini, silent), &clip), "x was not sent to m: m takes no audio.");
        assert_eq!(said(on(MediaWire::Gemini, silent), &film), "x was not sent to m: m is not known to take video.");
        assert_eq!(said(on(MediaWire::OpenAiResponses, BOTH), &film), "x was not sent to m: the connection to m cannot carry video files.");
        assert_eq!(said(on(MediaWire::MistralChat, BOTH), &clip), "x was not sent to m: m takes audio as WAV or MP3 here, not FLAC.");
    }

    #[test]
    fn a_modality_list_states_what_it_leaves_out() {
        assert_eq!(MediaInputs::of_modalities(["text", "image", "audio"]), MediaInputs { audio: Some(true), video: Some(false) });
        let stated = MediaInputs { audio: Some(false), video: None };
        assert_eq!(stated.or(BOTH), MediaInputs { audio: Some(false), video: Some(true) });
    }
}
