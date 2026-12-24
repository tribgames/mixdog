//! What becomes of a request's audio and video, by the route it takes: refused with the message being sent, left out of what came
//! before, or sent; and what a provider's own refusal of them is told as.

use std::sync::Mutex;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::media_input::InlineMedia;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::ToolCall;
use serde_json::Value;

use super::*;
use crate::media_facts::tests::wav;
use crate::registry::egress::EgressGuard;

const HEARS: MediaInputs = MediaInputs { audio: Some(true), video: Some(true) };
const DEAF: MediaInputs = MediaInputs { audio: Some(false), video: Some(false) };

fn on(wire: MediaWire, inputs: MediaInputs) -> MediaSupport {
    MediaSupport::documents(true, None).with_media(inputs, wire)
}

fn clip(name: &str, seconds: u32) -> ContentPart {
    ContentPart::File { source: BinarySource::Base64(STANDARD.encode(wav(seconds))), mime_type: "audio/wav".into(), filename: Some(name.into()), text: None }
}

fn text(words: &str) -> ContentPart {
    ContentPart::Text(words.into(), None)
}

fn user(parts: Vec<ContentPart>) -> Message {
    let mut message = Message::new(Role::User, Content::Parts(parts));
    message.source = Some(MessageSource::Prompt);
    message
}

fn reply() -> Message {
    Message::new(Role::Assistant, Content::Text("ok".into()))
}

fn request(messages: Vec<Message>) -> Arc<ModelRequest> {
    Arc::new(ModelRequest { model: "m".into(), messages, tools: Vec::new(), options: RequestOptions::default() })
}

fn settled(messages: Vec<Message>, support: MediaSupport, wire: MediaWire) -> Result<Settled, ProviderError> {
    settle(request(messages), support, wire, "base/m", |_| None)
}

/// The names of the clips a settled request still holds.
fn names(settled: &Settled) -> Vec<&str> {
    settled.carried.iter().map(|(file, _)| file.name.as_str()).collect()
}

#[test]
fn a_new_message_with_audio_the_route_cannot_take_is_refused_naming_each_file() {
    let message = || vec![user(vec![text("listen"), clip("a.wav", 1), clip("b.wav", 1)])];
    let refused = settled(message(), on(MediaWire::OpenAiResponses, DEAF), MediaWire::OpenAiResponses).err().unwrap();
    assert_eq!(refused.message, "a.wav was not sent to m: m takes no audio. b.wav was not sent to m: m takes no audio.");
    assert_eq!((refused.code.as_deref(), refused.delivery, refused.kind), (Some("media-model"), DeliveryState::NotSent, ErrorKind::InvalidRequest));
    assert!(refused.recovery_terminal);
    let nowhere = settled(message(), on(MediaWire::None, HEARS), MediaWire::None).err().unwrap();
    assert_eq!(nowhere.code.as_deref(), Some("media-endpoint"));
    assert_eq!(refused.code.as_deref(), Some(REFUSED), "a provider's own refusal reaches a client under the same code");
    let long = settled(vec![user(vec![clip("long.wav", 1201)])], on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).err().unwrap();
    assert_eq!(long.code.as_deref(), Some("media-too-long"));
    let sent = settled(message(), on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).unwrap();
    assert_eq!((names(&sent), sent.left_out.len()), (vec!["a.wav", "b.wav"], 0));
}

#[test]
fn a_runtime_message_after_the_persons_own_does_not_make_it_history() {
    let mut reminder = Message::new(Role::User, Content::Text("context".into()));
    reminder.source = Some(MessageSource::TailReminder);
    let messages = vec![user(vec![clip("a.wav", 1)]), Message::new(Role::User, Content::Text("a skill".into())), reminder];
    assert!(settled(messages, on(MediaWire::OpenAiResponses, DEAF), MediaWire::OpenAiResponses).is_err());
}

#[test]
fn an_earlier_messages_audio_is_left_out_as_the_same_text_on_every_request_and_sent_again_after_a_switch_back() {
    let history = vec![user(vec![text("listen"), clip("a.wav", 1)]), reply(), user(vec![text("and now")])];
    let original = request(history.clone());
    let once = settle(Arc::clone(&original), on(MediaWire::None, DEAF), MediaWire::None, "base/m", |_| None).unwrap();
    assert_eq!(once.request.messages[0].content, Content::Parts(vec![text("listen"), text(OMITTED_AUDIO)]));
    assert_eq!(once.left_out, [(MediaKind::Audio, Why::Unsupported)]);
    assert_eq!(original.messages, history, "the conversation is not rewritten");
    let mut longer = history.clone();
    longer.extend([reply(), user(vec![text("more")])]);
    let later = settled(longer, on(MediaWire::None, DEAF), MediaWire::None).unwrap();
    assert_eq!(later.request.messages[..3], once.request.messages[..3], "the prefix of the next request is byte for byte the same");
    let back = settled(history, on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).unwrap();
    assert_eq!(names(&back), ["a.wav"]);
}

