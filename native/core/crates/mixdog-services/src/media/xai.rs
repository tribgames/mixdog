//! xAI Imagine adapter (images + video) for the `xai` and `grok-oauth` lanes
//! (`adapters/xai-media.mjs`). Both lanes speak the same api.x.ai contract; only the bearer
//! differs. Video is a submit + poll job: POST `/videos/generations` returns a request id and the
//! poll route answers 202 while pending, 200 with a signed URL when done.

use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_js::{json_number, slice_utf16, to_number_of, value_to_string};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::adapter_http::{JsonPost, PostReply};
use super::catalog_fetch::Auth;
use super::download::{AdapterError, Limits, PublicFetch, download_public_media, parse_json_body};
use super::image_api::{GeneratedImage, truthy};
use super::jobs::MediaClip;
use super::lanes::LaneError;
use super::references::{References, Target, account_of};
use super::upstream::{decode_base64_media, upstream_error};
use super::usage::{reported_usage, xai_usage};

const POLL_INTERVAL_MS: u64 = 4_000;
const START_TIMEOUT: Duration = Duration::from_secs(60);
const TOTAL_TIMEOUT_MS: i64 = 900_000;
const IMAGE_TIMEOUT: Duration = Duration::from_secs(180);
/// A speech request answers with the whole file: up to 60,000 characters of text read aloud.
const SPEECH_TIMEOUT: Duration = Duration::from_secs(300);
/// Each poll needs its own ceiling: one hung request would otherwise keep the loop from ever
/// reaching its deadline check.
const POLL_REQUEST_TIMEOUT_MS: i64 = 60_000;

/// Time for the poll loop: the clock and the wait between polls.
#[async_trait]
pub trait Pacer: Send + Sync {
    fn now(&self) -> i64;
    async fn sleep(&self, ms: u64);
}

/// What a finished video is.
#[derive(Debug, Clone, PartialEq)]
pub struct GeneratedVideo {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub duration_seconds: Value,
    pub usage: Value,
}

fn media(message: String, code: &'static str, status: u16) -> AdapterError {
    LaneError { message, code, status }.into()
}

fn headers(auth: &Auth) -> Vec<(String, String)> {
    vec![("Content-Type".to_owned(), "application/json".to_owned()), ("Authorization".to_owned(), format!("Bearer {}", auth.token))]
}

fn plain(failure: super::catalog_fetch::HttpFailure) -> AdapterError {
    AdapterError::plain(failure.message)
}

/// `readError(res)`: the first 400 characters of the body.
fn read_error(reply: &PostReply) -> String {
    slice_utf16(&reply.body, 400)
}

fn is_ok(reply: &PostReply) -> bool {
    (200..300).contains(&reply.status)
}

/// `String(value || fallback)`.
fn text_or(value: Option<&Value>, fallback: &str) -> String {
    if truthy(value) { value.map(value_to_string).unwrap_or_default() } else { fallback.to_owned() }
}

/// One reference edits that image; several composite into a new one.
fn reference_params(refs: &[Value], body: &mut Map<String, Value>) {
    match refs.len() {
        0 => {}
        1 => {
            body.insert("image".into(), refs[0].clone());
        }
        _ => {
            body.insert("images".into(), Value::Array(refs.to_vec()));
        }
    }
}

fn size_params(options: &Value, body: &mut Map<String, Value>) {
    let aspect = text_or(options.get("aspectRatio"), "auto");
    if !aspect.is_empty() && aspect != "auto" {
        body.insert("aspect_ratio".into(), json!(aspect));
    }
    let resolution = text_or(options.get("resolution"), "").to_lowercase();
    if resolution == "1k" || resolution == "2k" {
        body.insert("resolution".into(), json!(resolution));
    }
}

