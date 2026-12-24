//! The request body each wire sends for an audio and a video file, by the codecs the providers are built with: the vendor's own
//! part where the route takes the file, today's text where it does not, and nothing else of the body changed by either.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_protocol::ProviderId;
use serde_json::Value;
use serde_json::json;

use super::compat::CompatChatCodec;
use super::compat::CompatProfile;
use super::compat::chat::CompatConfig;
use super::compat::profile::CredentialKind;
use super::file_text::file_fallback_text;
use super::google::codec::ANTIGRAVITY_ORIGIN;
use super::google::codec::GEMINI_ORIGIN;
use super::google::codec::GoogleCodec;
use super::google::serving::VertexPlace;
use super::google::traits::CatalogGoogleTraits;
use super::openai::codec::OpenAiCodec;
use super::openai::config::CodexIdentity;
use super::openai::config::NoFacts;
use super::openai::config::OpenAiConfig;
use super::openai::config::WireContext;

const BOTH: MediaInputs = MediaInputs { audio: Some(true), video: Some(true) };
const NEITHER: MediaInputs = MediaInputs { audio: Some(false), video: Some(false) };

struct Fixed;

impl WireContext for Fixed {
    fn request_id(&self) -> String {
        "0".repeat(32)
    }
    fn now_unix_ms(&self) -> u64 {
        0
    }
    fn turn_state(&self, _: &str, _: &str) -> Option<String> {
        None
    }
    fn var(&self, _: &str) -> Option<String> {
        None
    }
}

type Codec = Arc<dyn WireCodec>;

fn openai(transport: TransportKind) -> Codec {
    Arc::new(OpenAiCodec::new(OpenAiConfig::api_key(false, Arc::new(NoFacts), Arc::new(Fixed)), transport))
}

fn chatgpt(transport: TransportKind) -> Codec {
    let identity = CodexIdentity { installation_id: "inst".into(), user_agent: "codex/1".into(), version: "0.1.0".into(), beta_features: "none".into() };
    Arc::new(OpenAiCodec::new(OpenAiConfig::codex(false, identity, Arc::new(NoFacts), Arc::new(Fixed)), transport))
}

fn chat(base_url: &'static str) -> Codec {
    Arc::new(CompatChatCodec::new(CompatProfile::plain("plain", base_url, CredentialKind::Keyless), CompatConfig::default()))
}

fn responses(base_url: &str) -> Codec {
    super::custom::responses_codec("custom-media", base_url)
}

fn gemini() -> Codec {
    Arc::new(GoogleCodec::gemini(GEMINI_ORIGIN, Arc::new(CatalogGoogleTraits(Vec::new()))))
}

fn antigravity() -> Codec {
    Arc::new(GoogleCodec::antigravity(ANTIGRAVITY_ORIGIN, "proj", "1.0.0", Arc::new(CatalogGoogleTraits(Vec::new()))))
}

fn vertex() -> Codec {
    Arc::new(GoogleCodec::vertex(VertexPlace::express(), Arc::new(CatalogGoogleTraits(Vec::new()))))
}

/// 8 kHz mono 16-bit sound of `samples` bytes.
fn wav(samples: usize) -> Vec<u8> {
    let format = [&[1, 0, 1, 0][..], &8000_u32.to_le_bytes(), &16000_u32.to_le_bytes(), &[2, 0, 16, 0]].concat();
    let data = u32::try_from(samples).unwrap();
    [b"RIFF", &(data + 36).to_le_bytes()[..], b"WAVEfmt ", &16_u32.to_le_bytes(), &format, b"data", &data.to_le_bytes(), &vec![0; samples]].concat()
}

const MP4: &[u8] = b"\0\0\0\x10ftypisom\0\0\0\0";

fn file(bytes: &[u8], mime: &str, name: &str) -> ContentPart {
    ContentPart::File { source: BinarySource::Base64(STANDARD.encode(bytes)), mime_type: mime.into(), filename: Some(name.into()), text: None }
}

fn sound() -> ContentPart {
    file(&wav(160), "audio/wav", "a.wav")
}

fn film() -> ContentPart {
    file(MP4, "video/mp4", "a.mp4")
}

fn text(words: &str) -> ContentPart {
    ContentPart::Text(words.into(), None)
}

fn user(parts: Vec<ContentPart>) -> Message {
    Message::new(Role::User, Content::Parts(parts))
}