#[test]
fn an_unanswered_message_before_the_one_being_sent_is_history_too() {
    let messages = vec![user(vec![clip("refused.wav", 1)]), user(vec![text("go on without it")])];
    let sent = settled(messages, on(MediaWire::OpenAiResponses, DEAF), MediaWire::OpenAiResponses).unwrap();
    assert_eq!(sent.left_out.len(), 1);
}

#[test]
fn a_tools_audio_goes_only_where_the_wire_has_a_place_for_it() {
    let mut asking = reply();
    asking.tool_calls.push(ToolCall { id: "c1".into(), name: "Read".into(), arguments: Value::Null, native_type: None });
    let mut result = Message::new(Role::Tool, Content::Parts(vec![clip("found.wav", 1)]));
    result.tool_call_id = Some("c1".into());
    let messages = vec![user(vec![text("find it")]), asking, result];
    let openai = settled(messages.clone(), on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).unwrap();
    assert_eq!(names(&openai), ["found.wav"]);
    let gemini = settled(messages, on(MediaWire::Gemini, HEARS), MediaWire::Gemini).unwrap();
    assert_eq!(gemini.left_out, [(MediaKind::Audio, Why::Unsupported)]);
}

/// Turns of one clip of `seconds` each, the last of them being sent.
fn turns(count: usize, seconds: u32) -> Vec<Message> {
    let mut messages = Vec::new();
    for turn in 0..count {
        if turn > 0 {
            messages.push(reply());
        }
        messages.push(user(vec![clip(&format!("{turn}.wav"), seconds)]));
    }
    messages
}

/// 64 MiB of decoded audio are 1398 seconds: four clips of 300 fit, a fifth makes room down to half.
#[test]
fn over_the_limit_the_oldest_clips_go_several_at_a_time() {
    let openai = |count: usize| settled(turns(count, 300), on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).unwrap();
    assert_eq!(names(&openai(4)), ["0.wav", "1.wav", "2.wav", "3.wav"]);
    let fifth = openai(5);
    assert_eq!(names(&fifth), ["3.wav", "4.wav"]);
    assert_eq!(fifth.left_out, [(MediaKind::Audio, Why::Limit); 3]);
    for later in [6, 7] {
        let later = openai(later);
        assert_eq!(names(&later)[..2], ["3.wav", "4.wav"], "nothing more goes until the limit is met again");
        assert_eq!(later.request.messages[..9], fifth.request.messages[..9]);
    }
}

#[test]
fn a_message_too_large_on_its_own_is_refused_and_history_never_takes_its_place() {
    let both = user(vec![clip("a.wav", 800), clip("b.wav", 800)]);
    let mut messages = turns(1, 300);
    messages.extend([reply(), both.clone()]);
    let refused = settled(messages, on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).err().unwrap();
    assert_eq!(refused.code.as_deref(), Some("media-request-too-long"));
    assert!(refused.message.starts_with("b.wav was not sent to m: the audio of this request runs 26:40"), "{}", refused.message);
    let after = settled(vec![both, reply(), user(vec![text("next")])], on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).unwrap();
    assert!(after.left_out.iter().all(|(_, why)| *why == Why::Limit) && !after.left_out.is_empty(), "as history it is cut down");
}

/// Gemini, Vertex and MiniMax count the whole body: a long message without a file leaves the last old clip out too, and only its own
/// clips can refuse it.
#[test]
fn a_long_message_leaves_out_the_last_old_clip_and_only_its_own_refuses_it() {
    let gemini = on(MediaWire::Gemini, HEARS);
    let audio = gemini.audio.unwrap();
    let small = Box::leak(Box::new(InlineMedia {
        formats: audio.formats,
        item_bytes: audio.item_bytes,
        item_seconds: audio.item_seconds,
        request_bytes: Some(10_000),
        request_decoded_bytes: audio.request_decoded_bytes,
    }));
    let small = MediaSupport { audio: Ok(small), ..gemini };
    let send = |parts: Vec<ContentPart>| {
        let mut messages = turns(1, 300);
        messages.extend([reply(), user(parts)]);
        settled(messages, small, MediaWire::Gemini)
    };
    let long = "x".repeat(8_000);
    let sent = send(vec![text(&long)]).map_err(|e| e.into_message()).unwrap();
    assert!(names(&sent).is_empty());
    assert_eq!(sent.left_out, [(MediaKind::Audio, Why::Limit)]);
    let sent = send(vec![text(&"x".repeat(7_000)), clip("own.wav", 100)]).map_err(|e| e.into_message()).unwrap();
    assert_eq!(names(&sent), ["own.wav"]);
    let refused = send(vec![text(&long), clip("own.wav", 300)]).err().unwrap();
    assert_eq!(refused.code.as_deref(), Some("media-request-too-large"));
    assert!(refused.message.starts_with("own.wav was not sent to m: "), "{}", refused.message);
}

