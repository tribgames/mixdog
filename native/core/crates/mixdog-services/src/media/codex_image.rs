//! ChatGPT OAuth image adapter (`openai-oauth` lane; `adapters/codex-image.mjs`) and the usage
//! window lookup it uses (`chatgpt-usage.mjs`).
//!
//! Primary path: the subscription's Images endpoints on the Codex backend (`images/generations`,
//! or `images/edits` when reference images are given), a plain JSON request answered with the
//! finished image as base64. Fallback path, used only when those endpoints are not served
//! (404/405/501, or the edge's HTML 403 for an unknown route): the hosted `image_generation` tool
//! on the responses backend. Its final image arrives on the `image_generation_call` item; a
//! stream that only produced partial preview frames fails instead of saving a draft as the
//! result. Usage-limit failures name the reset time, looked up from the account's usage summary
//! when the failure itself omits it.
//!
//! An OpenAI API key (`openai` lane) sends the same Images request to the public API, billed to the
//! key: no client identity, usage window or fallback.

use std::time::Duration;

use async_trait::async_trait;
use mixdog_js::{js_trim, to_number_of, value_to_string};
use reqwest::Url;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::adapter_http::{JsonPost, PostReply};
use super::catalog_fetch::Auth;
use super::download::AdapterError;
use super::image_api::truthy;
use super::lanes::LaneError;
use super::references::{ImageReference, References, Target, account_of};
use super::upstream::{Headers, UsageLimit, decode_base64_media, upstream_error, usage_limit_error, usage_limit_from_response, usage_limit_info};
use super::usage::{has_reported_usage, reported_usage, responses_usage};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(400);
const LOOKUP_TIMEOUT: Duration = Duration::from_secs(10);
const LABEL: &str = "ChatGPT image";
const API_LABEL: &str = "OpenAI image";
pub const CHATGPT_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

/// The file formats the image engines write, and what each is.
const FORMATS: [(&str, &str); 4] = [("png", "image/png"), ("jpeg", "image/jpeg"), ("webp", "image/webp"), ("gif", "image/gif")];
/// How many frames an animated GIF holds.
const GIF_FRAMES: std::ops::RangeInclusive<u64> = 2..=16;

/// The output an engine is asked for: its format (none: the engine's PNG) and, for a GIF, its frames.
struct Output {
    format: Option<&'static str>,
    frames: Option<u64>,
}

impl Output {
    fn mime(&self, answered: Option<&str>) -> &'static str {
        let format = answered.or(self.format).unwrap_or("png");
        FORMATS.iter().find(|(name, _)| *name == format).map_or("image/png", |(_, mime)| mime)
    }

    fn apply(&self, body: &mut Map<String, Value>) {
        if let Some(format) = self.format {
            body.insert("output_format".into(), json!(format));
        }
        if let Some(frames) = self.frames {
            body.insert("frame_count".into(), json!(frames));
        }
    }
}

/// The signed-in ChatGPT session (`OpenAIOAuthProvider.ensureAuth()`).
#[derive(Debug, Clone)]
pub struct CodexAuth {
    pub access_token: String,
    pub account_id: Option<String>,
}

/// What the adapter takes from the chat provider's world: the login, the client identity the
/// backend version-gates on, and the reset-time lookup. Implemented in the provider layer
/// (`resolveCodexAuth`, `codex-client-meta.mjs`); `lookup_reset` is [`chatgpt_limit_reset_at`].
#[async_trait]
pub trait CodexSession: Send + Sync {
    async fn auth(&self) -> Result<CodexAuth, AdapterError>;
    /// `warmCodexClientVersion()`: discovery and generation report the same client version.
    async fn warm_version(&self);
    fn user_agent(&self) -> String;
    fn version_header(&self) -> String;
    fn originator(&self) -> String;
    /// `CODEX_RESPONSES_URL`.
    fn responses_url(&self) -> String;
    /// `randomBytes(16).toString('hex')`.
    fn request_id(&self) -> String;
    async fn lookup_reset(&self, auth: &CodexAuth, limit_id: &str, cancel: &CancellationToken) -> Option<i64>;
}

