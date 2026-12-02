//! Gemini video adapter, API-key lane (`adapters/gemini-video.mjs`). Two upstream shapes live
//! behind one lane: Omni Flash answers on the Interactions API in a single call, with the mp4
//! inline as base64 on a `model_output` step; Veo 3.1 is a long-running predict: submit, poll the
//! operation, then pull the sample URI with `alt=media`.

use std::time::Duration;

use base64::Engine as _;
use mixdog_js::value_to_string;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::adapter_http::JsonPost;
use super::download::{AdapterError, Limits, PublicFetch, download_gemini_media, parse_json_body};
use super::gemini_image::encode_uri_component;
use super::image_api::truthy;
use super::jobs::MediaClip;
use super::lanes::LaneError;
use super::references::{References, Target, key_account};
use super::upstream::{decode_base64_media, upstream_error};
use super::usage::{interactions_usage, reported_usage};
use super::xai::Pacer;

const VEO_DEFAULT_SECONDS: i64 = 8;
const BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
const OMNI_TIMEOUT: Duration = Duration::from_secs(600);
const POLL_INTERVAL_MS: u64 = 8_000;
const TOTAL_TIMEOUT_MS: i64 = 900_000;
/// Submission and each poll need their own ceiling: an unbounded request keeps the 15-minute
/// budget from ever starting (or ever ending).
const REQUEST_TIMEOUT_MS: i64 = 60_000;

/// What a generation returns.
#[derive(Debug, Clone, PartialEq)]
pub struct GeminiVideo {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub usage: Option<Value>,
}

fn media(message: String, code: &'static str, status: u16) -> AdapterError {
    LaneError { message, code, status }.into()
}

fn plain(failure: super::catalog_fetch::HttpFailure) -> AdapterError {
    AdapterError::plain(failure.message)
}

fn is_ok(status: u16) -> bool {
    (200..300).contains(&status)
}

fn aspect_for(options: &Value) -> String {
    let aspect = options.get("aspectRatio");
    let aspect = if truthy(aspect) { aspect.map(value_to_string).unwrap_or_default() } else { "auto".to_owned() };
    if aspect == "auto" { "16:9".to_owned() } else { aspect }
}

fn key_headers(key: &str) -> Vec<(String, String)> {
    vec![("Content-Type".to_owned(), "application/json".to_owned()), ("x-goog-api-key".to_owned(), key.to_owned())]
}

/// Omni's task for its pictures. None is text-to-video and one is the first frame; references keep
/// their subjects without fixing a frame. Two pictures as a first and a last frame, or several left
/// unnamed, carry no task: the model reads their roles from the prompt, as Omni advises.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn omni_task(mode: &str, pictures: usize) -> Result<Option<&'static str>, AdapterError> {
    match (mode, pictures) {
        (_, 0) => Ok(Some("text_to_video")),
        ("references", _) => Ok(Some("reference_to_video")),
        (_, 1) => Ok(Some("image_to_video")),
        ("first_last_frame", given) if given > 2 => Err(LaneError {
            message: format!("A first and a last frame take one or two images; {given} were given. Remove {} and try again.", given - 2),
            code: "MEDIA_TOO_MANY_REFERENCES",
            status: 400,
        }
        .into()),
        _ => Ok(None),
    }
}

/// One clip as an Interactions input part.
fn clip_part(clip: &MediaClip) -> Value {
    json!({ "type": "video", "data": base64::engine::general_purpose::STANDARD.encode(&clip.bytes), "mime_type": clip.mime })
}