#[test]
fn a_refusal_that_lists_kinds_names_each_of_them() {
    let video = |said: &str| says_unsupported(said, MediaKind::Video, true);
    for said in ["This endpoint does not support audio/video input", "image/audio/video is not supported", "Unsupported input_audio/input_video"] {
        assert!(video(said) && says_unsupported(said, MediaKind::Audio, true), "{said}");
    }
    for said in ["audio/mp4 is not supported", "/v1/audio/video is not supported", "This endpoint does not support audio/video models"] {
        assert!(!video(said), "{said}");
    }
}

/// A running turn's tool found a clip: the person's own is history by then and goes first, and nothing of history ends the turn.
#[test]
fn a_clip_a_tool_found_takes_the_place_of_the_older_ones_of_an_answered_message() {
    let on_openai = |messages: Vec<Message>| settled(messages, on(MediaWire::OpenAiResponses, HEARS), MediaWire::OpenAiResponses).map_err(|e| e.into_message());
    let found = |id: &str, clips: Vec<ContentPart>| {
        let mut asking = reply();
        asking.tool_calls.push(ToolCall { id: id.into(), name: "Read".into(), arguments: Value::Null, native_type: None });
        let mut result = Message::new(Role::Tool, Content::Parts(clips));
        result.tool_call_id = Some(id.into());
        [asking, result]
    };
    let mut turn = vec![user(vec![clip("own.wav", 800)])];
    assert_eq!(names(&on_openai(turn.clone()).unwrap()), ["own.wav"]);
    turn.extend(found("c1", vec![clip("found.wav", 800)]));
    let after = on_openai(turn.clone()).unwrap();
    assert_eq!(names(&after), ["found.wav"]);
    let mut longer = turn.clone();
    longer.extend([reply(), user(vec![text("and then")])]);
    assert_eq!(on_openai(longer).unwrap().request.messages[..3], after.request.messages[..3], "the same history is cut the same way");
    turn.extend(found("c2", vec![clip("one.wav", 800), clip("two.wav", 800)]));
    assert_eq!(names(&on_openai(turn).unwrap()), ["two.wav"], "too much of one result is cut down, not refused");
}

/// A listing-only adapter that answers every attempt with `answer`.
struct Provider {
    base: Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>,
    answer: Mutex<Option<Answer>>,
    attempts: Mutex<Vec<ModelRequest>>,
    codec: Codec,
    /// Why what it takes cannot be learned, and how often that was asked.
    unlearned: Option<ProviderError>,
    asked: std::sync::atomic::AtomicUsize,
}

enum Answer {
    Refuses(ProviderError),
    Streams(Vec<Result<StreamEvent, ProviderError>>),
}

struct Codec;

impl mixdog_core_api::domain::provider::WireCodec for Codec {
    fn transport(&self) -> mixdog_core_api::domain::keepalive::TransportKind {
        mixdog_core_api::domain::keepalive::TransportKind::Http1
    }
    fn media_wire(&self, _: &ModelRequest) -> MediaWire {
        MediaWire::OpenAiResponses
    }
    fn encode(&self, _: &ModelRequest) -> Result<mixdog_core_api::domain::provider::WireRequest, ProviderError> {
        unreachable!()
    }
    fn decoder(&self, _: &ModelRequest) -> Box<dyn mixdog_core_api::domain::provider::WireDecoder> {
        unreachable!()
    }
    fn classify(&self, _: &mixdog_core_api::domain::provider::ErrorResponse) -> ProviderError {
        unreachable!()
    }
}

struct Events(std::vec::IntoIter<Result<StreamEvent, ProviderError>>);

#[async_trait]
impl ModelStream for Events {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        self.0.next()
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _: Arc<dyn Fn() + Send + Sync>) {}
}