/// What a generation returns.
#[derive(Debug, Clone, PartialEq)]
pub struct CodexImage {
    /// Every image of the generation, in the order ChatGPT returned them.
    pub images: Vec<Vec<u8>>,
    pub mime: String,
    pub revised_prompt: Option<String>,
    pub actual_model: Option<String>,
    pub usage: Option<Value>,
}

fn media(message: String, code: &'static str, status: u16) -> AdapterError {
    LaneError { message, code, status }.into()
}

fn header(reply: &PostReply, name: &str) -> Option<String> {
    reply.headers.iter().find(|(key, _)| key.eq_ignore_ascii_case(name)).map(|(_, value)| value.clone())
}

fn images_url(session: &dyn CodexSession, route: &str) -> String {
    Url::parse(&session.responses_url()).and_then(|base| base.join(route)).map(|url| url.to_string()).unwrap_or_default()
}

fn images_headers(session: &dyn CodexSession, auth: &CodexAuth) -> Vec<(String, String)> {
    let mut headers = vec![
        ("Authorization".to_owned(), format!("Bearer {}", auth.access_token)),
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Accept".to_owned(), "application/json".to_owned()),
        ("originator".to_owned(), session.originator()),
        ("x-client-request-id".to_owned(), session.request_id()),
        ("version".to_owned(), session.version_header()),
        ("User-Agent".to_owned(), session.user_agent()),
    ];
    if let Some(account) = auth.account_id.as_ref().filter(|a| !a.is_empty()) {
        headers.push(("ChatGPT-Account-ID".to_owned(), account.clone()));
    }
    headers
}

fn responses_headers(session: &dyn CodexSession, auth: &CodexAuth) -> Vec<(String, String)> {
    vec![
        ("Authorization".to_owned(), format!("Bearer {}", auth.access_token)),
        ("Content-Type".to_owned(), "application/json".to_owned()),
        ("Accept".to_owned(), "text/event-stream".to_owned()),
        ("OpenAI-Beta".to_owned(), "responses=experimental".to_owned()),
        ("originator".to_owned(), session.originator()),
        ("chatgpt-account-id".to_owned(), auth.account_id.clone().unwrap_or_default()),
        ("x-client-request-id".to_owned(), session.request_id()),
        ("version".to_owned(), session.version_header()),
        ("User-Agent".to_owned(), session.user_agent()),
    ]
}

/// The endpoint is not served for this backend: a missing route or method, or the edge's HTML 403
/// page that unknown backend routes answer with. Auth, billing and limit failures come back as
/// JSON and are reported, not retried.
fn images_endpoint_unavailable(reply: &PostReply) -> bool {
    if [404, 405, 501].contains(&reply.status) {
        return true;
    }
    reply.status == 403 && !header(reply, "content-type").unwrap_or_default().to_lowercase().contains("json")
}

/// What an image engine used, priced at its own rates: the pictures of its input and output apart from the words.
/// OpenAI bills these at the uncached rates, so a cached count is not kept.
fn engine_usage(usage: &Value) -> Option<Value> {
    let mut out = responses_usage(usage)?.as_object().cloned()?;
    out.shift_remove("cachedTokens");
    let images = |details: &str| {
        let counted = to_number_of(usage.get(details).and_then(|d| d.get("image_tokens")));
        (counted.trunc() > 0.0).then(|| mixdog_js::json_number(counted.trunc()))
    };
    if let Some(tokens) = images("input_tokens_details") {
        out.insert("inputImageTokens".into(), tokens);
    }
    let drawn = images("output_tokens_details").or_else(|| out.get("outputTokens").filter(|tokens| tokens.as_f64() > Some(0.0)).cloned());
    if let Some(tokens) = drawn {
        out.insert("outputImageTokens".into(), tokens);
    }
    Some(Value::Object(out))
}

async fn limit_error(limit: &UsageLimit, session: &dyn CodexSession, auth: &CodexAuth, cancel: &CancellationToken) -> AdapterError {
    let resets_at = match limit.resets_at {
        Some(at) => Some(at),
        None => session.lookup_reset(auth, &limit.limit_id, cancel).await,
    };
    let (error, resets) = usage_limit_error(LABEL, &UsageLimit { limit_id: limit.limit_id.clone(), resets_at });
    let mut error: AdapterError = error.into();
    error.resets_at = resets;
    error
}

