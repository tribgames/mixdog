//! The audio and video of one request, settled for the route it takes.
//!
//! A file of the message being sent either goes or ends the send: nothing of the message is left out without a word. A file of an
//! earlier message (or of a tool's result) that the route cannot take is left out of this request alone, as a text that is the
//! same on every request, and the conversation keeps it for a route that takes it.
//!
//! Over a request's limits the oldest files go first, down to half of what the limit leaves them, so the next clips of the
//! conversation do not move the cached prefix again. What is left out follows from the messages up to that point alone: a longer
//! conversation leaves out the same files and maybe more.
//!
//! A stored file stays its reference until it is settled, on what is remembered of it: only the bytes of a file that goes are read.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core_api::domain::image_supply::ImageSupply;
use mixdog_core_api::domain::image_supply::SupplyError;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::media_input::MediaItem;
use mixdog_core_api::domain::media_input::MediaRefusal;
use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::media_input::NoMedia;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::DocumentSource;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::NoticePayload;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_protocol::media::MediaKind;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::media_facts::MediaBytes;
use crate::media_facts::MediaPart;
use crate::media_facts::forget;
use crate::media_facts::learn_read;
use crate::media_facts::seconds_of;

pub const OMITTED_AUDIO: &str = "[audio omitted: not sent to this model]";
pub const OMITTED_VIDEO: &str = "[video omitted: not sent to this model]";

/// The provider refused audio or video its model was said to take: the code of a model that takes none
/// ([`MediaRefusal::code`]), by which a client shows the text as it is.
pub const REFUSED: &str = "media-model";
/// The provider refused the request's audio or video as too large.
pub const REFUSED_TOO_LARGE: &str = "media-request-too-large";
/// The provider could not read the file it was given.
pub const REFUSED_FILE: &str = "media-format";

/// What stands between the files a provider refused and the model in the text that tells it.
const WAS_REFUSED_BY: &str = " was refused by ";

/// Whether `error` is about the request's audio or video: decided here or by the provider, and the same on every try.
pub fn is_media_refusal(error: &ProviderError) -> bool {
    error.code.as_deref().is_some_and(|code| code.starts_with("media-"))
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(super) enum Why {
    Unsupported,
    Limit,
}

/// One audio or video file of the request.
struct Clip {
    message: usize,
    slot: usize,
    kind: MediaKind,
    name: String,
    /// With its length estimated where the file states none.
    item: Option<MediaItem>,
    left_out: Option<Why>,
}

impl Clip {
    fn file(&self) -> File {
        File { kind: self.kind, name: self.name.clone(), bytes: self.item.map_or(0, |item| item.bytes) }
    }
}

/// A file as it is known again in the next request, whether its bytes are inline there or stored.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub(super) struct File {
    pub kind: MediaKind,
    pub name: String,
    bytes: u64,
}

impl File {
    /// As the row of an answer records it.
    fn record(&self) -> Value {
        json!([self.kind.name(), self.name, self.bytes])
    }
}

/// The files a request carries, each with whether the route has answered a request that carried it.
pub(super) type Carried = Vec<(File, bool)>;

/// Whether the route `route` took `file` of the message at `at`: a later answer of it says so. An answer without a record (one
/// that was cut, or one this side did not record) counts as one that took it.
fn taken(messages: &[Message], at: usize, route: &str, file: &File) -> bool {
    let file = file.record();
    messages[at + 1..].iter().filter(|message| message.role == Role::Assistant).any(|answer| match &answer.media_taken {
        None => true,
        Some(record) => record["route"] == route && record["files"].as_array().is_some_and(|files| files.contains(&file)),
    })
}

pub(super) struct Settled {
    pub request: Arc<ModelRequest>,
    pub left_out: Vec<(MediaKind, Why)>,
    pub carried: Carried,
}

fn refusal(code: &str, message: String) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    error.code = Some(code.to_owned());
    error.message = message;
    error.should_retry = Some(false);
    error.recovery_terminal = true;
    error
}

fn file_name(name: &str, kind: MediaKind) -> String {
    if name.is_empty() { format!("The {} file", kind.name()) } else { name.to_owned() }
}

/// Which message the person sent last, as the messages are walked in order, and whether the model has answered it. A message the
/// runtime wrote after it is not the person's.
#[derive(Default)]
struct Prompt {
    at: Option<usize>,
    typed: bool,
    answered: bool,
}