#[async_trait]
impl mixdog_core_api::domain::provider::ProviderAdapter for Provider {
    fn release_send(&self, _: &str) {}
    fn id(&self) -> &mixdog_protocol::ProviderId {
        self.base.id()
    }
    fn codec(&self) -> &dyn mixdog_core_api::domain::provider::WireCodec {
        &self.codec
    }
    fn retry_policy(&self) -> &mixdog_core_api::domain::retry::RetryPolicy {
        self.base.retry_policy()
    }
    fn keepalive(&self) -> &mixdog_core_api::domain::keepalive::KeepaliveSchedule {
        self.base.keepalive()
    }
    fn recovers_spent(&self, _: &ModelRequest, _: &ProviderError) -> bool {
        true
    }
    async fn media_wire(&self, _: &ModelRequest) -> MediaWire {
        if self.unlearned.is_some() { MediaWire::Unlearned } else { MediaWire::OpenAiResponses }
    }
    async fn learn_media(&self, _: &ModelRequest) -> Result<(), ProviderError> {
        self.asked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.unlearned.clone().map_or(Ok(()), Err)
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.attempts.lock().unwrap().push((*request).clone());
        match self.answer.lock().unwrap().take() {
            Some(Answer::Refuses(error)) => Err(error),
            Some(Answer::Streams(events)) => Ok(Box::new(Events(events.into_iter()))),
            None => Ok(Box::new(Events(Vec::new().into_iter()))),
        }
    }
}

fn provider(answer: Answer) -> (Arc<Provider>, Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>) {
    provider_with(answer, None)
}

fn provider_with(answer: Answer, unlearned: Option<ProviderError>) -> (Arc<Provider>, Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>) {
    let inner = Arc::new(Provider {
        base: crate::registry::multiwire::tests::refusing("base", 400, "x"),
        answer: Mutex::new(Some(answer)),
        attempts: Mutex::default(),
        codec: Codec,
        unlearned,
        asked: Default::default(),
    });
    (Arc::clone(&inner), EgressGuard::with_inputs(inner, Arc::new(|_| HEARS)))
}

fn bad_request(code: Option<&str>, message: &str) -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotProcessed);
    error.status = Some(400);
    error.code = code.map(str::to_owned);
    error.message = message.to_owned();
    error
}

fn in_session(messages: Vec<Message>) -> Arc<ModelRequest> {
    let mut request = Arc::unwrap_or_clone(request(messages));
    request.options.session_id = Some("s".into());
    Arc::new(request)
}

/// A store of clips of `.0` seconds each, but the one called `gone`, that counts its reads by reference.
struct Clips(u32, Mutex<Vec<String>>);

#[async_trait]
impl ImageSupply for Clips {
    async fn inline(&self, _: &str) -> Result<mixdog_image_egress::Manifest, SupplyError> {
        unreachable!("no image")
    }
    async fn stored(&self, _: &str) -> Result<mixdog_image_egress::Manifest, SupplyError> {
        unreachable!("no image")
    }
    async fn bytes(&self, _: &mixdog_image_egress::Manifest, _: mixdog_image_egress::Choice) -> Result<Arc<[u8]>, SupplyError> {
        unreachable!("no image")
    }
    async fn clip(&self, reference: &str) -> Result<String, SupplyError> {
        self.1.lock().unwrap().push(reference.to_owned());
        if reference == "gone" { Err(SupplyError::Missing) } else { Ok(STANDARD.encode(wav(self.0))) }
    }
}

fn stored(reference: &str) -> ContentPart {
    ContentPart::File {
        source: BinarySource::AttachmentRef(reference.into()),
        mime_type: "audio/wav".into(),
        filename: Some(format!("{reference}.wav")),
        text: None,
    }
}

#[tokio::test]
async fn only_the_stored_clips_that_are_sent_are_read() {
    let store = Arc::new(Clips(300, Mutex::default()));
    mixdog_core_api::domain::image_supply::install(store.clone());
    let reads = || std::mem::take(&mut *store.1.lock().unwrap());
    let history = || {
        let mut messages = Vec::new();
        for at in 0..5 {
            messages.extend([user(vec![stored(&format!("clip-{at}"))]), reply()]);
        }
        messages.push(user(vec![text("next")]));
        messages
    };
    let (_, deaf) = provider(Answer::Streams(Vec::new()));
    let deaf = EgressGuard::with_inputs(deaf, Arc::new(|_| DEAF));
    let _ = deaf.attempt(request(history())).await.unwrap();
    assert!(reads().is_empty(), "a model that hears nothing needs no byte of it");
    let (inner, guarded) = provider(Answer::Streams(Vec::new()));
    let _ = guarded.attempt(request(history())).await.unwrap();
    assert_eq!(reads(), ["clip-0", "clip-1", "clip-2", "clip-3", "clip-4", "clip-3", "clip-4"], "each is learned once");
    let _ = guarded.attempt(request(history())).await.unwrap();
    assert_eq!(reads(), ["clip-3", "clip-4"], "the ones over the limit are left out on what is remembered of them");
    let sent = inner.attempts.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent.messages[0].content, Content::Parts(vec![text(OMITTED_AUDIO)]));
    assert_eq!(sent.messages[6].content, Content::Parts(vec![clip("clip-3.wav", 300)]));
    let gone = in_session(vec![user(vec![text("listen"), stored("gone")])]);
    let _ = guarded.attempt(Arc::clone(&gone)).await.unwrap();
    let sent = inner.attempts.lock().unwrap().last().unwrap().clone();
    assert_eq!(sent.messages[0].content, Content::Parts(vec![text("listen"), text("[attachment unavailable: gone.wav]")]));
    assert_eq!(gone.options.send_identity.take_stages().iter().filter(|(stage, _)| *stage == "notice").count(), 1);
}

