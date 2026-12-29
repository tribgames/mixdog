//! Call API of the office/PDF extension pool (RL §11). The dispatcher keeps
//! a FIFO per session, round-robin across sessions, a per-session in-flight
//! cap of ⌈W/2⌉ and a global pending cap (beyond it: `Overloaded`). Chunks
//! flow under a per-call byte window; consuming a chunk returns its credit.

use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;

use super::common::AbsPath;
use super::common::EventSource;

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExtCall {
    /// Fairness key (per-session FIFO, round-robin).
    pub thread: ThreadId,
    pub method: String,
    pub params: JsonValue,
    /// Approved absolute paths the call may touch.
    pub paths: Vec<AbsPath>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExtExit {
    Code(i32),
    Signal(i32),
    /// Ended by "Stop office worker".
    Stopped,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExtError {
    /// Global pending cap reached.
    Overloaded,
    Cancelled,
    /// The worker exited while serving the call.
    HostExited {
        exit: ExtExit,
    },
    /// No extension host on this machine (e.g. SSH server without Node).
    Unavailable {
        reason: String,
    },
    Failed {
        code: String,
        message: String,
    },
    UnknownWorker,
}

impl std::fmt::Display for ExtExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Code(code) => write!(f, "exit code {code}"),
            Self::Signal(signal) => write!(f, "signal {signal}"),
            Self::Stopped => f.write_str("stopped"),
        }
    }
}

impl std::fmt::Display for ExtError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Overloaded => f.write_str("extension worker queue is full; try again shortly"),
            Self::Cancelled => f.write_str("operation cancelled"),
            Self::HostExited { exit } => write!(f, "extension worker exited ({exit})"),
            Self::Unavailable { reason } => {
                if reason.is_empty() {
                    f.write_str("extension worker is unavailable")
                } else {
                    f.write_str(reason)
                }
            }
            Self::Failed { code, message } => {
                if !message.is_empty() {
                    f.write_str(message)
                } else if !code.is_empty() {
                    write!(f, "extension worker failed ({code})")
                } else {
                    f.write_str("extension worker failed")
                }
            }
            Self::UnknownWorker => f.write_str("extension worker not found"),
        }
    }
}

impl std::error::Error for ExtError {}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExtFrame {
    Chunk(Vec<u8>),
    /// Last frame.
    Done(Result<JsonValue, ExtError>),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ExtWorkerId(pub u32);

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ExtWorkerState {
    Idle,
    /// No timer reclaims a busy slot.
    Busy {
        call: u64,
        since_seq: u64,
    },
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ExtWorkerStatus {
    pub id: ExtWorkerId,
    pub state: ExtWorkerState,
}

/// What keeps the shared render browser open: dropping it ends the use (Node's pool slot).
pub type BrowserHold = Box<dyn std::any::Any + Send>;

/// The shared render browser: the DevTools WebSocket URL of a running browser,
/// launching it when none is, together with the hold that keeps it from closing
/// for idleness until the caller is done. Implemented by the extension host, which
/// owns the browser's launch, idle close and process guarding. There is no way to
/// get the URL without the hold, as Node's pool gives no browser without a slot.
#[async_trait::async_trait]
pub trait BrowserEndpoint: Send + Sync {
    async fn lease(&self) -> Result<(String, BrowserHold), String>;
}

/// The text provider lowering gives an attached document (`media-normalization.mjs`), computed by
/// the extension host's Node so it equals Node's byte for byte. The bytes arrive base64, as a
/// message part carries them. `thread` is the call's fairness key.
#[async_trait::async_trait]
pub trait DocumentText: Send + Sync {
    /// `officeTextForFile` for a docx/xlsx/pptx/xlsm: the extracted text, or `None` when the
    /// container cannot be read or is over the lowering caps (the caller then uses the plain
    /// description). `filename` picks the format, else the package's own parts do.
    async fn office_text(&self, thread: &ThreadId, filename: &str, data_base64: &str) -> Result<Option<String>, ExtError>;

    /// `extractPdfText`: the text of the PDF's first pages, or the fixed "PDF text unavailable"
    /// text for bytes the parser rejects. An environment failure (the machine, not the bytes) is
    /// an error and must never become text.
    async fn pdf_text(&self, thread: &ThreadId, data_base64: &str) -> Result<String, ExtError>;

    /// The text-layer counts Node's PDF intake prices a PDF with (`inspectPdfBuffer` with
    /// `measureText`, `attachments/store.mjs`): the counts, or the parser's own message for bytes
    /// it rejects (the text Node's intake throws). A native-PDF provider's page limit is the
    /// caller's to apply to `page_count`. An environment failure or the 60 s intake timeout is an
    /// error.
    async fn pdf_counts(&self, thread: &ThreadId, data_base64: &str) -> Result<PdfIntake, ExtError>;

    /// `convertLegacyOfficeBuffer` (`attachments/legacy-office.mjs`): a legacy Office attachment (`.doc`, `.xls`, `.ppt`) saved
    /// by LibreOffice as the OOXML package `kind` (`docx`, `xlsx`, `pptx`). A conversion that cannot run (LibreOffice missing, a
    /// damaged or protected file, bytes that are not a legacy file) is `ExtError::Failed` carrying the converter's message, which
    /// the caller shows the model as text. A host with no document engine answers the same way.
    async fn legacy_office(&self, thread: &ThreadId, filename: &str, kind: &str, data_base64: &str) -> Result<LegacyPackage, ExtError> {
        let _ = (thread, filename, data_base64);
        Err(ExtError::Failed {
            code: "unavailable".to_owned(),
            message: format!(
                "converting a legacy Office file to .{kind} needs the document engine, which is not available here. Open it in Microsoft Office and save it as .{kind}, then attach that copy."
            ),
        })
    }
}

/// A legacy Office attachment saved as an OOXML package.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LegacyPackage {
    /// The package, base64.
    pub data_base64: String,
    /// `<stem>.<kind>`.
    pub filename: String,
}

/// `resizeImageBuffer`'s answer for the read tool: the (possibly re-encoded) image and its sizes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ResizedImage {
    /// Base64, as Node returns it.
    pub data_base64: String,
    /// `image/<format>`.
    pub mime: String,
    pub original_w: u32,
    pub original_h: u32,
    pub display_w: u32,
    pub display_h: u32,
}

