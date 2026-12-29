//! The request body each wire sends for an audio and a video file, by the codecs the providers are built with: the vendor's own
//! part where the route takes the file, today's text where it does not, and nothing else of the body changed by either.

use std::sync::Arc;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::WireCodec;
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

const BOTH: MediaInputs = MediaInputs::BOTH;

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

/// GPT-5.4 reads a picture at its own size only when asked; no other picture and no other model's request says so.
#[test]
fn a_picture_prepared_for_gpt_5_4_is_asked_to_be_read_at_its_own_size() {
    let raster = mixdog_imaging::Raster { width: 40, height: 30, has_alpha: false, data: vec![90; 40 * 30 * 3] };
    let plain = mixdog_imaging::encode::encode_in_format(&raster, mixdog_imaging::Format::Png).unwrap();
    let marked = mixdog_imaging::full::mark_full(plain.clone()).unwrap();
    let image =
        |bytes: &[u8]| ContentPart::Image(ImageSource::Base64 { data: STANDARD.encode(bytes), mime_type: "image/png".into(), width: None, height: None });
    for (model, detail) in [("gpt-5.4", Some("original")), ("gpt-5.6-sol", None)] {
        for codec in [openai(TransportKind::Http1), chatgpt(TransportKind::Http1)] {
            let sent = parts(&body(&codec, &ModelRequest { model: model.into(), ..request(vec![user(vec![image(&plain), image(&marked)])], BOTH) }));
            assert_eq!((sent[0].get("detail"), sent[1].get("detail").and_then(Value::as_str)), (None, detail), "{model}");
        }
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