const UNSUPPORTED: &str = "Audio input is not supported by this model.";

#[tokio::test]
async fn a_providers_refusal_of_audio_ends_the_send_in_plain_words_and_the_next_turn_goes_on_without_it() {
    let (inner, guarded) = provider(Answer::Refuses(bad_request(None, UNSUPPORTED)));
    let sent = in_session(vec![user(vec![clip("a.wav", 1)])]);
    let refused = guarded.attempt(Arc::clone(&sent)).await.err().expect("refused");
    assert_eq!(refused.code.as_deref(), Some(REFUSED));
    assert_eq!(
        refused.message,
        "a.wav was refused by m: the provider does not take it for this model. It answered: Audio input is not supported by this model."
    );
    assert!(refused.recovery_terminal && refused.kind == ErrorKind::InvalidRequest);
    assert!(!guarded.recovers_spent(&sent, &refused), "not sent again in any other shape");
    let next = in_session(vec![user(vec![clip("a.wav", 1)]), user(vec![text("then read it yourself")])]);
    let _ = guarded.attempt(Arc::clone(&next)).await;
    assert_eq!(inner.attempts.lock().unwrap().last().unwrap().messages[0].content, Content::Parts(vec![text(OMITTED_AUDIO)]));
    assert_eq!(next.options.send_identity.take_stages().iter().filter(|(stage, _)| *stage == "notice").count(), 1);
    // A new file is the person asking again: it goes, and once the provider takes it so do the earlier ones.
    *inner.answer.lock().unwrap() = Some(Answer::Streams(vec![Ok(StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None })]));
    let again = in_session(vec![user(vec![clip("a.wav", 1)]), reply(), user(vec![clip("b.wav", 1)])]);
    let mut stream = guarded.attempt(Arc::clone(&again)).await.unwrap();
    assert!(matches!(stream.next().await, Some(Ok(StreamEvent::ProviderMetadata(_)))));
    assert!(matches!(stream.next().await, Some(Ok(StreamEvent::Completed { .. }))));
    let _ = guarded.attempt(again).await;
    let last = inner.attempts.lock().unwrap().last().unwrap().clone();
    assert!(clips_of(&last.messages).len() == 2, "both files go");
}

/// The names of the clips the provider was given last.
fn given(inner: &Provider) -> Vec<String> {
    clips_of(&inner.attempts.lock().unwrap().last().unwrap().messages).into_iter().map(|clip| clip.name).collect()
}

fn completes() -> Answer {
    Answer::Streams(vec![Ok(StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None })])
}

/// The answer's row, or the refusal, of a send of `messages` that the provider meets with `answer`, read to its end.
async fn sent(
    inner: &Provider,
    guarded: &Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>,
    messages: Vec<Message>,
    answer: Answer,
) -> Result<Message, ProviderError> {
    *inner.answer.lock().unwrap() = Some(answer);
    let mut stream = guarded.attempt(in_session(messages)).await?;
    let mut answer = reply();
    while let Some(event) = stream.next().await {
        if let StreamEvent::ProviderMetadata(metadata) = event? {
            answer.media_taken = metadata.get("media").cloned();
        }
    }
    Ok(answer)
}