async fn failed_response(reply: &PostReply, session: &dyn CodexSession, auth: &CodexAuth, cancel: &CancellationToken) -> AdapterError {
    if let Some(limit) = usage_limit_from_response(reply.status, &reply.body, &Headers(&reply.headers)) {
        return limit_error(&limit, session, auth, cancel).await;
    }
    upstream_error(LABEL, reply.status, &reply.body).into()
}

fn with_usage(mut error: AdapterError, usage: Option<Value>) -> AdapterError {
    error.usage = reported_usage(usage).map(Box::new);
    error
}

/// The Images request: the words, the engine and the settings asked, the pictures to edit ahead of them.
fn images_body(engine: &str, prompt: &str, options: &Value, (count, output): (u64, &Output), references: &[ImageReference]) -> Value {
    let mut body = Map::new();
    body.insert("prompt".into(), json!(prompt));
    body.insert("model".into(), json!(engine));
    for key in ["size", "quality"] {
        body.insert(key.into(), options.get(key).filter(|value| truthy(Some(value))).cloned().unwrap_or_else(|| json!("auto")));
    }
    if truthy(options.get("background")) {
        body.insert("background".into(), options["background"].clone());
    }
    if count > 1 {
        body.insert("n".into(), json!(count));
    }
    output.apply(&mut body);
    if references.is_empty() {
        return Value::Object(body);
    }
    let mut edit = Map::new();
    edit.insert("images".into(), references.iter().map(|r| json!({ "image_url": r.data_url() })).collect());
    edit.extend(body);
    Value::Object(edit)
}

/// Every image an Images answer carries, in its order.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn images_answer(body: &str, engine: &str, output: &Output, label: &'static str) -> Result<CodexImage, AdapterError> {
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let usage = engine_usage(json.get("usage").unwrap_or(&Value::Null));
    let encoded: Vec<&str> = json
        .get("data")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|e| e.get("b64_json").and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .collect();
    if encoded.is_empty() {
        return Err(with_usage(media(format!("{label}: returned no image data"), "MEDIA_EMPTY_RESULT", 502), usage));
    }
    let images = encoded.into_iter().map(|b64| decode_base64_media(&Value::String(b64.to_owned()), label)).collect::<Result<Vec<_>, _>>()?;
    let mime = output.mime(json.get("output_format").and_then(Value::as_str)).to_owned();
    Ok(CodexImage { images, mime, revised_prompt: None, actual_model: Some(engine.to_owned()), usage })
}

#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "one images request's whole input")]
async fn via_images_endpoint(
    http: &dyn JsonPost,
    session: &dyn CodexSession,
    auth: &CodexAuth,
    (engine, prompt): (&str, &str),
    options: &Value,
    output: &Output,
    references: &References,
    cancel: &CancellationToken,
) -> Result<Option<CodexImage>, AdapterError> {
    // This branch is its own target: the images endpoint and its model, prepared here and again for the Responses fallback.
    let url = images_url(session, if references.is_empty() { "images/generations" } else { "images/edits" });
    let account = auth.account_id.clone().unwrap_or_default();
    let references = references.prepare(&Target { endpoint: &url, account: &account, model: engine, operation: "images-endpoint" }).await?;
    let body = images_body(engine, prompt, options, (1, output), &references);
    let reply = http.post(&url, &images_headers(session, auth), &body, REQUEST_TIMEOUT, cancel).await.map_err(AdapterError::from_http)?;
    if images_endpoint_unavailable(&reply) {
        return Ok(None);
    }
    if !(200..300).contains(&reply.status) {
        return Err(failed_response(&reply, session, auth, cancel).await);
    }
    images_answer(&reply.body, engine, output, LABEL).map(Some)
}

#[derive(Default)]
struct StreamState {
    final_image: String,
    partial: String,
    revised_prompt: Option<String>,
    actual_model: Option<String>,
    usage: Option<Value>,
}