impl Prompt {
    fn pass(&mut self, index: usize, message: &Message) {
        match message.role {
            Role::Assistant => {
                self.typed = false;
                self.answered = true;
            }
            Role::User if message.source != Some(MessageSource::TailReminder) => {
                let typed = matches!(message.source, Some(MessageSource::Prompt | MessageSource::Steering));
                if typed || !self.typed {
                    *self = Self { at: Some(index), typed, answered: false };
                }
            }
            _ => {}
        }
    }
}

/// The bytes of a message beside its audio and video, near enough for a limit of a hundred megabytes: its text, its files and
/// what it was recorded as.
fn other_bytes(message: &Message) -> u64 {
    let part = |part: &ContentPart| match part {
        _ if MediaPart::of(part).is_some() => 0,
        ContentPart::Text(text, _) => text.len(),
        ContentPart::Image(ImageSource::Base64 { data, .. } | ImageSource::Url(data)) | ContentPart::File { source: BinarySource::Base64(data), .. } => {
            data.len()
        }
        ContentPart::Document { source: DocumentSource::Base64 { data, .. } | DocumentSource::Text { data, .. }, .. } => data.len(),
        ContentPart::Document { source: DocumentSource::Content(content), .. } => content.to_string().len(),
        ContentPart::Image(ImageSource::FileId(_)) | ContentPart::File { .. } => 0,
    };
    let content = match &message.content {
        Content::Text(text) => text.len(),
        Content::Parts(parts) => parts.iter().map(part).sum(),
    };
    let calls: usize = message.tool_calls.iter().map(|call| call.arguments.to_string().len()).sum();
    let recorded: usize = message.recorded_form().map(|value| value.to_string().len()).sum();
    (content + calls + recorded) as u64
}

pub(super) fn holds_media(messages: &[Message]) -> bool {
    messages.iter().any(|message| matches!(&message.content, Content::Parts(parts) if parts.iter().any(|part| MediaPart::of(part).is_some())))
}

/// The place of the message being sent: the person's last, while nothing has answered it.
fn being_sent(messages: &[Message]) -> Option<usize> {
    let mut prompt = Prompt::default();
    messages.iter().enumerate().for_each(|(index, message)| prompt.pass(index, message));
    prompt.at.filter(|_| !prompt.answered)
}

/// The kinds of the files in the message being sent.
pub(super) fn kinds_sent(messages: &[Message]) -> HashSet<MediaKind> {
    being_sent(messages).map(|at| kinds_of(&messages[at..=at])).unwrap_or_default()
}

fn clips_of(messages: &[Message]) -> Vec<Clip> {
    let mut clips = Vec::new();
    for (index, message) in messages.iter().enumerate() {
        let Content::Parts(parts) = &message.content else { continue };
        for (slot, part) in parts.iter().enumerate() {
            let Some(part) = MediaPart::of(part) else { continue };
            clips.push(Clip { message: index, slot, kind: part.kind, name: part.name.to_owned(), item: part.item(), left_out: None });
        }
    }
    clips
}