/// The provider counts every clip of the request (OpenAI's 64 MiB of decoded audio), so all it was given go with the refused one:
/// the next clip would be refused beside them.
#[tokio::test]
async fn after_audio_the_provider_finds_too_large_the_conversation_goes_on_without_it_and_another_model_is_sent_it() {
    let (inner, guarded) = provider(completes());
    sent(&inner, &guarded, vec![user(vec![clip("a.wav", 1)])], completes()).await.unwrap();
    let mut history = vec![user(vec![clip("a.wav", 1)]), reply(), user(vec![clip("b.wav", 1)])];
    let too_large = Answer::Streams(vec![Err(bad_request(Some("audio_too_large"), "The audio is too large."))]);
    let refused = sent(&inner, &guarded, history.clone(), too_large).await.err().expect("the stream ends in the refusal");
    assert_eq!(refused.code.as_deref(), Some(REFUSED_TOO_LARGE));
    assert!(refused.message.starts_with("a.wav, b.wav was refused by m: the provider finds it too large or too long."), "{}", refused.message);

    history.push(user(vec![text("then read it yourself")]));
    let next = in_session(history.clone());
    let _ = guarded.attempt(Arc::clone(&next)).await.unwrap();
    let shown = inner.attempts.lock().unwrap().last().unwrap().clone();
    assert_eq!(shown.messages[2].content, Content::Parts(vec![text(OMITTED_AUDIO)]));
    assert!(given(&inner).is_empty());
    assert_eq!(next.options.send_identity.take_stages().iter().filter(|(stage, _)| *stage == "notice").count(), 1);
    // A session that was unloaded and opened again is the same conversation.
    guarded.release_unloaded_session("s");
    history.extend([reply(), user(vec![clip("c.wav", 1)])]);
    sent(&inner, &guarded, history.clone(), completes()).await.unwrap();
    assert_eq!(given(&inner), ["c.wav"], "the model still takes audio");

    let mut switched = Arc::unwrap_or_clone(in_session(history));
    switched.model = "other".into();
    let _ = guarded.attempt(Arc::new(switched)).await.unwrap();
    assert_eq!(given(&inner), ["a.wav", "b.wav", "c.wav"], "another model is sent them all");
}

/// An earlier file is asked for only where the model takes it, and a question without an answer leaves it out: no error, and the
/// message goes.
#[tokio::test]
async fn an_old_file_is_asked_for_where_the_model_takes_it_and_never_fails_the_message_after_it() {
    let mut why = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    why.message = "the listing failed".into();
    for (inputs, questions) in [(DEAF, 0), (MediaInputs::default(), 0), (HEARS, 1)] {
        let (inner, _) = provider_with(completes(), Some(why.clone()));
        let guarded = EgressGuard::with_inputs(inner.clone(), Arc::new(move |_| inputs));
        let asked = || inner.asked.load(std::sync::atomic::Ordering::Relaxed);
        let follow_up = in_session(vec![user(vec![clip("a.wav", 1)]), reply(), user(vec![text("and now")])]);
        let _ = guarded.attempt(Arc::clone(&follow_up)).await.unwrap();
        assert_eq!(asked(), questions, "{inputs:?}");
        assert_eq!(inner.attempts.lock().unwrap().last().unwrap().messages[0].content, Content::Parts(vec![text(OMITTED_AUDIO)]));
        assert_eq!(follow_up.options.send_identity.take_stages().iter().filter(|(stage, _)| *stage == "notice").count(), 1);
    }
    let (inner, guarded) = provider_with(completes(), Some(why.clone()));
    assert_eq!(guarded.attempt(in_session(vec![user(vec![clip("a.wav", 1)])])).await.err(), Some(why));
    assert_eq!(inner.asked.load(std::sync::atomic::Ordering::Relaxed), 1);
}

/// A refusal of one file leaves the files the model took before; one that says nothing of the file stays the provider's own.
#[tokio::test]
async fn a_file_the_provider_does_not_read_is_left_out_alone_whatever_it_says_of_it() {
    let mut too_big = bad_request(None, "Payload Too Large");
    (too_big.kind, too_big.status) = (ErrorKind::RequestTooLarge, Some(413));
    let mut audio_too_big = too_big.clone();
    audio_too_big.message = "The audio file exceeds the maximum size.".into();
    let unsaid = bad_request(None, "Request contains an invalid argument.");
    for (answer, code, after) in [
        (bad_request(Some("invalid_audio_data"), "Invalid audio data."), Some(REFUSED_FILE), vec!["a.wav"]),
        (unsaid.clone(), None, vec!["a.wav"]),
        (too_big, None, vec!["a.wav"]),
        (audio_too_big, Some(REFUSED_TOO_LARGE), vec![]),
    ] {
        let (inner, guarded) = provider(completes());
        let mut history = vec![user(vec![clip("a.wav", 1)])];
        sent(&inner, &guarded, history.clone(), completes()).await.unwrap();
        history.extend([reply(), user(vec![clip("b.wav", 1)])]);
        let refused = sent(&inner, &guarded, history.clone(), Answer::Refuses(answer.clone())).await.err().expect("refused");
        assert_eq!(refused.code.as_deref(), code);
        if code.is_none() {
            assert_eq!(refused, answer);
        }
        history.push(user(vec![text("go on")]));
        sent(&inner, &guarded, history.clone(), completes()).await.unwrap();
        assert_eq!(given(&inner), after, "{answer:?}");
        // The same words about a request whose files were all taken before are about something else.
        history.extend([reply(), user(vec![text("more")])]);
        assert_eq!(sent(&inner, &guarded, history.clone(), Answer::Refuses(unsaid.clone())).await, Err(unsaid.clone()));
        sent(&inner, &guarded, history, completes()).await.unwrap();
        assert_eq!(given(&inner), after);
    }
}