fn request(messages: Vec<Message>, media_inputs: MediaInputs) -> ModelRequest {
    ModelRequest {
        model: "gemini-2.5-pro".into(),
        messages,
        tools: Vec::new(),
        options: RequestOptions { session_id: Some("s".into()), media_inputs, ..RequestOptions::default() },
    }
}

fn body(codec: &Codec, request: &ModelRequest) -> Value {
    serde_json::from_slice(&codec.encode(request).expect("encodes").body).expect("a JSON body")
}

/// The transcript items of a body, whatever its wire calls them.
fn items(body: &Value) -> &Vec<Value> {
    let body = body.get("request").unwrap_or(body);
    ["input", "messages", "contents"].iter().find_map(|key| body.get(key)).and_then(Value::as_array).expect("a transcript")
}

/// The parts of the last user item.
fn parts(body: &Value) -> Value {
    let item = items(body).iter().rfind(|item| item["role"] == "user").expect("a user item");
    item.get("content").or_else(|| item.get("parts")).expect("parts").clone()
}

/// A text part in the spelling of the wire `like` is a part of.
fn words(like: &Value, words: &str) -> Value {
    match like.get("type").and_then(Value::as_str) {
        Some(kind) => json!({"type": kind, "text": words}),
        None => json!({"text": words}),
    }
}

fn unsent(part: &ContentPart) -> String {
    let ContentPart::File { source: BinarySource::Base64(data), mime_type, filename, .. } = part else { unreachable!() };
    file_fallback_text(filename.as_deref(), mime_type, data)
}

/// What each wire sends for a WAV and for an MP4; `None` where the route has no form for the kind.
fn wires() -> Vec<(&'static str, Codec, Option<Value>, Option<Value>)> {
    let (wav, mp4) = (STANDARD.encode(wav(160)), STANDARD.encode(MP4));
    let (wav_url, mp4_url) = (format!("data:audio/wav;base64,{wav}"), format!("data:video/mp4;base64,{mp4}"));
    let audio_url = || Some(json!({"type": "input_audio", "audio_url": wav_url}));
    let audio = || Some(json!({"type": "input_audio", "input_audio": {"data": wav, "format": "wav"}}));
    let audio_as_url = || Some(json!({"type": "input_audio", "input_audio": {"data": wav_url}}));
    let input_video = || Some(json!({"type": "input_video", "video_url": mp4_url}));
    let video = || Some(json!({"type": "video_url", "video_url": {"url": mp4_url}}));
    let inline = |mime: &str, data: &str| Some(json!({"inlineData": {"mimeType": mime, "data": data}}));
    vec![
        ("openai", openai(TransportKind::Http1), audio_url(), None),
        ("openai socket", openai(TransportKind::WebSocket), audio_url(), None),
        ("chatgpt", chatgpt(TransportKind::Http1), audio_url(), None),
        ("chatgpt socket", chatgpt(TransportKind::WebSocket), audio_url(), None),
        ("openrouter responses", responses("https://openrouter.ai/api/v1"), audio(), input_video()),
        ("meta responses", responses("https://api.meta.ai/v1"), audio(), input_video()),
        ("other responses", responses("https://gateway.example/v1"), None, None),
        ("openrouter", Arc::new(CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default())), audio(), video()),
        (
            "qwen",
            chat("https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
            Some(json!({"type": "input_audio", "input_audio": {"data": wav_url, "format": "wav"}})),
            video(),
        ),
        ("minimax", chat("https://api.minimax.io/v1"), None, video()),
        ("meta", chat("https://api.meta.ai/v1"), audio(), video()),
        ("mistral", chat("https://api.mistral.ai/v1"), audio(), None),
        ("mimo", chat("https://api.xiaomimimo.com/v1"), audio_as_url(), video()),
        ("stepfun", chat("https://api.stepfun.ai/v1"), audio_as_url(), None),
        ("compatible", chat("https://gateway.example/v1"), audio(), None),
        ("deepseek", chat("https://api.deepseek.com"), None, None),
        ("local", super::local::codec("http://127.0.0.1:8080/v1"), None, None),
        ("gemini", gemini(), inline("audio/wav", &wav), inline("video/mp4", &mp4)),
        ("vertex", vertex(), inline("audio/wav", &wav), inline("video/mp4", &mp4)),
        ("antigravity", antigravity(), inline("audio/wav", &wav), inline("video/mp4", &mp4)),
    ]
}