/// `generateImage({ lane, model, prompt, options, references, signal })`.
#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of Node's call")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn generate_image(
    http: &dyn JsonPost,
    auth: &Auth,
    model: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
) -> Result<Vec<GeneratedImage>, AdapterError> {
    let count = match options.get("count").filter(|value| !value.is_null()) {
        None => 1,
        Some(value) => value
            .as_u64()
            .filter(|count| *count >= 1)
            .ok_or_else(|| media("count must be a whole number of images, at least 1.".to_owned(), "MEDIA_OPTION_UNSUPPORTED", 400))?,
    };
    let route = if references.is_empty() { "images/generations" } else { "images/edits" };
    let url = format!("{}/{route}", auth.base_url);
    let account = account_of(auth);
    let references = references.prepare(&Target { endpoint: &url, account: &account, model, operation: "image-edit" }).await?;
    let refs: Vec<Value> = references.iter().map(|r| json!({ "type": "image_url", "url": r.data_url() })).collect();
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(prompt));
    body.insert("n".into(), json!(count));
    body.insert("response_format".into(), json!("b64_json"));
    reference_params(&refs, &mut body);
    size_params(options, &mut body);
    // Image 2.0 pins a quality; Auto leaves it to the service.
    if let Some(quality) = options.get("quality").and_then(Value::as_str).filter(|quality| matches!(*quality, "low" | "medium")) {
        body.insert("quality".into(), json!(quality));
    }
    let reply = http.post(&url, &headers(auth), &Value::Object(body), IMAGE_TIMEOUT, cancel).await.map_err(plain)?;
    if !is_ok(&reply) {
        return Err(upstream_error("xAI image", reply.status, &read_error(&reply)).into());
    }
    let data = parse_json_body(&reply.body)?;
    let entries: Vec<&Value> = data.get("data").and_then(Value::as_array).into_iter().flatten().filter(|entry| truthy(entry.get("b64_json"))).collect();
    if entries.is_empty() {
        return Err(media("xAI returned no image data".to_owned(), "MEDIA_EMPTY_RESULT", 502));
    }
    // The reply's usage covers every image: it rides on the first.
    let mut usage = xai_usage(data.get("usage").unwrap_or(&Value::Null));
    entries
        .into_iter()
        .map(|entry| {
            Ok(GeneratedImage {
                bytes: decode_base64_media(&entry["b64_json"], "xAI image")?,
                mime: text_or(entry.get("mime_type"), "image/png"),
                revised_prompt: truthy(entry.get("revised_prompt")).then(|| value_to_string(&entry["revised_prompt"])),
                usage: usage.take(),
            })
        })
        .collect()
}

/// Whether a video's pictures guide it as references rather than pin its frames. Pinned frames are a
/// first, keyframes inside the clip and a last, as many as the model pins; unnamed, one picture is the
/// first frame and several are references.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn guided(options: &Value, pictures: usize, max_frames: usize) -> Result<bool, AdapterError> {
    match (options.get("referenceMode").and_then(Value::as_str).unwrap_or(""), pictures) {
        (_, 0) => Ok(false),
        ("references", _) => Ok(true),
        ("first_last_frame", given) if given <= max_frames => Ok(false),
        ("first_last_frame", given) => {
            let frames = if max_frames == 1 { "one frame".to_owned() } else { format!("{max_frames} frames") };
            Err(LaneError {
                message: format!("This model pins at most {frames}; {given} images were given. Remove {} and try again.", given - max_frames),
                code: "MEDIA_TOO_MANY_REFERENCES",
                status: 400,
            }
            .into())
        }
        (_, given) => Ok(given > 1),
    }
}

/// Where the keyframes between a first and a last frame fall: spread evenly over the clip on the
/// third-of-a-second grid xAI pins frames to. Two that land on one slot are refused, never moved.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn keyframe_times(count: usize, duration: i64) -> Result<Vec<f64>, AdapterError> {
    let slots: Vec<i64> = (1..=count).map(|at| (duration as f64 * 3.0 * at as f64 / (count + 1) as f64).round() as i64).collect();
    let inside = slots.first().is_none_or(|first| *first > 0) && slots.last().is_none_or(|last| *last < duration * 3);
    if !inside || slots.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(LaneError {
            message: format!("{count} keyframes need a clip of at least {} seconds.", (count + 1).div_ceil(3)),
            code: "MEDIA_OPTION_UNSUPPORTED",
            status: 400,
        }
        .into());
    }
    Ok(slots.into_iter().map(|slot| slot as f64 / 3.0).collect())
}