/// `request` with every stored file that `wanted` names read: what it is learned, and with `inline` its bytes put in its place. A file
/// that is gone becomes its unavailable text.
async fn read_stored(
    request: Arc<ModelRequest>,
    supply: &dyn ImageSupply,
    inline: bool,
    wanted: impl Fn(&MediaPart<'_>) -> bool,
) -> Result<Arc<ModelRequest>, ProviderError> {
    let mut read: Vec<(usize, usize, ContentPart)> = Vec::new();
    for (index, message) in request.messages.iter().enumerate() {
        let Content::Parts(parts) = &message.content else { continue };
        for (slot, part) in parts.iter().enumerate() {
            let Some(media) = MediaPart::of(part).filter(&wanted) else { continue };
            let MediaBytes::Stored(reference) = media.bytes else { continue };
            match supply.clip(reference).await {
                Ok(data) => {
                    learn_read(reference, media.mime, media.name, &data);
                    if inline && let ContentPart::File { mime_type, filename, .. } = part {
                        let file =
                            ContentPart::File { source: BinarySource::Base64(data), mime_type: mime_type.clone(), filename: filename.clone(), text: None };
                        read.push((index, slot, file));
                    }
                }
                Err(SupplyError::Unavailable(why)) => {
                    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
                    let name = file_name(media.name, media.kind);
                    error.message = format!("Nothing was sent. {name} could not be read just now ({why}). Try again in a moment.");
                    return Err(error);
                }
                Err(SupplyError::Missing | SupplyError::Corrupt | SupplyError::NotAnImage(_)) => {
                    forget(reference, media.mime, media.name);
                    let name = if media.name.is_empty() { media.mime } else { media.name };
                    read.push((index, slot, ContentPart::Text(format!("[attachment unavailable: {name}]"), None)));
                    let payload = NoticePayload::new("attachment-not-read").param("file", name).param("reason", "missing");
                    let told = format!("The model was not given the content of {name}: its stored copy is gone.");
                    request.options.send_identity.raise_coded_notice_once(told, true, payload);
                }
            }
        }
    }
    if read.is_empty() {
        return Ok(request);
    }
    let mut request = Arc::unwrap_or_clone(request);
    for (index, slot, part) in read {
        let Content::Parts(parts) = &mut request.messages[index].content else { unreachable!("a file sits in parts") };
        parts[slot] = part;
    }
    Ok(Arc::new(request))
}

/// What the route's checks need of a stored file nobody has read yet; a kind the route takes nothing of needs none.
pub(super) async fn learn(request: Arc<ModelRequest>, support: &MediaSupport, supply: &dyn ImageSupply) -> Result<Arc<ModelRequest>, ProviderError> {
    read_stored(request, supply, false, |media| support.media(media.kind).is_ok() && !media.is_known()).await
}

/// The settled request with the bytes of the stored files it still holds.
pub(super) async fn with_bytes(request: Arc<ModelRequest>, supply: &dyn ImageSupply) -> Result<Arc<ModelRequest>, ProviderError> {
    read_stored(request, supply, true, |_| true).await
}

/// Why `clip` cannot go on `support`, as a code and the text that names the file and the model.
fn cannot_go(clip: &Clip, support: &MediaSupport, model: &str) -> Option<(&'static str, String)> {
    let name = file_name(&clip.name, clip.kind);
    match &clip.item {
        None => Some(("media-format", format!("{name} was not sent to {model}: its data is not readable {}.", clip.kind.name()))),
        Some(item) => support.check_media(item).err().map(|refused| (refused.code(), refused.text(&name, model))),
    }
}

/// Refuses a settled request whose audio or video `wire` cannot carry, for an adapter whose endpoint tells what it takes only once
/// it is connected.
pub(crate) fn check_wire(request: &ModelRequest, wire: MediaWire) -> Result<(), ProviderError> {
    let support = MediaSupport::documents(false, None).with_media(MediaInputs { audio: Some(true), video: Some(true) }, wire);
    let refused = clips_of(&request.messages).iter().find_map(|clip| cannot_go(clip, &support, &request.model));
    refused.map_or(Ok(()), |(code, text)| Err(refusal(code, text)))
}

/// `request` with its audio and video settled for `route`, which takes `support` on `wire`. `refused` tells why the provider has
/// refused this model a file already: one of an earlier message is left out, a new one is tried.
pub(super) fn settle(
    request: Arc<ModelRequest>,
    support: MediaSupport,
    wire: MediaWire,
    route: &str,
    refused: impl Fn(&File) -> Option<Why>,
) -> Result<Settled, ProviderError> {
    let messages = &request.messages;
    let mut clips = clips_of(messages);
    let sending = being_sent(messages);
    // Only OpenAI's Responses form documents an audio part in a tool's result, and the encoders write one nowhere else.
    let in_tool_result = if wire == MediaWire::OpenAiResponses {
        support
    } else {
        MediaSupport { audio: support.audio.and(Err(NoMedia::Endpoint)), video: support.video.and(Err(NoMedia::Endpoint)), ..support }
    };
    let mut blocked: Vec<(&'static str, String)> = Vec::new();
    for clip in &mut clips {
        let new = sending == Some(clip.message);
        let support = if messages[clip.message].role == Role::Tool { &in_tool_result } else { &support };
        match cannot_go(clip, support, &request.model) {
            Some(blocker) if new => blocked.push(blocker),
            Some(_) => clip.left_out = Some(Why::Unsupported),
            None if new => {}
            None => clip.left_out = refused(&clip.file()),
        }
        // Counted from here on, where a file without a length must weigh something.
        if let Some(item) = &mut clip.item {
            item.seconds = Some(seconds_of(item));
        }
    }
    if let Some((refused, name)) = over_the_limits(&request, &mut clips, &support, sending) {
        blocked.push((refused.code(), refused.text(&file_name(&name, refused.kind), &request.model)));
    }
    if let Some((code, _)) = blocked.first() {
        let code = *code;
        return Err(refusal(code, blocked.into_iter().map(|(_, text)| text).collect::<Vec<_>>().join(" ")));
    }
    let left_out: Vec<(MediaKind, Why)> = clips.iter().filter_map(|clip| Some((clip.kind, clip.left_out?))).collect();
    let carried = clips.iter().filter(|clip| clip.left_out.is_none()).map(|clip| (clip.file(), taken(messages, clip.message, route, &clip.file()))).collect();
    if left_out.is_empty() {
        return Ok(Settled { request, left_out, carried });
    }
    let mut request = Arc::unwrap_or_clone(request);
    for clip in clips.iter().filter(|clip| clip.left_out.is_some()) {
        let Content::Parts(parts) = &mut request.messages[clip.message].content else { unreachable!("a clip sits in parts") };
        let text = match clip.kind {
            MediaKind::Audio => OMITTED_AUDIO,
            MediaKind::Video => OMITTED_VIDEO,
        };
        parts[clip.slot] = ContentPart::Text(text.to_owned(), None);
    }
    Ok(Settled { request: Arc::new(request), left_out, carried })
}

/// Marks the clips the request's limits leave out, and answers the refusal of the message at `sending` (the person's, not answered
/// yet) when its own clips do not fit, with the name of the clip it names. Once a message is answered its clips are history like any
/// other: the oldest go first, and a newer one of a tool's result stays.
fn over_the_limits(request: &ModelRequest, clips: &mut [Clip], support: &MediaSupport, sending: Option<usize>) -> Option<(MediaRefusal, String)> {
    let limited = [MediaKind::Audio, MediaKind::Video]
        .into_iter()
        .filter_map(|kind| support.media(kind).ok())
        .any(|media| media.request_bytes.is_some() || media.request_decoded_bytes.is_some());
    if !limited {
        return None;
    }
    // `times` 2 asks whether the clips take at most half of what the limits leave them.
    let check = |clips: &[Clip], kept: &[usize], other: u64, times: usize| {
        let items: Vec<MediaItem> = kept.iter().filter_map(|&at| clips[at].item).collect();
        support.check_media_request(&items.repeat(times), other)
    };
    let mut other: u64 = request.tools.iter().map(|tool| (tool.name.len() + tool.description.len() + tool.input_schema.to_string().len()) as u64).sum();
    let mut prompt = Prompt::default();
    let mut kept: Vec<usize> = Vec::new();
    let mut next = 0;
    for (index, message) in request.messages.iter().enumerate() {
        prompt.pass(index, message);
        other += other_bytes(message);
        while next < clips.len() && clips[next].message == index {
            if clips[next].left_out.is_none() {
                kept.push(next);
            }
            next += 1;
        }
        if check(clips, &kept, other, 1).is_ok() {
            continue;
        }
        // Down to half, but for what this message brings, the person's message still to be answered, and the last clip there is.
        let unanswered = prompt.at.filter(|_| !prompt.answered);
        while kept.len() > 1
            && check(clips, &kept, other, 2).is_err()
            && let Some(oldest) = kept.iter().position(|&at| clips[at].message != index && Some(clips[at].message) != unanswered)
        {
            clips[kept.remove(oldest)].left_out = Some(Why::Limit);
        }
        while check(clips, &kept, other, 1).is_err()
            && let Some(oldest) = kept.iter().position(|&at| Some(clips[at].message) != unanswered)
        {
            clips[kept.remove(oldest)].left_out = Some(Why::Limit);
        }
        let Err(refused) = check(clips, &kept, other, 1) else { continue };
        if sending.is_some() && unanswered == sending {
            let name = kept.iter().rev().map(|&at| &clips[at]).find(|clip| clip.kind == refused.kind).map(|clip| clip.name.clone());
            return Some((refused, name.unwrap_or_default()));
        }
        while check(clips, &kept, other, 1).is_err() && !kept.is_empty() {
            clips[kept.remove(0)].left_out = Some(Why::Limit);
        }
    }
    None
}

/// What a provider answered one session about the audio and video of one model.
#[derive(Default)]
struct Answered {
    /// The kinds it does not take.
    kinds: HashSet<MediaKind>,
    /// The files it did not take, though it takes their kind.
    files: HashMap<File, Why>,
}

/// The audio and video a provider refused at run time, by session and model. The next request leaves those files out as history,
/// so one refused message does not end every turn after it.
#[derive(Default)]
pub(super) struct Refused(Mutex<HashMap<(String, String), Answered>>);

impl Refused {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<(String, String), Answered>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn why(&self, session: &str, model: &str, file: &File) -> Option<Why> {
        let answered = self.lock();
        let answered = answered.get(&(session.to_owned(), model.to_owned()))?;
        if answered.kinds.contains(&file.kind) { Some(Why::Unsupported) } else { answered.files.get(file).copied() }
    }

    pub(super) fn forget(&self, session: &str) {
        self.lock().retain(|(s, _), _| s != session);
    }
}

/// The audio and video `messages` hold, by kind.
pub(crate) fn kinds_of(messages: &[Message]) -> HashSet<MediaKind> {
    let parts = messages.iter().filter_map(|message| if let Content::Parts(parts) = &message.content { Some(parts) } else { None }).flatten();
    parts.filter_map(|part| MediaPart::of(part).map(|media| media.kind)).collect()
}

/// Whether `said` says of `kind` itself that it is not supported: one of its sentences does, naming the kind as input and not as a
/// part of a model's or an endpoint's name. `final_answer` tells an answer that is the same on every try, where more wordings count.
pub(crate) fn says_unsupported(said: &str, kind: MediaKind, final_answer: bool) -> bool {
    const PLAIN: [&str; 4] = ["not support", "n't support", "unsupported", "that support"];
    const KINDS: [&str; 7] = ["audio", "video", "image", "text", "file", "document", "pdf"];
    const FINAL: [&str; 9] =
        ["not available", "not served", "not serve", "n't serve", "not accept", "n't accept", "not implemented", "only supported", "only available"];
    // "audio/video" lists kinds, where "audio/mp4" and "/v1/audio/speech" are one name.
    let lists = |word: &str| word.split('/').all(|item| item.split('_').any(|part| KINDS.contains(&part.trim_end_matches('s'))));
    let said = said.to_ascii_lowercase();
    said.split(['\n', ';']).flat_map(|line| line.split(". ")).any(|sentence| {
        let refuses = PLAIN.iter().any(|words| sentence.contains(words)) || final_answer && FINAL.iter().any(|words| sentence.contains(words));
        let mut words = sentence
            .split(|c: char| !(c.is_alphanumeric() || "_-/.".contains(c)))
            .map(|word| word.trim_matches(['.', '-']))
            .filter(|w| !w.is_empty())
            .peekable();
        refuses
            && std::iter::from_fn(|| words.next().map(|word| (word, words.peek().copied()))).any(|(word, next)| {
                let named = word.strip_prefix(kind.name()).is_some_and(|rest| rest.starts_with('/'))
                    || word.split('_').any(|part| part.trim_end_matches('s') == kind.name())
                    || lists(word) && word.split(['/', '_']).any(|part| part.trim_end_matches('s') == kind.name());
                named && !next.is_some_and(|next| next.starts_with("model"))
            })
    })
}

/// One attempt of a request that holds audio or video, whose failure may be the provider refusing it.
pub(super) struct Attempt {
    pub refused: Arc<Refused>,
    pub route: String,
    pub session: Option<String>,
    pub model: String,
    pub carried: Carried,
}

/// What a provider refuses of the audio or video of a request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Refuses {
    Kind,
    /// More than it takes, counted over every file of the request.
    Size,
    /// A file it cannot read.
    File,
    /// The request, without a reason.
    Unsaid,
}

impl Attempt {
    /// `error`, or what it is when it refuses this request's audio or video: the end of the send, in plain words and with the
    /// provider's own. Another try of the same request, or of one without the file, is not made.
    pub(super) fn told(&self, error: ProviderError) -> ProviderError {
        if is_media_refusal(&error) {
            self.keep_told(&error);
            return error;
        }
        let Some((what, kinds)) = self.refuses(&error) else { return error };
        // No provider names the file: one it cannot read is one it has not taken before, if there is any, else the newest.
        let of_kind = || self.carried.iter().filter(|(file, _)| kinds.contains(&file.kind));
        let new: Vec<File> = of_kind().filter(|(_, taken)| !taken).map(|(file, _)| file.clone()).collect();
        let files = match what {
            Refuses::Unsaid => new,
            Refuses::File if !new.is_empty() => new,
            Refuses::File => of_kind().next_back().map(|(file, _)| file.clone()).into_iter().collect(),
            Refuses::Kind | Refuses::Size => of_kind().map(|(file, _)| file.clone()).collect(),
        };
        self.leave_out(what, &files);
        let (code, why) = match what {
            Refuses::Kind => (REFUSED, "the provider does not take it for this model"),
            Refuses::Size => (REFUSED_TOO_LARGE, "the provider finds it too large or too long"),
            Refuses::File => (REFUSED_FILE, "the provider cannot read it"),
            Refuses::Unsaid => return error,
        };
        let names: Vec<String> = files.iter().map(|file| file_name(&file.name, file.kind)).collect();
        let words = error.message.trim();
        let mut told = error.clone();
        told.kind = ErrorKind::InvalidRequest;
        told.code = Some(code.to_owned());
        told.should_retry = Some(false);
        told.retry_after = None;
        told.recovery_terminal = true;
        told.message = format!("{}{WAS_REFUSED_BY}{}: {why}.", names.join(", "), self.model);
        if !words.is_empty() {
            told.message.push_str(&format!(" It answered: {words}"));
        }
        told
    }

    /// Remembers a provider's refusal that another core told already (the connected PC that sent the request), by the files it names.
    fn keep_told(&self, error: &ProviderError) {
        let what = match error.code.as_deref() {
            Some(REFUSED) => Refuses::Kind,
            Some(REFUSED_TOO_LARGE) => Refuses::Size,
            Some(REFUSED_FILE) => Refuses::File,
            _ => return,
        };
        let Some((names, _)) = error.message.split_once(WAS_REFUSED_BY) else { return };
        let names = format!(", {names}, ");
        let named = |file: &File| names.contains(&format!(", {}, ", file_name(&file.name, file.kind)));
        let files: Vec<File> = self.carried.iter().filter(|(file, _)| named(file)).map(|(file, _)| file.clone()).collect();
        self.leave_out(what, &files);
    }

    /// The next requests of the session leave `files` out as history.
    fn leave_out(&self, what: Refuses, files: &[File]) {
        let Some(session) = self.session.as_ref().filter(|_| !files.is_empty()) else { return };
        let mut refused = self.refused.lock();
        let answered = refused.entry((session.clone(), self.model.clone())).or_default();
        let why = match what {
            Refuses::Kind => return answered.kinds.extend(files.iter().map(|file| file.kind)),
            Refuses::Size => Why::Limit,
            Refuses::File | Refuses::Unsaid => Why::Unsupported,
        };
        answered.files.extend(files.iter().map(|file| (file.clone(), why)));
    }

    fn refuses(&self, error: &ProviderError) -> Option<(Refuses, Vec<MediaKind>)> {
        // OpenAI's codes for an audio file it does not take, beside `audio_too_large`.
        const UNREADABLE: [&str; 3] = ["invalid_audio", "audio_too_short", "missing_audio_sample_rate"];
        let request_refusal = matches!(error.kind, ErrorKind::InvalidRequest | ErrorKind::Unknown | ErrorKind::RequestTooLarge | ErrorKind::Transient)
            && error.transport.is_none();
        if !request_refusal || error.image_refusal.is_some() || error.tail_refusal.is_some() {
            return None;
        }
        let said = format!("{} {}", error.code.as_deref().unwrap_or(""), error.message).to_ascii_lowercase();
        let carried: Vec<MediaKind> =
            [MediaKind::Audio, MediaKind::Video].into_iter().filter(|kind| self.carried.iter().any(|(file, _)| file.kind == *kind)).collect();
        let of = |what: Refuses, about: &dyn Fn(MediaKind) -> bool| {
            let kinds: Vec<MediaKind> = carried.iter().copied().filter(|kind| about(*kind)).collect();
            (!kinds.is_empty()).then_some((what, kinds))
        };
        if said.contains("audio_too_large") || said.contains("video_too_large") {
            return of(Refuses::Size, &|kind| said.contains(kind.name()));
        }
        if UNREADABLE.iter().any(|code| said.contains(code)) {
            return of(Refuses::File, &|kind| kind == MediaKind::Audio);
        }
        let final_answer = matches!(error.status, Some(400 | 404 | 405 | 415 | 422 | 501));
        if let Some(unsupported) = of(Refuses::Kind, &|kind| says_unsupported(&said, kind, final_answer)) {
            return Some(unsupported);
        }
        let too_large = error.kind == ErrorKind::RequestTooLarge;
        if !too_large && !(error.kind == ErrorKind::InvalidRequest && matches!(error.status, Some(400 | 415 | 422))) || is_of_the_request(error, &said) {
            return None;
        }
        let named = |kind: MediaKind| said.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| word.trim_end_matches('s') == kind.name());
        of(if too_large { Refuses::Size } else { Refuses::File }, &named)
            .or_else(|| of(Refuses::Unsaid, &|_| !["image", "text", "string"].iter().any(|other| said.contains(other))))
    }

    /// The provider answered, so it takes what the request carried.
    fn taken(&self) {
        if let Some(session) = &self.session {
            let mut refused = self.refused.lock();
            let answered = refused.entry((session.clone(), self.model.clone())).or_default();
            for (file, _) in &self.carried {
                answered.kinds.remove(&file.kind);
                answered.files.remove(file);
            }
        }
    }

    /// What the answer's row keeps of the audio and video this request was the first to bring the route.
    fn record(&self) -> Value {
        let files: Vec<Value> = self.carried.iter().filter(|(_, taken)| !taken).map(|(file, _)| file.record()).collect();
        json!({ "route": self.route, "files": files })
    }
}