/// The refusal a connected PC told already names its files: one whose name holds the name of another is not that other.
#[tokio::test]
async fn a_refusal_told_by_another_core_leaves_out_only_the_files_it_names() {
    let (inner, guarded) = provider(completes());
    let mut history = vec![user(vec![clip("1.wav", 1)])];
    history.push(sent(&inner, &guarded, history.clone(), completes()).await.unwrap());
    history.push(user(vec![clip("11.wav", 1), clip("2.wav", 1), clip("3.wav", 1)]));
    let told = bad_request(Some(REFUSED_FILE), "11.wav, 3.wav was refused by m: the provider cannot read it.");
    assert_eq!(sent(&inner, &guarded, history.clone(), Answer::Refuses(told.clone())).await, Err(told));
    history.push(user(vec![text("go on")]));
    sent(&inner, &guarded, history, completes()).await.unwrap();
    assert_eq!(given(&inner), ["1.wav", "2.wav"]);
}

/// Every file of the request counts as taken (the PC that sends for a server is not told which were): the newest is the one blamed.
#[tokio::test]
async fn an_unreadable_file_among_files_that_all_count_as_taken_is_the_newest() {
    let (inner, guarded) = provider(completes());
    let mut history = vec![user(vec![clip("good.wav", 1)]), reply(), user(vec![clip("other.wav", 1)]), reply(), user(vec![text("back to you")])];
    let unreadable = Answer::Refuses(bad_request(Some("invalid_audio_data"), "Invalid audio data."));
    let refused = sent(&inner, &guarded, history.clone(), unreadable).await.err().expect("refused");
    assert!(refused.message.starts_with("other.wav was refused by m:"), "{}", refused.message);
    history.push(user(vec![text("go on")]));
    sent(&inner, &guarded, history, completes()).await.unwrap();
    assert_eq!(given(&inner), ["good.wav"]);
}

/// A refusal that says it is about something else is shown as it is, and the file, though new, goes with the next message.
#[tokio::test]
async fn a_failure_with_another_reason_leaves_out_no_file() {
    let too_large = |code: &str, message: &str| {
        let mut error = bad_request(Some(code), message);
        (error.kind, error.status) = (ErrorKind::RequestTooLarge, Some(413));
        error
    };
    let google = |message: &str| {
        let body = serde_json::json!({ "error": { "code": 400, "status": "INVALID_ARGUMENT", "message": message } });
        let response = mixdog_core_api::domain::provider::ErrorResponse { status: Some(400), headers: Vec::new(), body: body.to_string().into_bytes().into() };
        let dialect = crate::providers::google::error::ErrorDialect { label: "Gemini", antigravity_endpoint: None };
        crate::providers::google::error::classify(&response, &dialect, std::time::SystemTime::now())
    };
    let gateway = serde_json::json!({ "error": { "code": 413, "message": "Payload too large", "metadata": { "error_type": "image_too_large" } } });
    let openrouter = crate::providers::compat::profile::CompatProfile::openrouter();
    for failure in [
        google("The input token count (1200000) exceeds the maximum number of tokens allowed (1048575)."),
        google("Invalid JSON payload received at 'tools[0].function_declarations[1].parameters'."),
        google("Unable to process input image. Please retry."),
        crate::providers::compat::error::classify_parts(&openrouter, Some(413), &[], &gateway, std::time::SystemTime::now()),
        too_large("request_too_large", "The text of the request is too large."),
        bad_request(Some("invalid_function_parameters"), "Invalid schema for function 'make_audio': bad."),
        bad_request(Some("string_above_max_length"), "Invalid 'input[2].content': too long."),
        bad_request(None, "Your quota for this month is spent."),
    ] {
        let (inner, guarded) = provider(completes());
        let mut history = vec![user(vec![clip("a.wav", 1)])];
        assert_eq!(sent(&inner, &guarded, history.clone(), Answer::Refuses(failure.clone())).await, Err(failure.clone()));
        history.push(user(vec![text("again")]));
        sent(&inner, &guarded, history, completes()).await.unwrap();
        assert_eq!(given(&inner), ["a.wav"], "{failure:?}");
    }
}