/// Why an image could not be resized, other than there being no resizer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ImageResizeError {
    /// Node's `INVALID_IMAGE_DATA`: the decoder rejected the bytes.
    Invalid,
    /// The resizer's host failed (a dead worker): the image was not judged, and this is never
    /// the same as there being no `sharp`.
    Host(ExtError),
}

/// The read tool's image resize (`resizeImageBuffer(bytes, ext)` in `read-image-resize.mjs`),
/// run by the extension host's `sharp` so the bytes equal Node's. `Ok(None)` is Node's `null`: no
/// resizer (no `sharp`, or an empty buffer). `ext` is the format name (`png`, `jpeg`, `gif`,
/// `webp`); `thread` is the call's fairness key.
#[async_trait::async_trait]
pub trait ImageResizer: Send + Sync {
    async fn resize(&self, thread: &ThreadId, bytes: &[u8], ext: &str) -> Result<Option<ResizedImage>, ImageResizeError>;
}
/// A tool's image fitted for an agent's history.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct FittedToolImage {
    pub data: Vec<u8>,
    /// `image/<format>`.
    pub mime: String,
    pub original_w: u32,
    pub original_h: u32,
    pub display_w: u32,
    pub display_h: u32,
    /// Re-encoded at a lower quality than its source.
    pub recompressed: bool,
}

/// Why a tool's image is left out of what the agent is given.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ToolImageFitError {
    /// Empty, or the decoder rejected the bytes.
    Unreadable,
    /// Over the agent's byte ceiling even at the lowest quality.
    TooLarge,
    /// The fitter's host failed: the image was not judged.
    Host(ExtError),
}

/// Fits a tool's image (format `ext`) to the display box and the history budget inside `max_raw_bytes`, the agent's
/// own ceiling, outside the core's process.
#[async_trait::async_trait]
pub trait ToolImageFitter: Send + Sync {
    async fn fit(&self, bytes: &[u8], ext: &str, max_raw_bytes: usize) -> Result<FittedToolImage, ToolImageFitError>;
}

/// The image profile of a provider (`imageProfileForProvider`): the edge and patch limits
/// `resizeImageBuffer` fits an image into.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ImageProfile {
    Anthropic,
    OpenAi,
    /// A Claude model from 4.7 on: 2,576 px, 4,784 patches of 28 (`/build-with-claude/vision`).
    ClaudeHigh,
    /// GPT 5.2 at any detail: 2,048 px, 6,144 patches of 32 (`/api/docs/guides/images-vision`).
    OpenAiWide,
    /// A GPT model at the detail `original`: 6,000 px, 10,000 patches of 32 (same page).
    OpenAiOriginal,
}