/// The voices a clip's people speak in (`reference_audios`), at most as many as the model takes.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn voice_references(options: &Value, controls: &Value) -> Result<Vec<Value>, AdapterError> {
    let voices: Vec<&str> = options.get("voices").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).filter(|v| !v.is_empty()).collect();
    let most = controls["maxVoices"].as_u64().unwrap_or(0) as usize;
    if voices.len() > most {
        let message = if most == 0 { "This model gives its people no chosen voice.".to_owned() } else { format!("This model takes up to {most} voices.") };
        return Err(LaneError { message, code: "MEDIA_OPTION_UNSUPPORTED", status: 400 }.into());
    }
    Ok(voices.into_iter().map(|voice| json!({ "voice_id": voice })).collect())
}

/// Starts a video request and answers its id.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
async fn submit(http: &dyn JsonPost, auth: &Auth, route: &str, body: Value, cancel: &CancellationToken) -> Result<String, AdapterError> {
    let started = http.post(&format!("{}/{route}", auth.base_url), &headers(auth), &body, START_TIMEOUT, cancel).await.map_err(plain)?;
    if !is_ok(&started) {
        return Err(upstream_error("xAI video", started.status, &read_error(&started)).into());
    }
    let start_data = parse_json_body(&started.body)?;
    let request_id = [start_data.get("request_id"), start_data.get("id")].into_iter().find(|v| truthy(*v)).flatten().map(value_to_string);
    request_id.ok_or_else(|| media("xAI video start returned no request id".to_owned(), "MEDIA_UPSTREAM_FAILED", 502))
}

/// `generateVideo({ lane, model, prompt, options, references, signal, onProgress })`.
#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of Node's call")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn generate_video(
    http: &dyn JsonPost,
    public: &dyn PublicFetch,
    pacer: &dyn Pacer,
    auth: &Auth,
    (model, controls): (&str, &Value),
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
    on_progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<GeneratedVideo, AdapterError> {
    // How the pictures are used is settled before any is read; how many the model takes is its own limit on them.
    let max_frames = controls["maxFrames"].as_u64().map_or(1, |frames| frames as usize);
    let guides = guided(options, references.len(), max_frames)?;
    let voices = voice_references(options, controls)?;
    let wanted = to_number_of(options.get("duration"));
    let wanted = if wanted.is_nan() || wanted == 0.0 { 5.0 } else { wanted };
    // Anything beyond a first frame (references, a last frame, keyframes, voices) is reference-to-video:
    // up to 720p, and on the original model up to ten seconds.
    let shaped = guides || references.len() > 1 || !voices.is_empty();
    let resolution = options.get("resolution").and_then(Value::as_str).filter(|r| matches!(*r, "480p" | "720p" | "1080p")).unwrap_or("480p");
    if shaped && resolution == "1080p" {
        return Err(media("Grok video supports up to 720p when using references, multiple frames or voices.".to_owned(), "MEDIA_OPTION_UNSUPPORTED", 400));
    }
    let ref_max_seconds = controls
        .pointer("/referenceLimits/durationRange/1")
        .and_then(Value::as_f64)
        .unwrap_or_else(|| if controls["maxFrames"].as_u64().unwrap_or(0) < 2 { 10.0 } else { 15.0 });
    if shaped && wanted.trunc() > ref_max_seconds {
        return Err(media(
            format!("This Grok video model supports up to {} seconds with reference images.", ref_max_seconds as i64),
            "MEDIA_OPTION_UNSUPPORTED",
            400,
        ));
    }
    let duration = wanted.trunc().clamp(1.0, 15.0) as i64;
    let endpoint = format!("{}/videos/generations", auth.base_url);
    let account = account_of(auth);
    let references = references.prepare(&Target { endpoint: &endpoint, account: &account, model, operation: "video-reference" }).await?;
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("prompt".into(), json!(prompt));
    body.insert("duration".into(), json!(duration));
    body.insert("resolution".into(), json!(resolution));
    let aspect = text_or(options.get("aspectRatio"), "auto");
    if !aspect.is_empty() && aspect != "auto" {
        body.insert("aspect_ratio".into(), json!(aspect));
    }
    let refs: Vec<Value> = references.iter().map(|r| json!({ "url": r.data_url() })).collect();
    if guides {
        body.insert("reference_images".into(), Value::Array(refs));
    } else if let Some((first, rest)) = refs.split_first() {
        body.insert("image".into(), first.clone());
        if let Some((last, inside)) = rest.split_last() {
            body.insert("last_frame".into(), last.clone());
            if !inside.is_empty() {
                let times = keyframe_times(inside.len(), duration)?;
                let keyframes: Vec<Value> = inside.iter().zip(times).map(|(image, at)| json!({ "image": image, "timestamp_s": at })).collect();
                body.insert("keyframes".into(), Value::Array(keyframes));
            }
        }
    }
    if !voices.is_empty() {
        body.insert("reference_audios".into(), Value::Array(voices));
    }
    if options.get("audio").and_then(Value::as_str) == Some("off") {
        body.insert("generate_audio".into(), json!(false));
    }
    let request_id = submit(http, auth, "videos/generations", Value::Object(body), cancel).await?;
    follow(http, public, pacer, auth, &request_id, (duration as f64, resolution), cancel, on_progress).await
}