/// Each guard is a core that was just started: only the answers' rows tell which files a model took.
#[tokio::test]
async fn after_a_restart_a_refusal_without_a_reason_is_only_about_the_files_the_model_never_took() {
    let mut too_big = bad_request(None, "Payload Too Large");
    (too_big.kind, too_big.status) = (ErrorKind::RequestTooLarge, Some(413));
    for unsaid in [bad_request(None, "Request contains an invalid argument."), too_big] {
        let refuses = || Answer::Refuses(unsaid.clone());
        let mut history = vec![user(vec![clip("taken.wav", 1)])];
        let (inner, guarded) = provider(completes());
        history.push(sent(&inner, &guarded, history.clone(), completes()).await.unwrap());
        history.push(user(vec![clip("refused.wav", 1)]));
        assert_eq!(sent(&inner, &guarded, history.clone(), refuses()).await, Err(unsaid.clone()));
        history.push(user(vec![text("go on")]));
        history.push(sent(&inner, &guarded, history.clone(), completes()).await.unwrap());
        assert_eq!(given(&inner), ["taken.wav"]);

        let (inner, guarded) = provider(completes());
        history.push(user(vec![text(&"a long text ".repeat(100))]));
        assert_eq!(sent(&inner, &guarded, history.clone(), refuses()).await, Err(unsaid.clone()));
        history.push(user(vec![text("shorter")]));
        sent(&inner, &guarded, history.clone(), completes()).await.unwrap();
        assert_eq!(given(&inner), ["taken.wav"], "the answer without the refused file did not take it");

        // Another model has taken none of them.
        let on_other = |messages: &[Message]| {
            let mut request = Arc::unwrap_or_clone(in_session(messages.to_vec()));
            request.model = "other".into();
            Arc::new(request)
        };
        let (inner, guarded) = provider(refuses());
        assert_eq!(guarded.attempt(on_other(&history)).await.err(), Some(unsaid.clone()));
        history.push(user(vec![text("and now")]));
        let _ = guarded.attempt(on_other(&history)).await.unwrap();
        assert!(given(&inner).is_empty());
    }
}

/// What a provider repeats of the request, cut off or not, is in no error a route ends in, at once or in its stream, with audio or
/// without; its own words are.
#[tokio::test]
async fn no_error_of_a_route_holds_the_bytes_of_the_requests_files() {
    let bytes = STANDARD.encode(wav(40));
    let echo = bad_request(None, &format!("{UNSUPPORTED} Request: {{\"data\":\"{}", &bytes[..200]));
    for parts in [vec![clip("a.wav", 40)], vec![text("a picture and a document were here")]] {
        let sent = || in_session(vec![user(parts.clone())]);
        let (_, guarded) = provider(Answer::Refuses(echo.clone()));
        let at_once = guarded.attempt(sent()).await.err().expect("refused");
        let (_, guarded) = provider(Answer::Streams(vec![Err(echo.clone())]));
        let Some(Err(streamed)) = guarded.attempt(sent()).await.unwrap().next().await else { panic!("the stream ends in the refusal") };
        for error in [at_once, streamed] {
            let view = crate::service::error_text::ErrorView::from(&error);
            let shown = crate::service::error_text::present_error_text(&view, &Default::default());
            for text in [&error.message, &shown] {
                assert!(!text.contains(&bytes[..16]), "{text}");
            }
            assert!(error.message.contains(UNSUPPORTED), "{}", error.message);
        }
    }
}

#[tokio::test]
async fn any_other_failure_of_a_request_with_audio_is_the_providers_own() {
    let mut overloaded = ProviderError::new(ErrorKind::Overloaded, DeliveryState::NotSent);
    overloaded.message = "audio is not supported right now".into();
    let (_, guarded) = provider(Answer::Refuses(overloaded.clone()));
    let request = in_session(vec![user(vec![clip("a.wav", 1)])]);
    assert_eq!(guarded.attempt(Arc::clone(&request)).await.err(), Some(overloaded));
    let (_, guarded) = provider(Answer::Refuses(bad_request(None, UNSUPPORTED)));
    assert_eq!(guarded.attempt(in_session(vec![user(vec![text("no file")])])).await.err().unwrap().code, None, "a request with no audio says nothing of it");
}