impl ImageProfile {
    /// The name the extension host takes a profile by.
    pub fn name(self) -> &'static str {
        match self {
            Self::Anthropic => "anthropic",
            Self::OpenAi => "openai",
            Self::ClaudeHigh => "anthropic-high",
            Self::OpenAiWide => "openai-wide",
            Self::OpenAiOriginal => "openai-original",
        }
    }

    /// The largest a Claude model reads a picture at.
    pub fn of_claude(model: &str) -> Self {
        let name = model.rsplit_once("claude-").map_or("", |(_, name)| name);
        let version = ["fable-", "mythos-", "opus-", "sonnet-", "haiku-"].iter().find_map(|family| version(name.strip_prefix(family)?));
        if version.is_some_and(|version| version >= (4, 7)) { Self::ClaudeHigh } else { Self::Anthropic }
    }

    /// The largest `model` reads a picture at, where the provider states more than the profile its pictures are held to
    /// otherwise; `None` for every other model, whose pictures stay as they are.
    pub fn largest(provider: &str, model: &str) -> Option<Self> {
        if provider.starts_with("anthropic") || provider.contains("vertex") {
            return Some(Self::of_claude(model)).filter(|profile| *profile == Self::ClaudeHigh);
        }
        if provider != "openai" && !provider.starts_with("openai-") || ["mini", "nano"].iter().any(|small| model.contains(small)) {
            return None;
        }
        match version(model.strip_prefix("gpt-")?)? {
            (5, 2) => Some(Self::OpenAiWide),
            version if version >= (5, 4) => Some(Self::OpenAiOriginal),
            _ => None,
        }
    }

    /// Whether a GPT model reads a picture at its own size only where the request says so: the `auto` detail of 5.4 is `high`,
    /// that of every later one `original`.
    pub fn asks_for_original(model: &str) -> bool {
        model.strip_prefix("gpt-").and_then(version) == Some((5, 4))
    }
}

/// The major and minor number `name` begins with (`5-6`, `5.6-sol`); a date after the major one is no minor.
fn version(name: &str) -> Option<(u32, u32)> {
    let mut numbers = name.split(['-', '.']).map(|part| part[..part.bytes().take_while(u8::is_ascii_digit).count()].parse::<u32>().ok());
    Some((numbers.next()??, numbers.next().flatten().filter(|minor| *minor < 100).unwrap_or(0)))
}

#[cfg(test)]
mod image_profile_tests {
    use super::ImageProfile::{self, ClaudeHigh, OpenAiOriginal, OpenAiWide};

    #[test]
    fn the_largest_size_is_the_models_and_none_where_nobody_states_one() {
        for (provider, model, largest) in [
            ("anthropic-oauth", "claude-opus-5-6[1m]", Some(ClaudeHigh)),
            ("anthropic", "claude-opus-4-8", Some(ClaudeHigh)),
            ("vertex-ai", "claude-sonnet-5@20260101", Some(ClaudeHigh)),
            ("anthropic", "claude-fable-5", Some(ClaudeHigh)),
            ("anthropic", "claude-opus-4-20250514", None),
            ("anthropic", "claude-haiku-4-5-20251001", None),
            ("anthropic", "claude-3-7-sonnet-latest", None),
            ("vertex-ai", "gemini-4-pro", None),
            ("openai-oauth", "gpt-5.6-sol", Some(OpenAiOriginal)),
            ("openai", "gpt-6-astra", Some(OpenAiOriginal)),
            ("openai", "gpt-5.4", Some(OpenAiOriginal)),
            ("openai", "gpt-5.4-mini", None),
            ("openai", "gpt-5.2-codex", Some(OpenAiWide)),
            ("openai", "gpt-5.1", None),
            ("openrouter", "claude-opus-5-6", None),
            ("gemini", "gemini-4-pro", None),
        ] {
            assert_eq!(ImageProfile::largest(provider, model), largest, "{provider} {model}");
        }
    }
}

/// Why the composer's resize gave no image other than there being no `sharp`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum ProfiledResizeError {
    /// The decoder rejected the bytes: Node's `invalid or corrupt image data: ...` sentence.
    Invalid(String),
    Host(ExtError),
}

/// The composer's image resize (`resizeImageBuffer(bytes, ext, { profile })` from
/// `imageAttachmentFromBuffer`). `Ok(None)` is Node's `null`: no resizer.
#[async_trait::async_trait]
pub trait ProfiledImageResizer: Send + Sync {
    async fn resize_profiled(&self, thread: &ThreadId, bytes: &[u8], ext: &str, profile: ImageProfile) -> Result<Option<ResizedImage>, ProfiledResizeError>;
}

/// What Node's PDF intake made of the bytes.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum PdfIntake {
    Counts(PdfCounts),
    /// The parser rejected the bytes; the message is exactly what Node's intake throws.
    Rejected(String),
}

/// How much of a PDF reads as text: its pages, the pages with a text layer, and the characters
/// those hold.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PdfCounts {
    pub page_count: u64,
    pub text_pages: u64,
    pub text_chars: u64,
}

pub trait ExtPool: Send + Sync {
    /// Queues the call. Dropping the returned stream sends `cancel`; the
    /// worker's slot stays occupied until it answers or exits.
    fn call(&self, call: ExtCall) -> Result<Box<dyn EventSource<ExtFrame>>, ExtError>;
    fn status(&self) -> Vec<ExtWorkerStatus>;
    /// Terminates the worker's job object; its call ends `HostExited{Stopped}`.
    fn stop_worker(&self, worker: ExtWorkerId) -> Result<(), ExtError>;
}