#[test]
fn each_wire_sends_a_wav_and_an_mp4_in_its_own_form_and_in_the_messages_order() {
    for (name, codec, audio, video) in wires() {
        let sent = parts(&body(&codec, &request(vec![user(vec![text("before"), sound(), film(), text("after")])], BOTH)));
        let like = sent[0].clone();
        let audio = audio.unwrap_or_else(|| words(&like, &unsent(&sound())));
        let video = video.unwrap_or_else(|| words(&like, &unsent(&film())));
        assert_eq!(sent, json!([words(&like, "before"), audio, video, words(&like, "after")]), "{name}");
    }
}

/// The three Gemini endpoints are sent the same parts for the same files.
#[test]
fn the_gemini_endpoints_are_sent_one_payload() {
    let asked = request(vec![user(vec![text("compare"), sound(), film()])], BOTH);
    let direct = parts(&body(&gemini(), &asked));
    assert_eq!(parts(&body(&vertex(), &asked)), direct);
    assert_eq!(parts(&body(&antigravity(), &asked)), direct);
}

#[test]
fn a_model_that_reads_neither_or_is_not_known_to_is_sent_the_text() {
    for (name, codec, ..) in wires() {
        for inputs in [NEITHER, MediaInputs::default()] {
            let sent = parts(&body(&codec, &request(vec![user(vec![text("hear"), sound(), film()])], inputs)));
            let like = sent[0].clone();
            assert_eq!(sent, json!([words(&like, "hear"), words(&like, &unsent(&sound())), words(&like, &unsent(&film()))]), "{name}");
        }
    }
}

/// A format the route does not name, a file over its size, and a file whose bytes are no sound at all.
#[test]
fn a_file_the_route_refuses_is_sent_as_text() {
    let flac = file(&[&b"fLaC"[..], &[0; 40]].concat(), "audio/flac", "a.flac");
    let large = file(&wav(7_600_000), "audio/wav", "large.wav");
    let broken = file(b"not a sound", "audio/wav", "broken.wav");
    let qwen = || chat("https://dashscope-intl.aliyuncs.com/compatible-mode/v1");
    for (name, codec, part) in [
        ("openai", openai(TransportKind::Http1), &flac),
        ("openrouter responses", responses("https://openrouter.ai/api/v1"), &flac),
        ("mistral", chat("https://api.mistral.ai/v1"), &flac),
        ("qwen", qwen(), &flac),
        ("qwen", qwen(), &large),
        ("gemini", gemini(), &broken),
    ] {
        let sent = parts(&body(&codec, &request(vec![user(vec![text("hear"), part.clone()])], BOTH)));
        assert!(sent[1] == words(&sent[0], &unsent(part)), "{name}");
    }
}

/// The format goes by the bytes, whatever the part was labelled, and is named as the route names it.
#[test]
fn a_file_is_named_by_what_its_bytes_are() {
    let mislabelled = file(&wav(161), "audio/mpeg", "a.mp3");
    let sent = parts(&body(&chat("https://api.mistral.ai/v1"), &request(vec![user(vec![mislabelled])], BOTH)));
    assert_eq!(sent[0]["input_audio"]["format"], "wav");
    let m4a = file(b"\0\0\0\x10ftypM4A \0\0\0\0", "audio/x-m4a", "a.m4a");
    let sent = parts(&body(&openai(TransportKind::Http1), &request(vec![user(vec![m4a])], BOTH)));
    assert!(sent[0]["audio_url"].as_str().unwrap().starts_with("data:audio/mp4;base64,"));
}