fn collect_image(event: &Value, state: &mut StreamState) {
    let kind = event.get("type").and_then(Value::as_str);
    let item = event.get("item");
    // Terminal Responses events carry the orchestrator's token usage, and the hosted image tool's
    // own tokens beside it: each is billed at its own model's rates.
    if matches!(kind, Some("response.completed" | "response.failed" | "response.incomplete")) {
        let response = event.get("response");
        let drawn = response.and_then(|r| r.pointer("/tool_usage/image_gen")).and_then(engine_usage).filter(has_reported_usage);
        let chat = response.and_then(|r| r.get("usage")).and_then(responses_usage);
        if drawn.is_some() || chat.is_some() {
            let mut usage = drawn.and_then(|drawn| drawn.as_object().cloned()).unwrap_or_default();
            if let Some(chat) = chat {
                usage.insert("chat".into(), chat);
            }
            state.usage = Some(Value::Object(usage));
        }
        return;
    }
    if kind == Some("response.output_item.done")
        && let Some(item) = item.filter(|i| i.get("type").and_then(Value::as_str) == Some("image_generation_call"))
    {
        if let Some(result) = item.get("result").and_then(Value::as_str).filter(|r| !r.is_empty()) {
            state.final_image = result.to_owned();
        }
        if let Some(model) = item.get("model").and_then(Value::as_str) {
            state.actual_model = Some(model.to_owned());
        }
        if let Some(prompt) = item.get("revised_prompt").and_then(Value::as_str) {
            state.revised_prompt = Some(prompt.to_owned());
        }
        return;
    }
    if kind == Some("response.image_generation_call.partial_image")
        && let Some(partial) = event.get("partial_image_b64").and_then(Value::as_str)
        && partial.encode_utf16().count() > state.partial.encode_utf16().count()
    {
        state.partial = partial.to_owned();
    }
}

/// What a Responses stream produced, and the last failure it reported.
fn read_responses_stream(body: &str) -> (StreamState, Option<Value>) {
    let mut state = StreamState::default();
    let mut failure: Option<Value> = None;
    let mut lines: Vec<&str> = body.split('\n').collect();
    // What follows the last newline is a line still being received: it is never processed.
    lines.pop();
    for line in lines {
        let Some(rest) = line.strip_prefix("data:") else { continue };
        let raw = js_trim(rest);
        if raw.is_empty() || raw == "[DONE]" {
            continue;
        }
        let Ok(event) = serde_json::from_str::<Value>(raw) else { continue };
        if matches!(event.get("type").and_then(Value::as_str), Some("response.failed" | "error")) {
            // A top-level `error` event carries code/type/resets_at on itself.
            let nested = event.get("response").and_then(|r| r.get("error")).filter(|v| truthy(Some(v)));
            let direct = event.get("error").filter(|v| truthy(Some(v)));
            failure = Some(nested.or(direct).cloned().unwrap_or_else(|| event.clone()));
        }
        collect_image(&event, &mut state);
    }
    (state, failure)
}