/// Edits or extends one video (`options.videoOperation`): an edit keeps the clip's length and changes
/// what the prompt names; an extension continues it from its last frame by `duration` seconds.
#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of Node's call")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn transform_video(
    http: &dyn JsonPost,
    public: &dyn PublicFetch,
    pacer: &dyn Pacer,
    auth: &Auth,
    model: &str,
    prompt: &str,
    options: &Value,
    source: &MediaClip,
    cancel: &CancellationToken,
    on_progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<GeneratedVideo, AdapterError> {
    let video = json!({ "url": format!("data:{};base64,{}", source.mime, base64::engine::general_purpose::STANDARD.encode(&source.bytes)) });
    let source_seconds = source.asset.as_ref().and_then(|asset| asset["durationSeconds"].as_f64()).unwrap_or(0.0);
    let (route, body, seconds) = match options.get("videoOperation").and_then(Value::as_str) {
        Some("edit") => ("videos/edits", json!({ "model": model, "prompt": prompt, "video": video }), source_seconds),
        Some("extend") => {
            let wanted = to_number_of(options.get("duration"));
            let added = if wanted.is_nan() || wanted == 0.0 { 6 } else { wanted.trunc().clamp(2.0, 10.0) as i64 };
            ("videos/extensions", json!({ "model": model, "prompt": prompt, "duration": added, "video": video }), source_seconds + added as f64)
        }
        other => return Err(media(format!("xAI cannot {} a video.", other.unwrap_or("rework")), "MEDIA_OPTION_UNSUPPORTED", 400)),
    };
    let request_id = submit(http, auth, route, body, cancel).await?;
    follow(http, public, pacer, auth, &request_id, (seconds, "720p"), cancel, on_progress).await
}