#[test]
fn a_pdf_and_an_image_are_sent_as_before_whatever_the_model_hears() {
    let image = ContentPart::Image(ImageSource::Base64 { data: "AAAA".into(), mime_type: "image/png".into(), width: None, height: None });
    let pdf = file(b"%PDF-1.7 x", "application/pdf", "a.pdf");
    let pdf_data = STANDARD.encode(b"%PDF-1.7 x");
    for (name, codec, ..) in wires() {
        // The Chat wire takes no PDF: one is read to text before the request is built.
        let takes_pdf = !codec.encode(&request(vec![user(vec![text("x")])], BOTH)).unwrap().url.ends_with("/chat/completions");
        let files = if takes_pdf { vec![text("look"), image.clone(), pdf.clone()] } else { vec![text("look"), image.clone()] };
        let encode = |inputs| {
            let asked = request(vec![user(files.clone())], inputs);
            asked.options.send_identity.get_or_mint(|| "id".into());
            codec.encode(&asked).unwrap().body
        };
        assert_eq!(encode(BOTH), encode(MediaInputs::default()), "{name}");
        let sent = parts(&serde_json::from_slice(&encode(BOTH)).unwrap());
        let (picture, document) = match sent[1].get("type").and_then(Value::as_str) {
            Some("input_image") => (
                json!({"type": "input_image", "image_url": "data:image/png;base64,AAAA"}),
                json!({"type": "input_file", "filename": "a.pdf", "file_data": format!("data:application/pdf;base64,{pdf_data}")}),
            ),
            Some(_) => (json!({"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}}), Value::Null),
            None => {
                (json!({"inlineData": {"mimeType": "image/png", "data": "AAAA"}}), json!({"inlineData": {"mimeType": "application/pdf", "data": pdf_data}}))
            }
        };
        assert_eq!(sent[1], picture, "{name}");
        assert_eq!(sent.get(2).cloned().unwrap_or_default(), document, "{name}");
    }
}

/// The next turn repeats the items of this one to the byte.
#[test]
fn the_next_turn_repeats_the_same_prefix() {
    let first = vec![user(vec![text("hear this"), sound(), film()])];
    let mut next = first.clone();
    next.push(Message::new(Role::Assistant, Content::Text("Heard.".into())));
    next.push(user(vec![text("and now?")]));
    for (name, codec, ..) in wires() {
        let (one, two) = (body(&codec, &request(first.clone(), BOTH)), body(&codec, &request(next.clone(), BOTH)));
        let (one, two) = (items(&one), items(&two));
        assert!(two.len() > one.len(), "{name}");
        assert_eq!(serde_json::to_string(one).unwrap(), serde_json::to_string(&two[..one.len()]).unwrap(), "{name}");
    }
}

/// OpenAI documents audio in a tool's output; every other wire keeps a tool result as it was.
#[test]
fn only_openai_takes_audio_in_a_tool_result() {
    let mut call = Message::new(Role::Assistant, Content::Text(String::new().into()));
    call.tool_calls.push(ToolCall { id: "call_1".into(), name: "record".into(), arguments: json!({}), native_type: None });
    let mut result = Message::new(Role::Tool, Content::Parts(vec![text("recorded"), sound()]));
    result.tool_call_id = Some("call_1".into());
    let history = vec![user(vec![text("record")]), call, result];
    for (name, codec, audio, _) in wires() {
        let heard = body(&codec, &request(history.clone(), BOTH));
        if name.starts_with("openai") || name.starts_with("chatgpt") {
            let output = items(&heard).iter().find(|item| item["type"] == "function_call_output").expect("the tool's output");
            assert_eq!(output["output"], json!([{"type": "input_text", "text": "recorded"}, audio.unwrap()]), "{name}");
        } else {
            assert_eq!(items(&heard), items(&body(&codec, &request(history.clone(), MediaInputs::default()))), "{name}");
        }
    }
}

struct Recording {
    id: ProviderId,
    codec: Codec,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    seen: Mutex<Vec<MediaInputs>>,
}

#[async_trait]
impl ProviderAdapter for Recording {
    fn release_send(&self, _: &str) {}
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        self.codec.as_ref()
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.seen.lock().unwrap().push(request.options.media_inputs);
        Err(ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent))
    }
}

struct Unpriced;

impl crate::registry::accounting::UsagePricing for Unpriced {
    fn price_usage(&self, args: &crate::catalog::UsageArgs) -> crate::catalog::PricedUsage {
        crate::catalog::PricedUsage { input: args.input_tokens, cost_usd: None, rates: Default::default() }
    }
}

/// An attempt that holds audio or video reaches the adapter with what its model reads.
#[tokio::test]
async fn an_attempt_is_told_what_its_model_reads() {
    let adapter = Arc::new(Recording {
        id: ProviderId::from("openai"),
        codec: openai(TransportKind::Http1),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        seen: Mutex::default(),
    });
    let deps = crate::registry::accounted::AccountingDeps::new(Arc::new(Unpriced), Arc::new(|| None));
    let reads = Arc::new(|model: &str| if model == "gemini-2.5-pro" { BOTH } else { NEITHER });
    let accounted = crate::registry::accounted::AccountedAdapter::with_inputs(adapter.clone(), "openai", Arc::new(deps), reads);
    for part in [sound(), text("no file")] {
        assert!(accounted.attempt(Arc::new(request(vec![user(vec![part])], MediaInputs::default()))).await.is_err());
    }
    assert_eq!(*adapter.seen.lock().unwrap(), [BOTH, MediaInputs::default()]);
}