#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "one hosted-tool request's whole input")]
async fn via_responses(
    http: &dyn JsonPost,
    session: &dyn CodexSession,
    auth: &CodexAuth,
    (engine, model, prompt): (&str, &str, &str),
    options: &Value,
    output: &Output,
    references: &References,
    cancel: &CancellationToken,
) -> Result<CodexImage, AdapterError> {
    let (endpoint, account) = (session.responses_url(), auth.account_id.clone().unwrap_or_default());
    let references = references.prepare(&Target { endpoint: &endpoint, account: &account, model, operation: "responses-image" }).await?;
    // Reference images ride as input_image parts on the user turn: the same shape the chat path
    // uses for pasted images.
    let mut content: Vec<Value> = references.iter().map(|r| json!({ "type": "input_image", "image_url": r.data_url() })).collect();
    content.push(json!({ "type": "input_text", "text": prompt }));
    let mut tool = Map::new();
    tool.insert("type".into(), json!("image_generation"));
    tool.insert("model".into(), json!(engine));
    for key in ["background", "size", "quality"] {
        if truthy(options.get(key)) && options[key] != "auto" {
            tool.insert(key.into(), options[key].clone());
        }
    }
    output.apply(&mut tool);
    let body = json!({
        "model": model,
        "stream": true,
        "store": false,
        "instructions": "You generate images with the image_generation tool. Call the tool once for the user request; do not ask follow-up questions.",
        "input": [{ "type": "message", "role": "user", "content": content }],
        "tools": [Value::Object(tool)],
        // Smaller mainline models may answer with text when left on auto even though they support
        // the hosted tool. Studio always requests an image.
        "tool_choice": { "type": "image_generation" },
    });
    let reply = http.post(&endpoint, &responses_headers(session, auth), &body, REQUEST_TIMEOUT, cancel).await.map_err(AdapterError::from_http)?;
    if !(200..300).contains(&reply.status) {
        return Err(failed_response(&reply, session, auth, cancel).await);
    }
    let (state, failure) = read_responses_stream(&reply.body);
    if let Some(limit) = failure.as_ref().and_then(|f| usage_limit_info(f, &Headers(&reply.headers))) {
        return Err(with_usage(limit_error(&limit, session, auth, cancel).await, state.usage));
    }
    let failure_reason = |fail: &Value| match fail {
        Value::String(text) => text.clone(),
        other => other.get("message").filter(|m| truthy(Some(m))).map(value_to_string).unwrap_or_else(|| "stream failed".to_owned()),
    };
    if state.final_image.is_empty() {
        let reason = failure.as_ref().map(failure_reason);
        // A partial frame is a low-fidelity preview of an unfinished render; it is never saved as
        // the result.
        let error = if state.partial.is_empty() {
            let suffix = reason.map_or_else(String::new, |r| format!(": {r}"));
            media(format!("ChatGPT returned no image data{suffix}"), "MEDIA_EMPTY_RESULT", 502)
        } else {
            let suffix = reason.map_or_else(String::new, |r| format!(" ({r})"));
            media(format!("{LABEL}: generation stopped after a partial preview; no final image was produced{suffix}"), "MEDIA_PARTIAL_ONLY", 502)
        };
        return Err(with_usage(error, state.usage));
    }
    if let Some(fail) = failure {
        let reason = failure_reason(&fail);
        return Err(with_usage(media(format!("{LABEL} failed: {reason}"), "MEDIA_UPSTREAM_FAILED", 502), state.usage));
    }
    let bytes = decode_base64_media(&Value::String(state.final_image.clone()), LABEL)?;
    Ok(CodexImage {
        images: vec![bytes],
        mime: output.mime(None).to_owned(),
        revised_prompt: state.revised_prompt,
        actual_model: state.actual_model,
        usage: state.usage,
    })
}

/// `generateImage({ model, prompt, options, references, signal })`: `engine` draws the image, under the
/// orchestrator `model` when the hosted tool is the route.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
#[allow(clippy::too_many_arguments, reason = "one generation's whole input")]
pub async fn generate_image(
    http: &dyn JsonPost,
    session: &dyn CodexSession,
    (engine, model): (&str, &str),
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
) -> Result<CodexImage, AdapterError> {
    let (count, output) = requested(options, "ChatGPT")?;
    // Both subscription routes draw one image per call: the Codex Images route ignores `n > 1`
    // and the hosted Responses tool accepts none.
    if count > 1 {
        return Err(unsupported("This ChatGPT connection makes one image per generation."));
    }
    let auth = session.auth().await?;
    // Discovery and generation must report the same client version; otherwise a newly discovered
    // model can still be rejected by the Codex version gate.
    session.warm_version().await;
    if let Some(image) = via_images_endpoint(http, session, &auth, (engine, prompt), options, &output, references, cancel).await? {
        return Ok(image);
    }
    via_responses(http, session, &auth, (engine, model, prompt), options, &output, references, cancel).await
}