#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of the call")]
async fn via_omni(
    http: &dyn JsonPost,
    key: &str,
    model: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    clips: &[MediaClip],
    cancel: &CancellationToken,
) -> Result<GeminiVideo, AdapterError> {
    let (endpoint, account) = (format!("{BASE_URL}/interactions"), key_account(key));
    // An edit or an extension reworks its one video; otherwise the clips are reference videos.
    let operation = options.get("videoOperation").and_then(Value::as_str).filter(|operation| matches!(*operation, "edit" | "extend"));
    // How the pictures are used is settled before any is read.
    let mode = options.get("referenceMode").and_then(Value::as_str).unwrap_or("");
    let task = match operation {
        Some(operation) => Some(operation),
        None if !clips.is_empty() => Some("reference_to_video"),
        None => omni_task(mode, references.len())?,
    };
    let wanted = mixdog_js::to_number_of(options.get("duration"));
    let first_last = operation.is_none() && references.len() == 2 && mode != "references";
    if first_last && wanted.is_finite() && wanted.trunc() > 10.0 {
        return Err(media("Gemini Omni supports up to 10 seconds between a first and a last frame.".to_owned(), "MEDIA_OPTION_UNSUPPORTED", 400));
    }
    let seconds = (wanted.is_finite() && wanted > 0.0).then(|| {
        // Clips run 3 to 15 seconds; extensions up to ten.
        let longest = if operation == Some("extend") { 10.0 } else { 15.0 };
        wanted.trunc().clamp(3.0, longest) as i64
    });
    // A clip longer than ten seconds follows one reference video; a shorter one up to three.
    if operation.is_none() && clips.len() > 1 && seconds.unwrap_or(10) > 10 {
        return Err(LaneError {
            message: format!("A clip longer than 10 seconds follows one reference video; {} were given.", clips.len()),
            code: "MEDIA_TOO_MANY_REFERENCES",
            status: 400,
        }
        .into());
    }
    let references = references.prepare(&Target { endpoint: &endpoint, account: &account, model, operation: "video-omni" }).await?;
    // Omni takes a multimodal input array: the videos, the pictures in order, then the prompt.
    let input = if references.is_empty() && clips.is_empty() {
        json!(prompt)
    } else {
        let mut parts: Vec<Value> = clips.iter().map(clip_part).collect();
        parts.extend(references.iter().map(|r| json!({ "type": "image", "data": r.base64(), "mime_type": r.mime() })));
        parts.push(json!({ "type": "text", "text": prompt }));
        Value::Array(parts)
    };
    let mut format = Map::new();
    format.insert("type".into(), json!("video"));
    // An edit or an extension keeps its video's shape.
    if operation.is_none() {
        format.insert("aspect_ratio".into(), json!(aspect_for(options)));
        if let Some(resolution) = options.get("resolution").and_then(Value::as_str).filter(|r| matches!(*r, "360p" | "720p" | "1080p" | "4k")) {
            format.insert("resolution".into(), json!(resolution));
        }
    }
    if let Some(seconds) = seconds.filter(|_| operation != Some("edit")) {
        format.insert("duration".into(), json!(format!("{seconds}s")));
    }
    let mut body = Map::new();
    body.insert("model".into(), json!(model));
    body.insert("input".into(), input);
    body.insert("response_format".into(), Value::Object(format));
    if let Some(task) = task {
        body.insert("generation_config".into(), json!({ "video_config": { "task": task } }));
    }
    let body = Value::Object(body);
    let reply = http.post(&format!("{BASE_URL}/interactions"), &key_headers(key), &body, OMNI_TIMEOUT, cancel).await.map_err(plain)?;
    if !is_ok(reply.status) {
        return Err(upstream_error("Gemini Omni video", reply.status, &reply.body).into());
    }
    let data = parse_json_body(&reply.body)?;
    let usage = interactions_usage(data.get("usage").unwrap_or(&Value::Null));
    let steps: &[Value] = data.get("steps").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    for step in steps {
        let content: Vec<&Value> = match step.get("content") {
            Some(Value::Array(items)) => items.iter().collect(),
            Some(single) if truthy(Some(single)) => vec![single],
            _ => Vec::new(),
        };
        let video =
            content.into_iter().find(|item| item.get("type").and_then(Value::as_str) == Some("video") && item.get("data").is_some_and(Value::is_string));
        if let Some(video) = video {
            let bytes = decode_base64_media(&video["data"], "Gemini Omni video")?;
            let mime = if truthy(video.get("mime_type")) { value_to_string(&video["mime_type"]) } else { "video/mp4".to_owned() };
            return Ok(GeminiVideo { bytes, mime, usage });
        }
    }
    let mut error = media("Gemini Omni returned no video data".to_owned(), "MEDIA_EMPTY_RESULT", 502);
    error.usage = reported_usage(usage).map(Box::new);
    Err(error)
}