/// Follows a video request to its end and downloads what it made; `expected` is the length and size
/// asked for, billed when the answer does not report its own.
#[allow(clippy::too_many_arguments, reason = "one poll loop's whole input")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
async fn follow(
    http: &dyn JsonPost,
    public: &dyn PublicFetch,
    pacer: &dyn Pacer,
    auth: &Auth,
    request_id: &str,
    (duration, resolution): (f64, &str),
    cancel: &CancellationToken,
    on_progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<GeneratedVideo, AdapterError> {
    let headers = headers(auth);
    let deadline = pacer.now() + TOTAL_TIMEOUT_MS;
    loop {
        if cancel.is_cancelled() {
            return Err(media("canceled".to_owned(), "MEDIA_CANCELED", 499));
        }
        if pacer.now() > deadline {
            return Err(media("xAI video poll budget exceeded".to_owned(), "MEDIA_TIMEOUT", 504));
        }
        pacer.sleep(POLL_INTERVAL_MS).await;
        let remaining = (deadline - pacer.now()).max(1);
        let timeout = Duration::from_millis(remaining.min(POLL_REQUEST_TIMEOUT_MS) as u64);
        let poll = http.get(&format!("{}/videos/{request_id}", auth.base_url), &headers, timeout, cancel).await.map_err(plain)?;
        if !is_ok(&poll) && poll.status != 202 {
            return Err(upstream_error("xAI video poll", poll.status, &read_error(&poll)).into());
        }
        let data: Value = mixdog_js::json_parse(&poll.body).unwrap_or_else(|_| json!({}));
        if let Some(progress) = data.get("progress").and_then(Value::as_f64) {
            on_progress(progress);
        }
        match data.get("status").and_then(Value::as_str) {
            Some("done") => {
                let video = data.get("video").unwrap_or(&Value::Null);
                // The billed cost (when reported) is the price; seconds + resolution let the
                // catalog's per-second rate price it otherwise.
                let reported = to_number_of(video.get("duration"));
                let seconds = if reported.is_nan() || reported == 0.0 { duration } else { reported };
                let mut usage = xai_usage(data.get("usage").unwrap_or(&Value::Null)).and_then(|v| v.as_object().cloned()).unwrap_or_default();
                usage.insert("seconds".into(), json_number(seconds));
                usage.insert("resolution".into(), json!(resolution));
                let usage = Value::Object(usage);
                let with_usage = |mut error: AdapterError| {
                    error.usage = reported_usage(Some(usage.clone())).map(Box::new);
                    error
                };
                if !truthy(video.get("url")) {
                    return Err(with_usage(media("xAI video finished without a URL".to_owned(), "MEDIA_EMPTY_RESULT", 502)));
                }
                let bytes = download_public_media(public, &value_to_string(&video["url"]), &Limits { label: "xAI video", ..Limits::default() }, cancel)
                    .await
                    .map_err(with_usage)?;
                return Ok(GeneratedVideo { bytes, mime: "video/mp4", duration_seconds: json_number(seconds), usage });
            }
            Some(status @ ("failed" | "expired")) => {
                let code = data.get("error").and_then(|e| e.get("code")).filter(|c| truthy(Some(c))).map(value_to_string);
                let suffix = code.map(|c| format!(": {c}")).unwrap_or_default();
                let mut error = media(format!("xAI video {status}{suffix}"), "MEDIA_UPSTREAM_FAILED", 502);
                error.usage = reported_usage(xai_usage(data.get("usage").unwrap_or(&Value::Null))).map(Box::new);
                return Err(error);
            }
            _ => {}
        }
    }
}

/// Reads `prompt` aloud in the chosen voice (`options.voice`; none: xAI's default), the language read
/// from the words: the finished audio file and its type.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn speak(http: &dyn JsonPost, auth: &Auth, prompt: &str, options: &Value, cancel: &CancellationToken) -> Result<(Vec<u8>, String), AdapterError> {
    let mut body = Map::new();
    body.insert("text".into(), json!(prompt));
    body.insert("language".into(), json!("auto"));
    if let Some(voice) = options.get("voice").and_then(Value::as_str).filter(|voice| !voice.is_empty()) {
        body.insert("voice_id".into(), json!(voice));
    }
    let reply = http.post_for_bytes(&format!("{}/tts", auth.base_url), &headers(auth), &Value::Object(body), SPEECH_TIMEOUT, cancel).await.map_err(plain)?;
    if !(200..300).contains(&reply.status) {
        let text = String::from_utf8_lossy(&reply.body);
        return Err(upstream_error("xAI speech", reply.status, &slice_utf16(&text, 400)).into());
    }
    if reply.body.is_empty() {
        return Err(media("xAI speech returned no audio".to_owned(), "MEDIA_EMPTY_RESULT", 502));
    }
    let stated = reply.headers.iter().find(|(name, _)| name.eq_ignore_ascii_case("content-type")).map(|(_, value)| value.as_str()).unwrap_or_default();
    let mime = stated.split(';').next().map(str::trim).unwrap_or_default();
    let mime_lower = mime.to_ascii_lowercase();
    if mime_lower.strip_prefix("audio/").is_none_or(str::is_empty) {
        let kind = if mime.is_empty() { "unknown content type" } else { mime };
        return Err(media(format!("xAI speech returned non-audio response ({kind})"), "MEDIA_UPSTREAM_FAILED", 502));
    }
    Ok((reply.body, mime_lower))
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use async_trait::async_trait;

    use super::*;
    use crate::media::adapter_http::{BytesReply, PostReply};
    use crate::media::catalog_fetch::HttpFailure;
    use crate::media::download::PublicResponse;
    use crate::media::references::Reference;

    struct StubHttp(Mutex<VecDeque<BytesReply>>);

    #[async_trait]
    impl JsonPost for StubHttp {
        async fn post(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!("no request should be sent")
        }
        async fn post_for_bytes(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
            Ok(self.0.lock().unwrap().pop_front().expect("bytes reply"))
        }
        async fn get(&self, _: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!("no request should be sent")
        }
    }

    struct NoPublic;

    #[async_trait]
    impl PublicFetch for NoPublic {
        async fn get(&self, _: &str, _: &[(String, String)], _: &CancellationToken) -> Result<Box<dyn PublicResponse>, AdapterError> {
            unreachable!()
        }
    }

    struct NoPacer;

    #[async_trait]
    impl Pacer for NoPacer {
        fn now(&self) -> i64 {
            0
        }
        async fn sleep(&self, _: u64) {}
    }

    fn auth() -> Auth {
        Auth { token: "tok".into(), base_url: "https://api.x.ai/v1".into(), ..Auth::default() }
    }

    #[tokio::test]
    async fn speak_rejects_non_audio_2xx_responses() {
        let cancel = CancellationToken::new();
        for headers in [vec![("Content-Type".into(), "application/json".into())], vec![("content-type".into(), "text/html; charset=utf-8".into())], Vec::new()]
        {
            let http = StubHttp(Mutex::new(VecDeque::from([BytesReply { status: 200, headers, body: b"{\"error\":\"nope\"}".to_vec() }])));
            let error = speak(&http, &auth(), "hello", &json!({}), &cancel).await.unwrap_err();
            assert_eq!(error.code.as_deref(), Some("MEDIA_UPSTREAM_FAILED"));
            assert!(error.message.contains("non-audio response"), "{}", error.message);
        }

        let http = StubHttp(Mutex::new(VecDeque::from([BytesReply {
            status: 200,
            headers: vec![("Content-Type".into(), "AUDIO/WAV; charset=binary".into())],
            body: b"RIFF".to_vec(),
        }])));
        let (bytes, mime) = speak(&http, &auth(), "hello", &json!({}), &cancel).await.unwrap();
        assert_eq!((bytes, mime), (b"RIFF".to_vec(), "audio/wav".to_owned()));
    }

    #[tokio::test]
    async fn grok_video_refuses_unsupported_reference_resolution_or_duration_without_downgrading() {
        let http = StubHttp(Mutex::new(VecDeque::new()));
        let cancel = CancellationToken::new();
        let two = References::new(vec![Reference::base64("AAAA"), Reference::base64("AAAB")], 14);
        let v15 = json!({"maxFrames": 6, "maxVoices": 3, "referenceLimits": {"resolution": ["480p", "720p"]}});
        let err = generate_video(
            &http,
            &NoPublic,
            &NoPacer,
            &auth(),
            ("grok-imagine-video-1.5", &v15),
            "wave",
            &json!({"referenceMode": "references", "resolution": "1080p"}),
            &two,
            &cancel,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));

        let orig = json!({"maxFrames": 1, "referenceLimits": {"durationRange": [1, 10]}});
        let err = generate_video(
            &http,
            &NoPublic,
            &NoPacer,
            &auth(),
            ("grok-imagine-video", &orig),
            "wave",
            &json!({"duration": 15, "resolution": "720p"}),
            &two,
            &cancel,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
    }
}