/// The `openai` lane: `engine` draws on the public Images API under the key.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
pub async fn generate_api_image(
    http: &dyn JsonPost,
    auth: &Auth,
    engine: &str,
    prompt: &str,
    options: &Value,
    references: &References,
    cancel: &CancellationToken,
) -> Result<CodexImage, AdapterError> {
    let (count, output) = requested(options, "OpenAI")?;
    let url = format!("{}/{}", auth.base_url, if references.is_empty() { "images/generations" } else { "images/edits" });
    let account = account_of(auth);
    let references = references.prepare(&Target { endpoint: &url, account: &account, model: engine, operation: "images-endpoint" }).await?;
    let body = images_body(engine, prompt, options, (count, &output), &references);
    let headers = [("Authorization".to_owned(), format!("Bearer {}", auth.token)), ("Content-Type".to_owned(), "application/json".to_owned())];
    let reply = http.post(&url, &headers, &body, REQUEST_TIMEOUT, cancel).await.map_err(AdapterError::from_http)?;
    if !(200..300).contains(&reply.status) {
        return Err(upstream_error(API_LABEL, reply.status, &reply.body).into());
    }
    images_answer(&reply.body, engine, &output, API_LABEL)
}

fn unsupported(message: &str) -> AdapterError {
    LaneError { message: message.to_owned(), code: "MEDIA_OPTION_UNSUPPORTED", status: 400 }.into()
}

/// How many images and what output a request asks of the engines `who` runs; a setting they cannot
/// honour is refused before any request.
#[allow(clippy::result_large_err, reason = "preserve the canonical media AdapterError payload and existing caller/error contract without API boxing")]
fn requested(options: &Value, who: &str) -> Result<(u64, Output), AdapterError> {
    if ["resolution", "aspectRatio"].iter().any(|key| truthy(options.get(*key)) && options[*key] != "auto") {
        return Err(unsupported(&format!("{who} takes an output size, not an aspect ratio or a resolution.")));
    }
    if truthy(options.get("background")) && !matches!(options["background"].as_str(), Some("transparent" | "opaque" | "auto")) {
        return Err(unsupported("background must be transparent, opaque or auto."));
    }
    let count = match options.get("count").filter(|value| !value.is_null()) {
        None => 1,
        Some(value) => value.as_u64().filter(|count| *count >= 1).ok_or_else(|| unsupported("count must be a whole number of images, at least 1."))?,
    };
    let format = match options.get("format").and_then(Value::as_str).filter(|format| !format.is_empty()) {
        None => None,
        Some(asked) => {
            Some(FORMATS.iter().map(|(name, _)| *name).find(|name| *name == asked).ok_or_else(|| unsupported("format must be png, jpeg, webp or gif."))?)
        }
    };
    let frames = match options.get("frames").filter(|value| !value.is_null()) {
        None => None,
        Some(_) if format != Some("gif") => return Err(unsupported("Frames are counted for a GIF only.")),
        Some(value) => Some(value.as_u64().filter(|frames| GIF_FRAMES.contains(frames)).ok_or_else(|| unsupported("A GIF holds 2 to 16 frames."))?),
    };
    Ok((count, Output { format, frames }))
}

fn exhausted_reset_at(rate_limit: &Value) -> Option<i64> {
    if !truthy(Some(rate_limit)) || !(rate_limit.is_object() || rate_limit.is_array()) {
        return None;
    }
    let windows: Vec<&Value> =
        ["primary_window", "secondary_window"].iter().filter_map(|key| rate_limit.get(*key)).filter(|w| to_number_of(w.get("reset_at")) > 0.0).collect();
    let full: Vec<&Value> = windows.iter().copied().filter(|w| to_number_of(w.get("used_percent")) >= 100.0).collect();
    let candidates = if !full.is_empty() {
        full
    } else if truthy(rate_limit.get("limit_reached")) {
        windows
    } else {
        Vec::new()
    };
    candidates.iter().map(|w| to_number_of(w.get("reset_at")).trunc() as i64).max()
}

/// Reset time (epoch seconds) of the exhausted limit in a usage summary. The limit named
/// `limit_id` wins; an image limit is next; the account's main window is last.
pub fn limit_reset_from_usage(payload: &Value, limit_id: &str) -> Option<i64> {
    let extra: &[Value] = payload.get("additional_rate_limits").and_then(Value::as_array).map_or(&[], Vec::as_slice);
    let id = limit_id.to_lowercase();
    let names = |entry: &Value| -> Vec<String> {
        ["metered_feature", "limit_name"]
            .iter()
            .map(|key| entry.get(*key).filter(|v| truthy(Some(v))).map(value_to_string).unwrap_or_default().to_lowercase())
            .collect()
    };
    let named = (!id.is_empty())
        .then(|| extra.iter().find(|entry| names(entry).contains(&id)))
        .flatten()
        .or_else(|| extra.iter().find(|entry| names(entry).iter().any(|n| n.contains("image"))));
    exhausted_reset_at(match named {
        Some(entry) => entry.get("rate_limit").unwrap_or(&Value::Null),
        None => payload.get("rate_limit").unwrap_or(&Value::Null),
    })
}