/// Whether a refusal of the request says that it is about its length, its tools, its replayed reasoning, its model or its account.
fn is_of_the_request(error: &ProviderError, said: &str) -> bool {
    use crate::providers::rejections;
    use crate::retry::classify::wording_kind;
    const ABOUT: [&str; 9] = ["tool", "function", "schema", "quota", "billing", "credit", "api key", "overloaded", "capacity"];
    wording_kind(ErrorKind::InvalidRequest, &error.message) == ErrorKind::ContextOverflow
        || rejections::is_thinking_replay_rejection(error.status, &error.message)
        || rejections::names_unknown_model(error.status, said)
        || ABOUT.iter().any(|about| said.contains(about))
}

/// The outcome of an attempt, now or later in the stream: an error without the bytes of the request's files, and a refusal of its audio
/// or video told as one.
#[allow(clippy::result_large_err, reason = "the adapter's own result, handed on")]
pub(super) fn watched(attempt: Option<Attempt>, sent: Result<Box<dyn ModelStream>, ProviderError>) -> Result<Box<dyn ModelStream>, ProviderError> {
    match sent {
        Ok(inner) => Ok(Box::new(ToldStream { inner, attempt, metadata: Map::new(), completed: None })),
        Err(error) => Err(told(attempt.as_ref(), error)),
    }
}