#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of Node's call")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
async fn via_veo(
    http: &dyn JsonPost,
    public: &dyn PublicFetch,
    pacer: &dyn Pacer,
    key: &str,
    model: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
    on_progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<GeminiVideo, AdapterError> {
    // Veo takes one start image; a second is refused, never ignored, and before any picture is read.
    if references.len() > 1 {
        return Err(LaneError {
            message: format!("Veo takes one start image; {} were given. Remove {} and try again.", references.len(), references.len() - 1),
            code: "MEDIA_TOO_MANY_REFERENCES",
            status: 400,
        }
        .into());
    }
    let resolution = if truthy(options.get("resolution")) { options.get("resolution").map(value_to_string).unwrap_or_default() } else { String::new() };
    let wanted = mixdog_js::to_number_of(options.get("duration"));
    let duration = if wanted.is_nan() { 0 } else { wanted.trunc() as i64 };
    if resolution == "1080p" && [4, 6].contains(&duration) {
        return Err(media("Veo at 1080p requires an 8-second clip.".to_owned(), "MEDIA_OPTION_UNSUPPORTED", 400));
    }
    let (endpoint, account) = (format!("{BASE_URL}/models/{}:predictLongRunning", encode_uri_component(model)), key_account(key));
    let references = references.prepare(&Target { endpoint: &endpoint, account: &account, model, operation: "video-seed" }).await?;
    let headers = key_headers(key);
    let mut parameters = Map::new();
    parameters.insert("aspectRatio".into(), json!(aspect_for(options)));
    let mut instance = Map::new();
    instance.insert("prompt".into(), json!(prompt));
    // Veo accepts a single seed image for image-to-video.
    if let Some(seed) = references.first() {
        instance.insert("image".into(), json!({ "bytesBase64Encoded": seed.base64(), "mimeType": seed.mime() }));
    }
    if resolution == "720p" || resolution == "1080p" {
        parameters.insert("resolution".into(), json!(resolution));
    }
    // Veo takes discrete clip lengths; anything else is rejected upstream, so an out-of-contract
    // value is dropped rather than forwarded.
    if [4, 6, 8].contains(&duration) {
        parameters.insert("durationSeconds".into(), json!(duration));
    }

    // The budget starts at submission, not after it: a hung predictLongRunning POST would
    // otherwise run without any ceiling of its own.
    let deadline = pacer.now() + TOTAL_TIMEOUT_MS;
    let bounded = || Duration::from_millis((deadline - pacer.now()).clamp(1, REQUEST_TIMEOUT_MS) as u64);
    let body = json!({ "instances": [Value::Object(instance)], "parameters": Value::Object(parameters.clone()) });
    let started =
        http.post(&format!("{BASE_URL}/models/{}:predictLongRunning", encode_uri_component(model)), &headers, &body, bounded(), cancel).await.map_err(plain)?;
    if !is_ok(started.status) {
        return Err(upstream_error("Veo video", started.status, &started.body).into());
    }
    let operation = parse_json_body(&started.body)?;
    let Some(name) = operation.get("name").filter(|n| truthy(Some(n))).map(value_to_string) else {
        return Err(media("Veo returned no operation name".to_owned(), "MEDIA_UPSTREAM_FAILED", 502));
    };

    loop {
        if cancel.is_cancelled() {
            return Err(media("canceled".to_owned(), "MEDIA_CANCELED", 499));
        }
        if pacer.now() > deadline {
            return Err(media("Veo poll budget exceeded".to_owned(), "MEDIA_TIMEOUT", 504));
        }
        pacer.sleep(POLL_INTERVAL_MS).await;
        let poll = http.get(&format!("{BASE_URL}/{name}"), &headers, bounded(), cancel).await.map_err(plain)?;
        if !is_ok(poll.status) {
            return Err(upstream_error("Veo poll", poll.status, &poll.body).into());
        }
        let data = parse_json_body(&poll.body)?;
        if !truthy(data.get("done")) {
            // The operation exposes no percentage; keep the UI moving with a coarse heartbeat
            // instead of a fake number.
            on_progress(50.0);
            continue;
        }
        if let Some(error) = data.get("error").filter(|e| truthy(Some(e))) {
            let message = error.get("message").filter(|m| truthy(Some(m))).map_or_else(|| "unknown error".to_owned(), value_to_string);
            return Err(media(format!("Veo generation failed: {message}"), "MEDIA_UPSTREAM_FAILED", 502));
        }
        let response = data.get("response");
        let sample = [
            response.and_then(|r| r.get("generateVideoResponse")).and_then(|g| g.get("generatedSamples")).and_then(|s| s.get(0)),
            response.and_then(|r| r.get("generatedVideos")).and_then(|s| s.get(0)),
        ]
        .into_iter()
        .find(|s| truthy(*s))
        .flatten();
        let video = sample.and_then(|s| s.get("video"));
        let uri = [video.and_then(|v| v.get("uri")), video.and_then(|v| v.get("fileUri"))].into_iter().find(|u| truthy(*u)).flatten();
        let Some(uri) = uri else {
            return Err(media("Veo finished without a video URI".to_owned(), "MEDIA_EMPTY_RESULT", 502));
        };
        // Veo reports no usage; it bills per generated second. The response does not echo the
        // length, so the requested one (default 8s) is the billed one. A failed download still
        // leaves the generated seconds billed.
        let seconds = parameters.get("durationSeconds").and_then(Value::as_i64).unwrap_or(VEO_DEFAULT_SECONDS);
        let usage = json!({ "seconds": seconds, "resolution": parameters.get("resolution").cloned().unwrap_or_else(|| json!("720p")) });
        let limits = Limits { label: "Veo video", ..Limits::default() };
        // The download is part of the generation budget: unbounded, it held the job slot and the upstream connection
        // open after the poll loop finished (`boundedSignal(signal, deadline, TOTAL_TIMEOUT_MS)`).
        let remaining = (deadline - pacer.now()).clamp(1, TOTAL_TIMEOUT_MS) as u64;
        let media_uri = value_to_string(uri);
        let downloaded = tokio::select! {
            biased;
            downloaded = download_gemini_media(public, &media_uri, key, &limits, cancel) => downloaded,
            () = pacer.sleep(remaining) => Err(AdapterError::plain("The operation was aborted due to timeout")),
        };
        return match downloaded {
            Ok(bytes) => Ok(GeminiVideo { bytes, mime: "video/mp4".to_owned(), usage: Some(usage) }),
            Err(mut error) => {
                error.usage = reported_usage(Some(usage)).map(Box::new);
                Err(error)
            }
        };
    }
}

/// `generateVideo({ model, prompt, options, references, signal, onProgress })`; `key` is the
/// Gemini API key.
#[allow(clippy::too_many_arguments, reason = "the adapter's own parameters, one per field of Node's call")]
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn generate_video(
    http: &dyn JsonPost,
    public: &dyn PublicFetch,
    pacer: &dyn Pacer,
    key: &str,
    model: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    clips: &[MediaClip],
    cancel: &CancellationToken,
    on_progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<GeminiVideo, AdapterError> {
    if model.to_lowercase().contains("omni") {
        via_omni(http, key, model, prompt, options, references, clips, cancel).await
    } else {
        via_veo(http, public, pacer, key, model, prompt, options, references, cancel, on_progress).await
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;

    use super::*;
    use crate::media::adapter_http::{BytesReply, PostReply};
    use crate::media::catalog_fetch::HttpFailure;
    use crate::media::download::PublicResponse;
    use crate::media::references::Reference;

    struct NoHttp;

    #[async_trait]
    impl JsonPost for NoHttp {
        async fn post(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!("no request should be sent")
        }
        async fn post_for_bytes(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
            unreachable!()
        }
        async fn get(&self, _: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!()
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

    #[tokio::test]
    async fn veo_1080p_and_omni_first_last_frame_reject_unsupported_durations() {
        let cancel = CancellationToken::new();
        let none = References::new(Vec::new(), 1);
        for seconds in [4, 6] {
            let err = generate_video(
                &NoHttp,
                &NoPublic,
                &NoPacer,
                "gk",
                "veo-3.1",
                "wave",
                &json!({"resolution": "1080p", "duration": seconds}),
                &none,
                &[],
                &cancel,
                &|_| {},
            )
            .await
            .unwrap_err();
            assert_eq!(err.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
        }

        let two = References::new(vec![Reference::base64("AAAA"), Reference::base64("AAAB")], 6);
        let err = generate_video(
            &NoHttp,
            &NoPublic,
            &NoPacer,
            "gk",
            "gemini-omni-1.2-flash",
            "wave",
            &json!({"referenceMode": "first_last_frame", "duration": 15}),
            &two,
            &[],
            &cancel,
            &|_| {},
        )
        .await
        .unwrap_err();
        assert_eq!(err.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"));
    }
}