/// Looks the reset time up for the signed-in account. A failed lookup yields `None`: the caller
/// still reports the limit, just without a time.
pub async fn chatgpt_limit_reset_at(http: &dyn JsonPost, user_agent: &str, auth: &CodexAuth, limit_id: &str, cancel: &CancellationToken) -> Option<i64> {
    let mut headers = vec![("Authorization".to_owned(), format!("Bearer {}", auth.access_token)), ("User-Agent".to_owned(), user_agent.to_owned())];
    if let Some(account) = auth.account_id.as_ref().filter(|a| !a.is_empty()) {
        headers.push(("ChatGPT-Account-Id".to_owned(), account.clone()));
    }
    let reply = http.get(CHATGPT_USAGE_URL, &headers, LOOKUP_TIMEOUT, cancel).await.ok()?;
    if !(200..300).contains(&reply.status) {
        return None;
    }
    let payload: Value = serde_json::from_str(&reply.body).ok()?;
    limit_reset_from_usage(&payload, limit_id)
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::Mutex;

    use base64::Engine as _;

    use super::*;
    use crate::media::adapter_http::BytesReply;
    use crate::media::catalog_fetch::HttpFailure;

    struct StubHttp(Mutex<VecDeque<PostReply>>);

    #[async_trait]
    impl JsonPost for StubHttp {
        async fn post(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            Ok(self.0.lock().unwrap().pop_front().expect("post reply"))
        }
        async fn post_for_bytes(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
            unreachable!()
        }
        async fn get(&self, _: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!()
        }
    }

    struct StubSession;

    #[async_trait]
    impl CodexSession for StubSession {
        async fn auth(&self) -> Result<CodexAuth, AdapterError> {
            Ok(CodexAuth { access_token: "tok".into(), account_id: Some("acct".into()) })
        }
        async fn warm_version(&self) {}
        fn user_agent(&self) -> String {
            "ua".into()
        }
        fn version_header(&self) -> String {
            "1".into()
        }
        fn originator(&self) -> String {
            "orig".into()
        }
        fn responses_url(&self) -> String {
            "https://chatgpt.com/backend-api/codex/responses".into()
        }
        fn request_id(&self) -> String {
            "req".into()
        }
        async fn lookup_reset(&self, _: &CodexAuth, _: &str, _: &CancellationToken) -> Option<i64> {
            None
        }
    }

    fn sse(event: Value) -> String {
        format!("data: {event}\n")
    }

    #[tokio::test]
    async fn stream_failure_or_error_fails_even_after_an_image_item_arrived() {
        let img = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\n");
        let item = sse(json!({"type": "response.output_item.done", "item": {"type": "image_generation_call", "result": img}}));
        for (terminal, expected_msg) in [
            (
                sse(json!({"type": "response.failed", "response": {"error": {"message": "policy violation"}, "usage": {"input_tokens": 5}}})),
                "ChatGPT image failed: policy violation",
            ),
            (sse(json!({"type": "error", "error": {"message": "stream aborted"}})), "ChatGPT image failed: stream aborted"),
        ] {
            let stream = format!("{item}{terminal}data: [DONE]\n");
            let http = StubHttp(Mutex::new(VecDeque::from([
                PostReply { status: 404, headers: Vec::new(), body: String::new() },
                PostReply { status: 200, headers: Vec::new(), body: stream },
            ])));
            let error =
                generate_image(&http, &StubSession, ("gpt-image-2", "gpt-5"), "a lamp", &json!({}), &References::new(Vec::new(), 0), &CancellationToken::new())
                    .await
                    .unwrap_err();
            assert_eq!(error.message, expected_msg);
            assert_eq!(error.code.as_deref(), Some("MEDIA_UPSTREAM_FAILED"));
        }
    }
}