fn told(attempt: Option<&Attempt>, error: ProviderError) -> ProviderError {
    let error = super::without_file_bytes(error);
    match attempt {
        Some(attempt) => attempt.told(error),
        None => error,
    }
}

struct ToldStream {
    inner: Box<dyn ModelStream>,
    attempt: Option<Attempt>,
    /// The metadata the provider gave the answer: a later event of it takes the place of an earlier one.
    metadata: Map<String, Value>,
    /// The end of the answer, held back for its record.
    completed: Option<StreamEvent>,
}

#[async_trait]
impl ModelStream for ToldStream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        if let Some(completed) = self.completed.take() {
            return Some(Ok(completed));
        }
        match (self.inner.next().await, &self.attempt) {
            (Some(Err(error)), attempt) => Some(Err(told(attempt.as_ref(), error))),
            (Some(Ok(StreamEvent::ProviderMetadata(Value::Object(metadata)))), Some(_)) => {
                self.metadata.clone_from(&metadata);
                Some(Ok(StreamEvent::ProviderMetadata(Value::Object(metadata))))
            }
            (Some(Ok(completed @ StreamEvent::Completed { .. })), Some(attempt)) => {
                attempt.taken();
                self.completed = Some(completed);
                let mut metadata = std::mem::take(&mut self.metadata);
                metadata.insert("media".to_owned(), attempt.record());
                Some(Ok(StreamEvent::ProviderMetadata(Value::Object(metadata))))
            }
            (event, _) => event,
        }
    }
    fn delivery(&self) -> DeliveryState {
        self.inner.delivery()
    }
    fn on_wire_left(&mut self, left: Arc<dyn Fn() + Send + Sync>) {
        self.inner.on_wire_left(left);
    }
}

#[cfg(test)]
mod tests;
