//! Gemini speech and music (`gemini` lane, audio). Both answer on the Interactions API in one call,
//! the audio inline as base64 on a `model_output` step: a speech model reads the prompt in one of the
//! prebuilt voices, and a Lyria model composes from the prompt (Lyria 3 and later also from pictures),
//! the lyrics it wrote arriving as text beside the song.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::adapter_http::JsonPost;
use super::download::{AdapterError, parse_json_body};
use super::lanes::LaneError;
use super::references::{References, Target, key_account};
use super::upstream::{decode_base64_media, upstream_error};
use super::usage::{interactions_usage, reported_usage};

const ENDPOINT: &str = "https://generativelanguage.googleapis.com/v1beta/interactions";
/// A full-length song is composed in one call.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(600);
/// The response revision Lyria's interleaved lyrics and song are documented under.
const MUSIC_REVISION: &str = "2026-05-20";

/// What a generation returns.
#[derive(Debug, Clone, PartialEq)]
pub struct GeminiAudio {
    pub bytes: Vec<u8>,
    pub mime: String,
    /// The lyrics and structure a song came with.
    pub lyrics: Option<String>,
    pub usage: Option<Value>,
}

fn is_music(model: &str) -> bool {
    model.starts_with("lyria-")
}

/// Speaks or composes `prompt` with `model`; a speech model takes `options.voice`.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn generate_audio(
    http: &dyn JsonPost,
    key: &str,
    model: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
) -> Result<GeminiAudio, AdapterError> {
    let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned()), ("x-goog-api-key".to_owned(), key.to_owned())];
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    let (label, fallback_mime) = if is_music(model) {
        headers.push(("Api-Revision".to_owned(), MUSIC_REVISION.to_owned()));
        let account = key_account(key);
        let pictures = references.prepare(&Target { endpoint: ENDPOINT, account: &account, model, operation: "music-generation" }).await?;
        let input = if pictures.is_empty() {
            json!(prompt)
        } else {
            let mut parts: Vec<Value> = pictures.iter().map(|r| json!({ "type": "image", "data": r.base64(), "mime_type": r.mime() })).collect();
            parts.push(json!({ "type": "text", "text": prompt }));
            Value::Array(parts)
        };
        body.insert("input".into(), input);
        ("Lyria music", "audio/mpeg")
    } else {
        if !references.is_empty() {
            return Err(LaneError { message: "A speech model reads text only.".to_owned(), code: "MEDIA_TOO_MANY_REFERENCES", status: 400 }.into());
        }
        body.insert("input".into(), json!([{ "type": "user_input", "content": [{ "type": "text", "text": prompt }] }]));
        body.insert("response_format".into(), json!({ "type": "audio" }));
        if let Some(voice) = options.get("voice").and_then(Value::as_str).filter(|voice| !voice.is_empty()) {
            body.insert("generation_config".into(), json!({ "speech_config": [{ "voice": voice }] }));
        }
        ("Gemini speech", "audio/wav")
    };
    let reply = http.post(ENDPOINT, &headers, &Value::Object(body), REQUEST_TIMEOUT, cancel).await.map_err(AdapterError::from_http)?;
    if !(200..300).contains(&reply.status) {
        return Err(upstream_error(label, reply.status, &reply.body).into());
    }
    let data = parse_json_body(&reply.body)?;
    let usage = interactions_usage(data.get("usage").unwrap_or(&Value::Null));
    let outputs: Vec<&Value> = data
        .get("steps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|step| step.get("type").and_then(Value::as_str) == Some("model_output"))
        .flat_map(|step| step.get("content").and_then(Value::as_array).into_iter().flatten())
        .collect();
    let lyrics: Vec<&str> = outputs
        .iter()
        .filter(|item| item.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|item| item.get("text").and_then(Value::as_str))
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect();
    let Some(audio) =
        outputs.iter().rev().find(|item| item.get("type").and_then(Value::as_str) == Some("audio") && item.get("data").is_some_and(Value::is_string))
    else {
        let mut error: AdapterError = LaneError { message: format!("{label} returned no audio"), code: "MEDIA_EMPTY_RESULT", status: 502 }.into();
        error.usage = reported_usage(usage).map(Box::new);
        return Err(error);
    };
    let usage = if is_music(model) {
        // A song is billed by the piece; the tokens it reports cost nothing.
        let mut song = usage.as_ref().and_then(Value::as_object).cloned().unwrap_or_default();
        song.insert("images".into(), json!(1));
        Some(Value::Object(song))
    } else {
        usage
    };
    let bytes = decode_base64_media(&audio["data"], label)?;
    let mime = audio.get("mime_type").and_then(Value::as_str).filter(|mime| mime.starts_with("audio/")).unwrap_or(fallback_mime).to_owned();
    Ok(GeminiAudio { bytes, mime, lyrics: (!lyrics.is_empty()).then(|| lyrics.join("\n\n")), usage })
}
