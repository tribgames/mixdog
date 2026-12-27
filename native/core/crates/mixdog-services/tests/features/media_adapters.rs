//! The media provider adapters against a scripted upstream: the request each one sends, how it reads each answer and each
//! failure, and what it hands back.

use mixdog_services::media::gemini_audio;
use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_services::media::adapter_http::{BytesReply, JsonPost, PostReply};
use mixdog_services::media::antigravity_image::{self, AntigravityAuth, AntigravitySession, StreamParts, antigravity_image_parts};
use mixdog_services::media::catalog_fetch::{Auth, HttpFailure};
use mixdog_services::media::codex_image::{self, CodexAuth, CodexSession};
use mixdog_services::media::download::{AdapterError, Limits, PublicFetch, PublicResponse, download_gemini_media, download_public_media};
use mixdog_services::media::gateway_video;
use mixdog_services::media::gemini_image::{self, gemini_image_request_body};
use mixdog_services::media::gemini_video;
use mixdog_services::media::image_api;
use mixdog_services::media::jobs::MediaClip;
use mixdog_services::media::references::{Reference, References};
use mixdog_services::media::upstream::{gemini_media_download_url, upstream_error};
use mixdog_services::media::xai::{self, Pacer};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

// ---- the scripted upstream ----

#[derive(Clone, Debug)]
struct Sent {
    method: &'static str,
    url: String,
    headers: Vec<(String, String)>,
    body: Value,
    timeout: Duration,
}

#[derive(Default)]
struct Http {
    replies: Mutex<VecDeque<Result<PostReply, HttpFailure>>>,
    sent: Mutex<Vec<Sent>>,
}

impl Http {
    fn with(replies: Vec<Result<PostReply, HttpFailure>>) -> Self {
        Self { replies: Mutex::new(replies.into()), sent: Mutex::default() }
    }
    fn sent(&self) -> Vec<Sent> {
        self.sent.lock().unwrap().clone()
    }
    fn next(&self, sent: Sent) -> Result<PostReply, HttpFailure> {
        self.sent.lock().unwrap().push(sent);
        self.replies.lock().unwrap().pop_front().expect("the adapter asked for more than the script holds")
    }
}

#[async_trait]
impl JsonPost for Http {
    async fn post(&self, url: &str, headers: &[(String, String)], body: &Value, timeout: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.next(Sent { method: "POST", url: url.to_owned(), headers: headers.to_vec(), body: body.clone(), timeout })
    }
    async fn get(&self, url: &str, headers: &[(String, String)], timeout: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.next(Sent { method: "GET", url: url.to_owned(), headers: headers.to_vec(), body: Value::Null, timeout })
    }
    async fn post_for_bytes(
        &self,
        url: &str,
        headers: &[(String, String)],
        body: &Value,
        timeout: Duration,
        _: &CancellationToken,
    ) -> Result<BytesReply, HttpFailure> {
        let reply = self.next(Sent { method: "POST", url: url.to_owned(), headers: headers.to_vec(), body: body.clone(), timeout })?;
        Ok(BytesReply { status: reply.status, headers: reply.headers, body: reply.body.into_bytes() })
    }
}

fn answer(status: u16, body: impl ToString) -> Result<PostReply, HttpFailure> {
    Ok(PostReply { status, headers: Vec::new(), body: body.to_string() })
}

fn answer_with(status: u16, headers: &[(&str, &str)], body: &str) -> Result<PostReply, HttpFailure> {
    Ok(PostReply { status, headers: headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), body: body.to_owned() })
}

fn no_answer(message: &str, timed_out: bool) -> Result<PostReply, HttpFailure> {
    Err(HttpFailure::new(message, timed_out))
}

struct Piece {
    status: u16,
    headers: Vec<(String, String)>,
    chunks: VecDeque<Vec<u8>>,
    body: bool,
}

#[async_trait]
impl PublicResponse for Piece {
    fn status(&self) -> u16 {
        self.status
    }
    fn header(&self, name: &str) -> Option<String> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.clone())
    }
    fn has_body(&self) -> bool {
        self.body
    }
    async fn chunk(&mut self) -> Result<Option<Vec<u8>>, AdapterError> {
        Ok(self.chunks.pop_front())
    }
}

#[derive(Default)]
struct Public {
    /// url -> (status, headers, chunks); a url without an entry is refused as a private address.
    routes: Mutex<HashMap<String, (u16, Vec<(String, String)>, Vec<Vec<u8>>)>>,
    asked: Mutex<Vec<(String, Vec<(String, String)>)>>,
}

impl Public {
    fn serve(&self, url: &str, status: u16, headers: &[(&str, &str)], chunks: Vec<Vec<u8>>) {
        self.routes.lock().unwrap().insert(url.to_owned(), (status, headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect(), chunks));
    }
    fn asked(&self) -> Vec<String> {
        self.asked.lock().unwrap().iter().map(|(url, _)| url.clone()).collect()
    }
}

#[async_trait]
impl PublicFetch for Public {
    async fn get(&self, url: &str, headers: &[(String, String)], _: &CancellationToken) -> Result<Box<dyn PublicResponse>, AdapterError> {
        self.asked.lock().unwrap().push((url.to_owned(), headers.to_vec()));
        match self.routes.lock().unwrap().get(url) {
            Some((status, headers, chunks)) => Ok(Box::new(Piece { status: *status, headers: headers.clone(), chunks: chunks.clone().into(), body: true })),
            None => Err(AdapterError::plain(format!("Blocked request to private address: {url}"))),
        }
    }
}

/// A clock that moves only when the adapter waits: `step` ms per wait.
struct Wait {
    now: AtomicI64,
    step: i64,
    waits: Mutex<Vec<u64>>,
}

impl Wait {
    fn new(step: i64) -> Self {
        Self { now: AtomicI64::new(0), step, waits: Mutex::default() }
    }
    fn waits(&self) -> Vec<u64> {
        self.waits.lock().unwrap().clone()
    }
}

#[async_trait]
impl Pacer for Wait {
    fn now(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }
    async fn sleep(&self, ms: u64) {
        self.waits.lock().unwrap().push(ms);
        self.now.fetch_add(self.step, Ordering::SeqCst);
    }
}

fn png() -> Vec<u8> {
    let mut bytes = vec![0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    bytes.extend([1, 2, 3, 4]);
    bytes
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn reference(data: &str) -> Reference {
    Reference::base64(data)
}

/// A job's references, judged by the double supply, for a model that takes `max`.
fn list_max(items: Vec<Reference>, max: usize) -> References {
    mixdog_core_api::mock::install_mock_image_supply();
    References::new(items, max)
}

fn list(items: Vec<Reference>) -> References {
    list_max(items, 7)
}

fn none() -> References {
    list(Vec::new())
}

fn cancel() -> CancellationToken {
    CancellationToken::new()
}

fn failure_of(error: &AdapterError) -> (&str, Option<&str>, Option<u16>) {
    (error.message.as_str(), error.code.as_deref(), error.status)
}

fn header<'a>(sent: &'a Sent, name: &str) -> Option<&'a str> {
    sent.headers.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

const NOP: &(dyn Fn(f64) + Send + Sync) = &|_| {};

// ---- the Image API lane (OpenRouter, NanoGPT) ----

fn gateway() -> Auth {
    Auth { token: "tok".into(), base_url: "https://gw.example/v1".into(), ..Auth::default() }
}

async fn image_api(http: &Http, public: &Public, lane: &str, options: Value, refs: &References) -> Result<image_api::GeneratedImage, AdapterError> {
    image_api::generate_image(http, public, &gateway(), lane, "m", "a cat", &options, refs, &cancel()).await
}

#[tokio::test]
async fn the_image_api_request_names_the_model_the_trimmed_options_and_the_references() {
    let http = Http::with(vec![answer(
        200,
        json!({"data": [{"b64_json": b64(&png()), "revised_prompt": "a better cat"}], "usage": {"prompt_tokens": 7, "completion_tokens": 3}}),
    )]);
    let refs = list(vec![reference("AAAA"), reference("data:image/jpeg;base64,/9j/AA==")]);
    let image = image_api(
        &http,
        &Public::default(),
        "openrouter",
        json!({"aspectRatio": " 16:9 ", "resolution": "2K", "quality": "", "background": null, "other": "x"}),
        &refs,
    )
    .await
    .unwrap();
    let sent = http.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].method, sent[0].url.as_str(), sent[0].timeout), ("POST", "https://gw.example/v1/images", Duration::from_secs(180)));
    assert_eq!(sent[0].headers, vec![("Content-Type".to_owned(), "application/json".to_owned()), ("Authorization".to_owned(), "Bearer tok".to_owned())]);
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"model":"m","prompt":"a cat","n":1,"aspect_ratio":"16:9","resolution":"2K","input_references":[{"type":"image_url","image_url":{"url":"data:image/png;base64,AAAA"}},{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,/9j/AA=="}}]}"#
    );
    assert_eq!((image.bytes, image.mime.as_str(), image.revised_prompt.as_deref()), (png(), "image/png", Some("a better cat")));
    assert_eq!(image.usage, Some(json!({"inputTokens": 7, "outputTokens": 3})));
}

#[tokio::test]
async fn a_gateway_answer_that_is_an_address_is_fetched_from_the_public_internet() {
    let http = Http::with(vec![answer(200, json!({"data": [{"url": "https://cdn.example/x.png"}]}))]);
    let public = Public::default();
    public.serve("https://cdn.example/x.png", 200, &[], vec![png()]);
    let image = image_api(&http, &public, "nano-gpt", json!({}), &none()).await.unwrap();
    assert_eq!(image.bytes, png());
    assert_eq!(public.asked(), vec!["https://cdn.example/x.png"]);
    // A private address is refused by the public fetch and the refusal is the failure.
    let http = Http::with(vec![answer(200, json!({"data": [{"url": "http://10.0.0.5/x.png"}]}))]);
    let error = image_api(&http, &public, "nano-gpt", json!({}), &none()).await.unwrap_err();
    assert_eq!(error.message, "Blocked request to private address: http://10.0.0.5/x.png");
}

#[tokio::test]
async fn an_image_api_answer_without_a_usable_image_is_an_error_that_keeps_billable_usage() {
    let empty = Http::with(vec![answer(200, json!({"data": [{}], "usage": {"cost": 0.04}}))]);
    let error = image_api(&empty, &Public::default(), "openrouter", json!({}), &none()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("OpenRouter image returned no image data", Some("MEDIA_EMPTY_RESULT"), Some(502)));
    assert_eq!(error.usage, Some(Box::new(json!({"costUsd": 0.04}))), "what the provider billed is kept");
    let gif = Http::with(vec![answer(200, json!({"data": [{"b64_json": b64(b"GIF89a....")}]}))]);
    let error = image_api(&gif, &Public::default(), "nano-gpt", json!({}), &none()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("NanoGPT image returned an unsupported image format", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
    assert_eq!(error.usage, None);
}

// ---- the gateway video lanes (OpenRouter, NanoGPT) ----

#[tokio::test]
async fn an_openrouter_video_sends_the_models_own_settings_and_frames_and_is_read_with_its_bearer() {
    let http = Http::with(vec![
        answer(202, json!({"id": "job 1", "polling_url": "https://elsewhere.example/poll", "status": "pending"})),
        answer(200, json!({"status": "in_progress"})),
        answer(200, json!({"status": "completed", "usage": {"cost": 0.8}})),
    ]);
    let public = Public::default();
    public.serve("https://gw.example/v1/videos/job%201/content?index=0", 200, &[], vec![b"mp4".to_vec()]);
    let pacer = Wait::new(4_000);
    let controls = json!({"aspectRatio": ["auto", "16:9"], "resolution": ["auto", "720p"], "durations": [4, 6, 8], "maxReferences": 2, "audio": ["on", "off"]});
    let options = json!({"aspectRatio": "auto", "resolution": "720p", "duration": 6, "audio": "off", "quality": "high"});
    let frames = list(vec![reference("AAAA"), reference("BBBB")]);
    let video = gateway_video::generate_video(
        &http,
        &public,
        &pacer,
        &gateway(),
        "openrouter",
        ("google/veo-3.1", &controls),
        "a wave",
        &options,
        &frames,
        &cancel(),
        NOP,
    )
    .await
    .unwrap();
    assert_eq!((video.bytes.as_slice(), video.mime, video.duration_seconds.clone()), (&b"mp4"[..], "video/mp4", json!(6)));
    assert_eq!(video.usage, json!({"costUsd": 0.8, "seconds": 6, "resolution": "720p"}));
    assert_eq!(pacer.waits(), vec![4_000, 4_000]);
    let sent = http.sent();
    assert_eq!((sent[0].method, sent[0].url.as_str(), header(&sent[0], "Authorization")), ("POST", "https://gw.example/v1/videos", Some("Bearer tok")));
    assert_eq!(
        sent[0].body,
        json!({
            "model": "google/veo-3.1", "prompt": "a wave", "duration": 6, "resolution": "720p", "generate_audio": false,
            "frame_images": [
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,AAAA"}, "frame_type": "first_frame"},
                {"type": "image_url", "image_url": {"url": "data:image/png;base64,BBBB"}, "frame_type": "last_frame"}
            ]
        }),
        "Auto and a setting the model does not name are left out"
    );
    assert_eq!(
        (sent[1].method, sent[1].url.as_str()),
        ("GET", "https://gw.example/v1/videos/job%201"),
        "the job is followed at the gateway, wherever its answer points"
    );
    let asked = public.asked.lock().unwrap().clone();
    assert_eq!(asked, vec![("https://gw.example/v1/videos/job%201/content?index=0".to_owned(), vec![("Authorization".to_owned(), "Bearer tok".to_owned())])]);

    let expired = Http::with(vec![answer(202, json!({"id": "j"})), answer(200, json!({"status": "expired", "error": {"message": "took too long"}}))]);
    let error = gateway_video::generate_video(
        &expired,
        &public,
        &Wait::new(1),
        &gateway(),
        "openrouter",
        ("m", &json!({})),
        "a wave",
        &json!({}),
        &none(),
        &cancel(),
        NOP,
    )
    .await
    .unwrap_err();
    assert_eq!(failure_of(&error), ("OpenRouter video expired: took too long", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
}

#[tokio::test]
async fn a_nanogpt_video_is_followed_under_its_run_id_and_fetched_from_where_it_was_stored() {
    let http = Http::with(vec![
        answer(200, json!({"runId": "vid_1", "status": "pending", "paymentSource": "USD", "cost": 0.3})),
        answer(200, json!({"data": {"status": "IN_PROGRESS", "progress": 40}})),
        answer(200, json!({"data": {"status": "COMPLETED", "output": {"video": {"url": "https://cdn.example/v.mp4"}}, "cost": 0.35}})),
    ]);
    let public = Public::default();
    public.serve("https://cdn.example/v.mp4", 200, &[], vec![b"mp4".to_vec()]);
    let seen = Mutex::new(Vec::new());
    let progress = |p: f64| seen.lock().unwrap().push(p);
    let controls = json!({"durations": [5, 10], "maxReferences": 1, "audio": ["on", "off"]});
    let options = json!({"duration": 10, "audio": "on", "aspectRatio": "16:9"});
    let first = list(vec![reference("AAAA")]);
    let video = gateway_video::generate_video(
        &http,
        &public,
        &Wait::new(4_000),
        &gateway(),
        "nano-gpt",
        ("veo3", &controls),
        "a wave",
        &options,
        &first,
        &cancel(),
        &progress,
    )
    .await
    .unwrap();
    assert_eq!((video.bytes.as_slice(), video.usage.clone()), (&b"mp4"[..], json!({"costUsd": 0.35, "seconds": 10})));
    assert_eq!(*seen.lock().unwrap(), vec![40.0]);
    let sent = http.sent();
    assert_eq!((sent[0].url.as_str(), header(&sent[0], "x-api-key")), ("https://gw.example/generate-video", Some("tok")));
    assert_eq!(
        sent[0].body,
        json!({"model": "veo3", "prompt": "a wave", "duration": "10", "generateAudio": true, "imageDataUrl": "data:image/png;base64,AAAA"}),
        "the length is a string, and a shape the model does not name is left out"
    );
    assert_eq!(sent[1].url, "https://gw.example/video/status?requestId=vid_1");
    assert_eq!(public.asked(), ["https://cdn.example/v.mp4"]);

    // The run may be reported on the reply itself; a failure is told in the words meant for people, and a
    // cost paid in another currency is no cost in USD.
    let failed = Http::with(vec![
        answer(200, json!({"id": "vid_2", "paymentSource": "XNO"})),
        answer(200, json!({"status": "failed", "error": "policy", "userFriendlyError": "Content flagged.", "cost": 1})),
    ]);
    let error = gateway_video::generate_video(
        &failed,
        &public,
        &Wait::new(1),
        &gateway(),
        "nano-gpt",
        ("veo3", &controls),
        "a wave",
        &json!({}),
        &none(),
        &cancel(),
        NOP,
    )
    .await
    .unwrap_err();
    assert_eq!(failure_of(&error), ("NanoGPT video failed: Content flagged.", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
    assert_eq!(error.usage, None);
}

/// A read that fails in passing says nothing of the paid job: it is read again, the submission is sent once.
fn unread() -> Vec<Result<PostReply, HttpFailure>> {
    vec![
        Err(HttpFailure::with_code("HTTP/2 connection closed locally (GOAWAY)", "MEDIA_H2_GOAWAY", false)),
        no_answer("poll timed out", true),
        answer(503, "busy"),
        answer_with(429, &[("Retry-After", "7")], "slow down"),
    ]
}

/// The waits before those reads and the one that answers: twice the last after each failure, and what the last one asked for.
const WAITS_AFTER_UNREAD: [u64; 5] = [4_000, 8_000, 16_000, 32_000, 7_000];

fn after_unread(start: Value, done: Value) -> Http {
    let mut replies = vec![answer(200, start)];
    replies.extend(unread());
    replies.push(answer(200, done));
    Http::with(replies)
}

fn methods(http: &Http) -> Vec<&'static str> {
    http.sent().iter().map(|sent| sent.method).collect()
}

const ONE_START_FIVE_READS: [&str; 6] = ["POST", "GET", "GET", "GET", "GET", "GET"];

#[tokio::test]
async fn a_gateway_video_survives_status_reads_that_fail_in_passing() {
    let public = Public::default();
    public.serve("https://gw.example/v1/videos/j1/content?index=0", 200, &[], vec![b"v".to_vec()]);
    public.serve("https://cdn.example/n.mp4", 200, &[], vec![b"v".to_vec()]);
    for (lane, start, done) in [
        ("openrouter", json!({"id": "j1"}), json!({"status": "completed"})),
        ("nano-gpt", json!({"runId": "r1"}), json!({"data": {"status": "COMPLETED", "output": {"video": {"url": "https://cdn.example/n.mp4"}}}})),
    ] {
        let (http, pacer) = (after_unread(start, done), Wait::new(1));
        let made = gateway_video::generate_video(&http, &public, &pacer, &gateway(), lane, ("m", &json!({})), "a wave", &json!({}), &none(), &cancel(), NOP)
            .await
            .unwrap();
        assert_eq!((made.bytes.as_slice(), methods(&http).as_slice()), (&b"v"[..], &ONE_START_FIVE_READS[..]), "{lane}");
        assert_eq!(pacer.waits(), WAITS_AFTER_UNREAD, "{lane}");
    }
}

/// A person's cancel ends the wait itself, not only the read after it.
#[tokio::test]
async fn a_cancelled_video_wait_ends_without_the_rest_of_the_interval() {
    /// Its first wait is cancelled as it begins, and none ever ends.
    struct Cancelled(CancellationToken);
    #[async_trait]
    impl Pacer for Cancelled {
        fn now(&self) -> i64 {
            0
        }
        async fn sleep(&self, _: u64) {
            self.0.cancel();
            std::future::pending::<()>().await;
        }
    }
    let http = Http::with(vec![answer(200, json!({"id": "j1"}))]);
    let (public, token, controls) = (Public::default(), cancel(), json!({}));
    let (pacer, lane, reference, none) = (Cancelled(token.clone()), gateway(), json!({}), none());
    let made = gateway_video::generate_video(&http, &public, &pacer, &lane, "openrouter", ("m", &controls), "p", &reference, &none, &token, NOP);
    let error = mixdog_rt::time::timeout(Duration::from_secs(10), made).await.expect("the cancel ends the wait").unwrap_err();
    assert_eq!((failure_of(&error), http.sent().len()), (("canceled", Some("MEDIA_CANCELED"), Some(499)), 1));
}

/// Only a failure that may pass is read again; any other ends the wait at once and names the paid job.
#[tokio::test]
async fn a_video_wait_ended_by_a_failed_read_keeps_the_jobs_id() {
    let tls = || Err(HttpFailure::with_code("TLS certificate error (expired)", "MEDIA_TLS_ERROR", false));
    let missing = upstream_error("OpenRouter video poll", 501, "no").message;
    for (reply, expected) in [(answer(501, "no"), format!("{missing} (job j1)")), (tls(), "TLS certificate error (expired) (job j1)".to_owned())] {
        let http = Http::with(vec![answer(200, json!({"id": "j1"})), reply]);
        let (public, pacer, controls) = (Public::default(), Wait::new(1), json!({}));
        let error = gateway_video::generate_video(&http, &public, &pacer, &gateway(), "openrouter", ("m", &controls), "p", &json!({}), &none(), &cancel(), NOP)
            .await
            .unwrap_err();
        assert_eq!((error.message, http.sent().len()), (expected, 2));
    }
}

#[tokio::test]
async fn an_xai_video_survives_status_reads_that_fail_in_passing() {
    let public = Public::default();
    public.serve("https://cdn.example/v.mp4", 200, &[], vec![b"v".to_vec()]);
    let http = after_unread(json!({"request_id": "r"}), json!({"status": "done", "video": {"url": "https://cdn.example/v.mp4"}}));
    let pacer = Wait::new(1);
    let made = video(&http, &public, &pacer, json!({}), &none(), &cancel(), NOP).await.unwrap();
    assert_eq!((made.bytes.as_slice(), methods(&http).as_slice()), (&b"v"[..], &ONE_START_FIVE_READS[..]));
    assert_eq!(pacer.waits(), WAITS_AFTER_UNREAD);

    // A wait nobody asked for grows to a minute.
    let mut replies = vec![answer(200, json!({"request_id": "r"}))];
    replies.extend((0..5).map(|_| answer(502, "boom")));
    replies.push(answer(200, json!({"status": "failed"})));
    let (http, pacer) = (Http::with(replies), Wait::new(1));
    video(&http, &public, &pacer, json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(pacer.waits(), [4_000, 8_000, 16_000, 32_000, 60_000, 60_000]);

    // The deadline stands: reads that never succeed end with it, and a wait that would pass it is not begun.
    let mut replies = vec![answer(200, json!({"request_id": "r"}))];
    replies.extend((0..3).map(|_| answer(500, "boom")));
    let http = Http::with(replies);
    let error = video(&http, &public, &Wait::new(400_000), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("xAI video poll budget exceeded (job r)", Some("MEDIA_TIMEOUT"), Some(504)));
    let http = Http::with(vec![answer(200, json!({"request_id": "r"})), answer_with(503, &[("Retry-After", "3600")], "later")]);
    let pacer = Wait::new(1);
    let error = video(&http, &public, &pacer, json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!((error.message.as_str(), pacer.waits()), ("xAI video poll budget exceeded (job r)", vec![4_000]));
}

#[tokio::test]
async fn a_veo_video_survives_status_reads_that_fail_in_passing() {
    let public = Public::default();
    public.serve(&gemini_media_download_url(&json!(VEO_URI)).unwrap(), 200, &[], vec![b"v".to_vec()]);
    let mut replies = vec![answer(200, json!({"name": "op"}))];
    replies.extend(unread());
    replies.push(veo_done(VEO_URI));
    let http = Http::with(replies);
    let made = gemini_video::generate_video(&http, &public, &Wait::new(1), "gk", "veo-3", "p", &json!({}), &none(), &[], &cancel(), NOP).await.unwrap();
    assert_eq!((made.bytes.as_slice(), methods(&http).as_slice()), (&b"v"[..], &ONE_START_FIVE_READS[..]));
}

// ---- xAI Imagine ----

fn xai_auth() -> Auth {
    Auth { token: "xk".into(), base_url: "https://api.x.ai/v1".into(), ..Auth::default() }
}

#[tokio::test]
async fn an_xai_image_goes_to_generations_or_to_edits_by_whether_there_are_references() {
    let reply = || {
        answer(200, json!({"data": [{"b64_json": b64(&png()), "mime_type": "image/webp", "revised_prompt": "r"}], "usage": {"cost_in_usd_ticks": 500_000_000}}))
    };
    let http = Http::with(vec![reply(), reply(), reply()]);
    let options = json!({"aspectRatio": "3:2", "resolution": "2K"});
    let image = xai::generate_image(&http, &xai_auth(), "grok-img", "a dog", &options, &none(), &cancel()).await.unwrap().remove(0);
    assert_eq!(
        (image.bytes, image.mime.as_str(), image.revised_prompt.as_deref(), image.usage),
        (png(), "image/webp", Some("r"), Some(json!({"costUsd": 0.05})))
    );
    xai::generate_image(
        &http,
        &xai_auth(),
        "grok-img",
        "a dog",
        &json!({"aspectRatio": "auto", "resolution": "4k"}),
        &list(vec![reference("AAAA")]),
        &cancel(),
    )
    .await
    .unwrap();
    xai::generate_image(&http, &xai_auth(), "grok-img", "a dog", &json!({}), &list(vec![reference("AAAA"), reference("BBBB")]), &cancel()).await.unwrap();
    let sent = http.sent();
    assert_eq!(sent[0].url, "https://api.x.ai/v1/images/generations");
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"model":"grok-img","prompt":"a dog","n":1,"response_format":"b64_json","aspect_ratio":"3:2","resolution":"2k"}"#
    );
    assert_eq!(sent[0].timeout, Duration::from_secs(180));
    assert_eq!(header(&sent[0], "Authorization"), Some("Bearer xk"));
    assert_eq!(sent[1].url, "https://api.x.ai/v1/images/edits");
    assert_eq!(
        mixdog_js::json_stringify(&sent[1].body),
        r#"{"model":"grok-img","prompt":"a dog","n":1,"response_format":"b64_json","image":{"type":"image_url","url":"data:image/png;base64,AAAA"}}"#,
        "auto aspect and an unlisted resolution are not sent; one reference edits it"
    );
    assert_eq!(sent[2].body["images"].as_array().map(Vec::len), Some(2), "several references composite");
    assert!(sent[2].body.get("image").is_none());
}

#[tokio::test]
async fn an_xai_image_count_is_asked_for_once_and_every_image_is_kept() {
    let http = Http::with(vec![answer(
        200,
        json!({"data": [{"b64_json": b64(&png())}, {"b64_json": b64(&[0xff, 0xd8, 0xff, 1]), "mime_type": "image/jpeg"}], "usage": {"cost_in_usd_ticks": 500_000_000}}),
    )]);
    let images = xai::generate_image(&http, &xai_auth(), "grok-img", "a dog", &json!({"count": 2}), &none(), &cancel()).await.unwrap();
    assert_eq!(http.sent()[0].body["n"], 2);
    assert_eq!(images.iter().map(|image| image.mime.as_str()).collect::<Vec<_>>(), ["image/png", "image/jpeg"]);
    assert_eq!((images[0].usage.clone(), images[1].usage.clone()), (Some(json!({"costUsd": 0.05})), None), "the request's cost is billed once");
}

async fn video(
    http: &Http,
    public: &Public,
    pacer: &Wait,
    options: Value,
    refs: &References,
    cancel: &CancellationToken,
    progress: &(dyn Fn(f64) + Send + Sync),
) -> Result<xai::GeneratedVideo, AdapterError> {
    xai::generate_video(http, public, pacer, &xai_auth(), ("grok-vid", &Value::Null), "a wave", &options, refs, cancel, progress).await
}

#[tokio::test]
async fn an_xai_video_is_submitted_polled_every_four_seconds_and_downloaded_when_done() {
    let http = Http::with(vec![
        answer(200, json!({"request_id": "req1"})),
        answer(202, json!({"status": "pending", "progress": 0.4})),
        answer(200, json!({"status": "done", "video": {"url": "https://cdn.example/v.mp4", "duration": 6}, "usage": {"cost_in_usd_ticks": 500_000_000}})),
    ]);
    let public = Public::default();
    public.serve("https://cdn.example/v.mp4", 200, &[], vec![b"mp4".to_vec()]);
    let pacer = Wait::new(4_000);
    let seen = Mutex::new(Vec::new());
    let progress = |p: f64| seen.lock().unwrap().push(p);
    let video =
        video(&http, &public, &pacer, json!({"duration": 99, "resolution": "720p", "aspectRatio": "9:16"}), &none(), &cancel(), &progress).await.unwrap();
    assert_eq!((video.bytes.as_slice(), video.mime, video.duration_seconds), (&b"mp4"[..], "video/mp4", json!(6)));
    assert_eq!(video.usage, json!({"costUsd": 0.05, "seconds": 6, "resolution": "720p"}));
    assert_eq!(pacer.waits(), vec![4_000, 4_000]);
    assert_eq!(*seen.lock().unwrap(), vec![0.4]);
    let sent = http.sent();
    assert_eq!((sent[0].method, sent[0].url.as_str(), sent[0].timeout), ("POST", "https://api.x.ai/v1/videos/generations", Duration::from_secs(60)));
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"model":"grok-vid","prompt":"a wave","duration":15,"resolution":"720p","aspect_ratio":"9:16"}"#,
        "a longer clip is capped at 15 s"
    );
    assert_eq!((sent[1].method, sent[1].url.as_str()), ("GET", "https://api.x.ai/v1/videos/req1"));
}

fn clip(kind: &'static str, mime: &str, bytes: &[u8], seconds: Option<f64>) -> MediaClip {
    MediaClip { kind, mime: mime.into(), name: "clip".into(), bytes: bytes.into(), asset: seconds.map(|seconds| json!({"durationSeconds": seconds})) }
}

async fn grok_transform(http: &Http, public: &Public, options: Value) -> Result<xai::GeneratedVideo, AdapterError> {
    let source = clip("video", "video/mp4", b"mp4", Some(5.0));
    xai::transform_video(http, public, &Wait::new(1), &xai_auth(), "grok-imagine-video", "make it snow", &options, &source, &cancel(), NOP).await
}

#[tokio::test]
async fn grok_edits_a_video_in_place_and_extends_one_by_the_chosen_seconds() {
    let public = Public::default();
    public.serve("https://cdn.example/v.mp4", 200, &[], vec![b"v".to_vec()]);
    let run =
        || Http::with(vec![answer(200, json!({"request_id": "r"})), answer(200, json!({"status": "done", "video": {"url": "https://cdn.example/v.mp4"}}))]);

    let edit = run();
    let edited = grok_transform(&edit, &public, json!({"videoOperation": "edit"})).await.unwrap();
    let sent = edit.sent();
    assert_eq!(sent[0].url, "https://api.x.ai/v1/videos/edits");
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        format!(r#"{{"model":"grok-imagine-video","prompt":"make it snow","video":{{"url":"data:video/mp4;base64,{}"}}}}"#, b64(b"mp4"))
    );
    assert_eq!(sent[1].url, "https://api.x.ai/v1/videos/r");
    assert_eq!(edited.usage, json!({"seconds": 5, "resolution": "720p"}), "an edit is billed for the clip it keeps");

    let extend = run();
    let extended = grok_transform(&extend, &public, json!({"videoOperation": "extend", "duration": 4})).await.unwrap();
    let sent = extend.sent();
    assert_eq!((sent[0].url.as_str(), sent[0].body["duration"].clone()), ("https://api.x.ai/v1/videos/extensions", json!(4)));
    assert_eq!(extended.duration_seconds, json!(9), "the source's five seconds and the four added");

    let refused = Http::default();
    let error = grok_transform(&refused, &public, json!({"videoOperation": "loop"})).await.unwrap_err();
    assert_eq!(failure_of(&error), ("xAI cannot loop a video.", Some("MEDIA_OPTION_UNSUPPORTED"), Some(400)));
    assert!(refused.sent().is_empty());
}

#[tokio::test]
async fn a_reference_the_destination_cannot_take_names_every_blocker_and_sends_nothing() {
    let http = Http::default();
    // Two pictures past what a model that takes one allows, and one that is not an image at all.
    let list_of_three = list_max(vec![Reference { name: "a.png".into(), ..reference("AAAA") }, reference("AAAB"), reference("!!!")], 1);
    let error = xai::generate_image(&http, &xai_auth(), "grok-img", "a dog", &json!({}), &list_of_three, &cancel()).await.unwrap_err();
    assert_eq!(error.code.as_deref(), Some("MEDIA_REFERENCE_REFUSED"));
    assert!(error.message.starts_with("Nothing was sent."), "{}", error.message);
    assert!(error.message.contains("past the 1 images") && error.message.contains("is not a valid image"), "every blocker is named: {}", error.message);
    assert!(http.sent().is_empty(), "no request left the app");
}

#[tokio::test]
async fn an_xai_video_that_cannot_start_or_finish_fails_with_the_reason() {
    let public = Public::default();
    let no_id = Http::with(vec![answer(200, json!({}))]);
    let error = video(&no_id, &public, &Wait::new(1), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("xAI video start returned no request id", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
    let refused = Http::with(vec![answer(400, "bad prompt")]);
    let error = video(&refused, &public, &Wait::new(1), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(error.message, upstream_error("xAI video", 400, "bad prompt").message);
    for (poll, expected) in [
        (json!({"status": "failed", "error": {"code": "content_policy"}, "usage": {"cost_in_usd_ticks": 100_000_000}}), "xAI video failed: content_policy"),
        (json!({"status": "expired"}), "xAI video expired"),
    ] {
        let http = Http::with(vec![answer(200, json!({"request_id": "r"})), answer(200, poll)]);
        let error = video(&http, &public, &Wait::new(1), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
        assert_eq!(failure_of(&error), (expected, Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
        assert_eq!(error.usage.is_some(), expected.ends_with("content_policy"), "reported cost is kept on a failure");
    }
    let no_url = Http::with(vec![answer(200, json!({"request_id": "r"})), answer(200, json!({"status": "done", "video": {}}))]);
    let error = video(&no_url, &public, &Wait::new(1), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("xAI video finished without a URL", Some("MEDIA_EMPTY_RESULT"), Some(502)));
    assert_eq!(error.usage, Some(Box::new(json!({"seconds": 5, "resolution": "480p"}))), "the seconds are billed even without a file");
    let poll_failed = Http::with(vec![answer(200, json!({"request_id": "r"})), answer(404, "gone")]);
    let error = video(&poll_failed, &public, &Wait::new(1), json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(error.message, format!("{} (job r)", upstream_error("xAI video poll", 404, "gone").message));
}

#[tokio::test]
async fn an_xai_video_that_never_finishes_stops_at_fifteen_minutes_and_a_cancel_stops_it_at_once() {
    let mut replies = vec![answer(200, json!({"request_id": "r"}))];
    replies.extend((0..3).map(|_| answer(202, json!({"status": "pending"}))));
    let http = Http::with(replies);
    let pacer = Wait::new(400_000);
    let error = video(&http, &Public::default(), &pacer, json!({}), &none(), &cancel(), NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("xAI video poll budget exceeded (job r)", Some("MEDIA_TIMEOUT"), Some(504)));
    assert_eq!(http.sent().len(), 4, "the submit and three polls");
    let stopped = cancel();
    stopped.cancel();
    let http = Http::with(vec![answer(200, json!({"request_id": "r"}))]);
    let error = video(&http, &Public::default(), &Wait::new(1), json!({}), &none(), &stopped, NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("canceled", Some("MEDIA_CANCELED"), Some(499)));
}

// ---- Gemini image (API key) ----

fn candidate(parts: Value, usage: Value) -> String {
    json!({"candidates": [{"content": {"parts": parts}}], "usageMetadata": usage}).to_string()
}

#[tokio::test]
async fn a_gemini_image_request_asks_for_text_and_image_and_names_the_aspect_only_when_chosen() {
    let http = Http::with(vec![
        answer(
            200,
            candidate(
                json!([{"text": "here"}, {"inlineData": {"mimeType": "image/jpeg", "data": b64(&[0xff, 0xd8, 0xff, 1])}}]),
                json!({"promptTokenCount": 5, "candidatesTokenCount": 2}),
            ),
        ),
        answer(200, candidate(json!([{"inlineData": {"data": b64(&png())}}]), Value::Null)),
    ]);
    let (image, _) = gemini_image::generate_image(
        &http,
        "gk",
        "gemini-2.5-flash-image",
        "a bird",
        &json!({"aspectRatio": "4:3"}),
        &list(vec![reference("AAAA")]),
        &cancel(),
    )
    .await
    .unwrap();
    assert_eq!((image.mime.as_str(), image.bytes), ("image/jpeg", vec![0xff, 0xd8, 0xff, 1]));
    assert!(image.usage.is_some_and(|usage| usage != json!({"images": 1})), "reported tokens are kept");
    let (plain, _) =
        gemini_image::generate_image(&http, "gk", "gemini-2.5-flash-image", "a bird", &json!({"aspectRatio": "auto"}), &none(), &cancel()).await.unwrap();
    assert_eq!((plain.mime.as_str(), plain.usage), ("image/png", Some(json!({"images": 1}))), "no mime is png and no tokens is one priced image");
    let sent = http.sent();
    assert_eq!(sent[0].url, "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-flash-image:generateContent");
    assert_eq!(sent[0].headers, vec![("Content-Type".to_owned(), "application/json".to_owned()), ("x-goog-api-key".to_owned(), "gk".to_owned())]);
    assert_eq!(sent[0].timeout, Duration::from_secs(180));
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"generationConfig":{"responseModalities":["TEXT","IMAGE"],"imageConfig":{"aspectRatio":"4:3"}},"contents":[{"role":"user","parts":[{"inlineData":{"mimeType":"image/png","data":"AAAA"}},{"text":"a bird"}]}]}"#
    );
    assert!(sent[1].body["generationConfig"].get("imageConfig").is_none());
    assert_eq!(gemini_image_request_body("a bird", &json!({"aspectRatio": "auto"}), &[]), sent[1].body);
    let sized = gemini_image_request_body("a bird", &json!({"aspectRatio": "auto", "resolution": "2K"}), &[]);
    assert_eq!(sized["generationConfig"]["imageConfig"], json!({"imageSize": "2K"}), "a chosen output size is named on its own");
    let auto = gemini_image_request_body("a bird", &json!({"resolution": "auto", "thinking": "auto"}), &[]);
    assert_eq!(auto, sent[1].body, "Auto leaves the size and the thinking to the model");
    let thinking = gemini_image_request_body("a bird", &json!({"thinking": "high"}), &[]);
    assert_eq!(thinking["generationConfig"]["thinkingConfig"], json!({"thinkingLevel": "HIGH"}));
}

#[tokio::test]
async fn a_model_name_is_escaped_into_the_gemini_address() {
    let http = Http::with(vec![answer(200, candidate(json!([{"inlineData": {"data": b64(&png())}}]), Value::Null))]);
    gemini_image::generate_image(&http, "gk", "tuned/x y", "p", &json!({}), &none(), &cancel()).await.unwrap();
    assert_eq!(http.sent()[0].url, "https://generativelanguage.googleapis.com/v1beta/models/tuned%2Fx%20y:generateContent");
}

#[tokio::test]
async fn a_gemini_answer_with_no_image_is_the_models_refusal_and_keeps_reported_usage() {
    let refusal = Http::with(vec![answer(200, candidate(json!([{"text": "I cannot draw that"}]), json!({"promptTokenCount": 5, "candidatesTokenCount": 2})))]);
    let error = gemini_image::generate_image(&refusal, "gk", "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Gemini returned no image data: I cannot draw that", Some("MEDIA_EMPTY_RESULT"), Some(502)));
    assert!(error.usage.is_some());
    let silent = Http::with(vec![answer(200, json!({"candidates": []}))]);
    let error = gemini_image::generate_image(&silent, "gk", "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!((error.message.as_str(), error.usage), ("Gemini returned no image data", None));
    let long = Http::with(vec![answer(200, candidate(json!([{"text": "x".repeat(500)}]), Value::Null))]);
    let error = gemini_image::generate_image(&long, "gk", "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(error.message.len(), "Gemini returned no image data: ".len() + 200, "a refusal is quoted up to 200 characters");
    let refused = Http::with(vec![answer(403, "forbidden")]);
    let error = gemini_image::generate_image(&refused, "gk", "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(error.message, upstream_error("Gemini image", 403, "forbidden").message);
    let down = Http::with(vec![no_answer("fetch failed", false)]);
    assert_eq!(gemini_image::generate_image(&down, "gk", "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err().message, "fetch failed");
    let h2_goaway = Http::with(vec![Err(HttpFailure::with_code(
        "HTTP/2 connection closed locally (GOAWAY ENHANCE_YOUR_CALM, code 11) while reading response body",
        "MEDIA_H2_GOAWAY",
        false,
    ))]);
    let error = gemini_image::generate_image(&h2_goaway, "gk", "gemini-3-pro-image", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(
        (error.code.as_deref(), error.message.as_str()),
        (Some("MEDIA_H2_GOAWAY"), "HTTP/2 connection closed locally (GOAWAY ENHANCE_YOUR_CALM, code 11) while reading response body")
    );
}

// ---- Antigravity ----

struct Session {
    uuids: AtomicUsize,
    auth: Result<AntigravityAuth, AdapterError>,
}

#[async_trait]
impl AntigravitySession for Session {
    async fn auth(&self) -> Result<AntigravityAuth, AdapterError> {
        self.auth.clone()
    }
    fn headers(&self) -> Vec<(String, String)> {
        vec![("X-Client".to_owned(), "antigravity/1".to_owned())]
    }
    fn endpoint(&self) -> String {
        "https://gateway.example".to_owned()
    }
    fn uuid(&self) -> String {
        format!("u{}", self.uuids.fetch_add(1, Ordering::SeqCst) + 1)
    }
}

fn session() -> Session {
    Session { uuids: AtomicUsize::new(0), auth: Ok(AntigravityAuth { token: "at".into(), project_id: "proj".into() }) }
}

fn sse(chunks: &[Value]) -> String {
    chunks.iter().map(|c| format!("data: {c}\n\n")).collect()
}

#[tokio::test]
async fn an_antigravity_image_streams_through_the_gateway_envelope() {
    let body = sse(&[
        json!({"response": {"candidates": [{"content": {"parts": [{"text": "working"}]}}], "usageMetadata": {"promptTokenCount": 1}}}),
        json!({"response": {"candidates": [{"content": {"parts": [{"inlineData": {"mimeType": "image/png", "data": b64(&png())}}]}}], "usageMetadata": {"promptTokenCount": 4, "candidatesTokenCount": 9}}}),
    ]);
    let http = Http::with(vec![answer(200, body)]);
    let image = antigravity_image::generate_image(&http, &session(), "nano-banana", "a fox", &json!({}), &none(), &cancel()).await.unwrap();
    assert_eq!((image.bytes, image.mime.as_str()), (png(), "image/png"));
    let sent = http.sent();
    assert_eq!(sent[0].url, "https://gateway.example/v1internal:streamGenerateContent?alt=sse");
    assert_eq!(
        sent[0].headers,
        vec![
            ("Authorization".to_owned(), "Bearer at".to_owned()),
            ("Content-Type".to_owned(), "application/json".to_owned()),
            ("Accept".to_owned(), "text/event-stream".to_owned()),
            ("X-Client".to_owned(), "antigravity/1".to_owned())
        ]
    );
    let envelope = &sent[0].body;
    assert_eq!(
        (envelope["project"].as_str(), envelope["model"].as_str(), envelope["userAgent"].as_str(), envelope["requestType"].as_str()),
        (Some("proj"), Some("nano-banana"), Some("antigravity"), Some("image_gen"))
    );
    let request_id = envelope["requestId"].as_str().unwrap_or_default();
    assert!(request_id.starts_with("image_gen/") && request_id.ends_with("/u1/12"), "unexpected requestId: {request_id}");
    assert!(envelope["request"].get("sessionId").is_none());
    assert_eq!(envelope["request"]["contents"][0]["parts"][0], json!({"text": "a fox"}));
}

#[tokio::test]
async fn antigravity_failures_come_from_the_login_the_stream_or_the_status() {
    let signed_out = Session { uuids: AtomicUsize::new(0), auth: Err(AdapterError::plain("sign in")) };
    let http = Http::default();
    assert_eq!(antigravity_image::generate_image(&http, &signed_out, "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err().message, "sign in");
    assert!(http.sent().is_empty(), "nothing is sent without a login");
    let blocked = Http::with(vec![answer(200, sse(&[json!({"response": {"promptFeedback": {"blockReason": "SAFETY"}}})]))]);
    let error = antigravity_image::generate_image(&blocked, &session(), "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Antigravity: image generation blocked by safety filter (SAFETY)", Some("MEDIA_SAFETY_BLOCKED"), Some(422)));
    let refused = Http::with(vec![answer(503, "later")]);
    let error = antigravity_image::generate_image(&refused, &session(), "m", "p", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(error.message, upstream_error("Antigravity image", 503, "later").message);
}

#[test]
fn the_stream_reader_keeps_parts_across_chunks_skips_broken_records_and_takes_the_last_usage() {
    let text = format!(
        "{}data: {{not json\n\n{}{}",
        sse(&[json!({"response": {"candidates": [{"content": {"parts": [{"text": "a"}]}}], "usageMetadata": {"promptTokenCount": 1}}})]),
        sse(&[json!({"candidates": [{"content": {"parts": [{"text": "b"}]}}]})]),
        sse(&[json!({"error": {"message": "overloaded"}}), json!({"response": {"usageMetadata": {"promptTokenCount": 8}}})]),
    );
    let StreamParts { parts, failure, usage } = antigravity_image_parts(&text);
    assert_eq!(parts, vec![json!({"text": "a"}), json!({"text": "b"})]);
    assert_eq!(failure.as_deref(), Some("overloaded"), "an in-band error is the failure");
    assert!(usage.is_some());
    let nothing = antigravity_image_parts("");
    assert_eq!((nothing.parts.len(), nothing.failure, nothing.usage), (0, None, None));
}

// ---- Gemini video (Omni and Veo) ----

#[tokio::test]
async fn gemini_omni_answers_in_one_call_with_the_video_inline() {
    let ok = answer(
        200,
        json!({"steps": [{"content": [{"type": "text"}, {"type": "video", "data": b64(b"webm!"), "mime_type": "video/webm"}]}], "usage": {"total_input_tokens": 4}}),
    );
    let plain = answer(200, json!({"steps": [{"content": {"type": "video", "data": b64(b"mp4!")}}]}));
    let http = Http::with(vec![ok, plain]);
    let public = Public::default();
    let video = gemini_video::generate_video(
        &http,
        &public,
        &Wait::new(1),
        "gk",
        "gemini-omni-flash",
        "a sea",
        &json!({"aspectRatio": "auto"}),
        &none(),
        &[],
        &cancel(),
        NOP,
    )
    .await
    .unwrap();
    assert_eq!((video.bytes.as_slice(), video.mime.as_str()), (&b"webm!"[..], "video/webm"));
    let single = gemini_video::generate_video(
        &http,
        &public,
        &Wait::new(1),
        "gk",
        "Omni-2",
        "a sea",
        &json!({"aspectRatio": "9:16"}),
        &list(vec![reference("/9j/AA==")]),
        &[],
        &cancel(),
        NOP,
    )
    .await
    .unwrap();
    assert_eq!((single.bytes.as_slice(), single.mime.as_str()), (&b"mp4!"[..], "video/mp4"));
    let sent = http.sent();
    assert_eq!((sent[0].url.as_str(), sent[0].timeout), ("https://generativelanguage.googleapis.com/v1beta/interactions", Duration::from_secs(600)));
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"model":"gemini-omni-flash","input":"a sea","response_format":{"type":"video","aspect_ratio":"16:9"},"generation_config":{"video_config":{"task":"text_to_video"}}}"#
    );
    assert_eq!(
        mixdog_js::json_stringify(&sent[1].body),
        r#"{"model":"Omni-2","input":[{"type":"image","data":"/9j/AA==","mime_type":"image/jpeg"},{"type":"text","text":"a sea"}],"response_format":{"type":"video","aspect_ratio":"9:16"},"generation_config":{"video_config":{"task":"image_to_video"}}}"#
    );
    assert!(public.asked().is_empty());
}

// ---- Gemini speech and music ----

#[tokio::test]
async fn lyria_composes_from_words_and_pictures_and_keeps_the_lyrics_it_wrote() {
    let song = json!({"steps": [{"type": "model_output", "content": [
        {"type": "text", "text": " [Verse]\nSleep now "},
        {"type": "audio", "data": b64(b"ID3"), "mime_type": "audio/mpeg"}
    ]}], "usage": {"total_input_tokens": 9, "total_output_tokens": 7}});
    let http = Http::with(vec![answer(200, song), answer(200, json!({"steps": [{"type": "model_output", "content": [{"type": "text", "text": "no"}]}]}))]);
    let audio =
        gemini_audio::generate_audio(&http, "gk", "lyria-3.5-clip", "a lullaby", &json!({}), &list(vec![reference("/9j/AA==")]), &cancel()).await.unwrap();
    assert_eq!((audio.bytes.as_slice(), audio.mime.as_str(), audio.lyrics.as_deref()), (&b"ID3"[..], "audio/mpeg", Some("[Verse]\nSleep now")));
    assert_eq!(audio.usage, Some(json!({"inputTokens": 9, "outputTokens": 7, "images": 1})), "billed by the song");
    let sent = http.sent();
    assert_eq!(sent[0].headers.last(), Some(&("Api-Revision".to_owned(), "2026-05-20".to_owned())));
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"model":"lyria-3.5-clip","input":[{"type":"image","data":"/9j/AA==","mime_type":"image/jpeg"},{"type":"text","text":"a lullaby"}]}"#
    );
    let error = gemini_audio::generate_audio(&http, "gk", "lyria-3-clip", "a lullaby", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Lyria music returned no audio", Some("MEDIA_EMPTY_RESULT"), Some(502)));
    assert_eq!(http.sent()[1].body["input"], "a lullaby", "words alone are the plain input");
}

const VEO_URI: &str = "https://generativelanguage.googleapis.com/v1beta/files/abc:download";

fn veo_done(uri: &str) -> Result<PostReply, HttpFailure> {
    answer(200, json!({"done": true, "response": {"generateVideoResponse": {"generatedSamples": [{"video": {"uri": uri}}]}}}))
}

#[tokio::test]
async fn a_veo_video_is_submitted_polled_with_a_heartbeat_and_pulled_with_the_key() {
    let http = Http::with(vec![answer(200, json!({"name": "operations/op1"})), answer(200, json!({"done": false})), veo_done(VEO_URI)]);
    let public = Public::default();
    let media_url = gemini_media_download_url(&json!(VEO_URI)).unwrap();
    public.serve(&media_url, 200, &[], vec![b"veo".to_vec()]);
    let pacer = Wait::new(8_000);
    let seen = Mutex::new(Vec::new());
    let progress = |p: f64| seen.lock().unwrap().push(p);
    let options = json!({"aspectRatio": "auto", "resolution": "1080p", "duration": 8});
    let video = gemini_video::generate_video(
        &http,
        &public,
        &pacer,
        "gk",
        "veo-3.1-generate-preview",
        "a hill",
        &options,
        &list(vec![reference("AAAA")]),
        &[],
        &cancel(),
        &progress,
    )
    .await
    .unwrap();
    assert_eq!((video.bytes.as_slice(), video.mime.as_str(), video.usage), (&b"veo"[..], "video/mp4", Some(json!({"seconds": 8, "resolution": "1080p"}))));
    assert_eq!(pacer.waits(), vec![8_000, 8_000]);
    assert_eq!(*seen.lock().unwrap(), vec![50.0], "the operation reports no percentage: a coarse heartbeat");
    let sent = http.sent();
    assert_eq!(
        (sent[0].url.as_str(), sent[0].timeout),
        ("https://generativelanguage.googleapis.com/v1beta/models/veo-3.1-generate-preview:predictLongRunning", Duration::from_secs(60))
    );
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"instances":[{"prompt":"a hill","image":{"bytesBase64Encoded":"AAAA","mimeType":"image/png"}}],"parameters":{"aspectRatio":"16:9","resolution":"1080p","durationSeconds":8}}"#
    );
    assert_eq!(sent[1].url, "https://generativelanguage.googleapis.com/v1beta/operations/op1");
    let asked = public.asked.lock().unwrap().clone();
    assert_eq!((asked[0].0.as_str(), asked[0].1.clone()), (media_url.as_str(), vec![("x-goog-api-key".to_owned(), "gk".to_owned())]));

    let refused = Http::default();
    let error = gemini_video::generate_video(
        &refused,
        &public,
        &Wait::new(1),
        "gk",
        "veo-3.1-generate-preview",
        "a hill",
        &json!({"aspectRatio": "auto", "resolution": "1080p", "duration": 6}),
        &none(),
        &[],
        &cancel(),
        NOP,
    )
    .await
    .unwrap_err();
    assert_eq!(error.code.as_deref(), Some("MEDIA_OPTION_UNSUPPORTED"), "Veo at 1080p requires 8 s");
    assert!(refused.sent().is_empty());
}

#[tokio::test]
async fn veo_drops_a_resolution_or_length_it_does_not_take_and_bills_the_defaults() {
    let http = Http::with(vec![answer(200, json!({"name": "op"})), veo_done(VEO_URI)]);
    let public = Public::default();
    public.serve(&gemini_media_download_url(&json!(VEO_URI)).unwrap(), 200, &[], vec![b"v".to_vec()]);
    let video = gemini_video::generate_video(
        &http,
        &public,
        &Wait::new(1),
        "gk",
        "veo-3",
        "p",
        &json!({"resolution": "480p", "duration": 5, "aspectRatio": "9:16"}),
        &none(),
        &[],
        &cancel(),
        NOP,
    )
    .await
    .unwrap();
    assert_eq!(http.sent()[0].body["parameters"], json!({"aspectRatio": "9:16"}));
    assert_eq!(video.usage, Some(json!({"seconds": 8, "resolution": "720p"})));
}

#[tokio::test]
async fn a_veo_download_that_fails_still_bills_the_generated_seconds() {
    let http = Http::with(vec![answer(200, json!({"name": "op"})), veo_done(VEO_URI)]);
    let public = Public::default();
    public.serve(&gemini_media_download_url(&json!(VEO_URI)).unwrap(), 500, &[], vec![]);
    let error = gemini_video::generate_video(&http, &public, &Wait::new(1), "gk", "veo-3", "p", &json!({}), &none(), &[], &cancel(), NOP).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Veo video download failed (500)", Some("MEDIA_UPSTREAM_FAILED"), Some(500)));
    assert_eq!(error.usage, Some(Box::new(json!({"seconds": 8, "resolution": "720p"}))));
}

#[tokio::test]
async fn a_veo_operation_that_never_completes_runs_out_of_budget() {
    let mut replies = vec![answer(200, json!({"name": "op"}))];
    replies.extend((0..3).map(|_| answer(200, json!({"done": false}))));
    let http = Http::with(replies);
    let error = gemini_video::generate_video(&http, &Public::default(), &Wait::new(400_000), "gk", "veo-3", "p", &json!({}), &none(), &[], &cancel(), NOP)
        .await
        .unwrap_err();
    assert_eq!(failure_of(&error), ("Veo poll budget exceeded (job op)", Some("MEDIA_TIMEOUT"), Some(504)));
}

/// A public fetch that never answers.
struct Hang;

#[async_trait]
impl PublicFetch for Hang {
    async fn get(&self, _: &str, _: &[(String, String)], _: &CancellationToken) -> Result<Box<dyn PublicResponse>, AdapterError> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn a_veo_download_that_hangs_runs_out_of_the_generation_budget_and_bills_the_seconds() {
    let http = Http::with(vec![answer(200, json!({"name": "op"})), veo_done(VEO_URI)]);
    let pacer = Wait::new(1);
    let error = gemini_video::generate_video(&http, &Hang, &pacer, "gk", "veo-3", "p", &json!({}), &none(), &[], &cancel(), NOP).await.unwrap_err();
    assert_eq!(error.message, "The operation was aborted due to timeout");
    assert_eq!(error.usage, Some(Box::new(json!({"seconds": 8, "resolution": "720p"}))));
    assert_eq!(pacer.waits.lock().unwrap().last(), Some(&899_999));
}

// ---- ChatGPT (Codex) image ----

struct Codex {
    warmed: AtomicUsize,
    reset: Option<i64>,
    looked_up: Mutex<Vec<String>>,
}

impl Codex {
    fn new(reset: Option<i64>) -> Self {
        Self { warmed: AtomicUsize::new(0), reset, looked_up: Mutex::default() }
    }
}

#[async_trait]
impl CodexSession for Codex {
    async fn auth(&self) -> Result<CodexAuth, AdapterError> {
        Ok(CodexAuth { access_token: "ct".into(), account_id: Some("acct".into()) })
    }
    async fn warm_version(&self) {
        self.warmed.fetch_add(1, Ordering::SeqCst);
    }
    fn user_agent(&self) -> String {
        "ua/1".into()
    }
    fn version_header(&self) -> String {
        "9.9.9".into()
    }
    fn originator(&self) -> String {
        "mixdog".into()
    }
    fn responses_url(&self) -> String {
        "https://chatgpt.com/backend-api/codex/responses".into()
    }
    fn request_id(&self) -> String {
        "rid".into()
    }
    async fn lookup_reset(&self, _: &CodexAuth, limit_id: &str, _: &CancellationToken) -> Option<i64> {
        self.looked_up.lock().unwrap().push(limit_id.to_owned());
        self.reset
    }
}

async fn codex(http: &Http, session: &Codex, options: Value, refs: &References) -> Result<codex_image::CodexImage, AdapterError> {
    codex_image::generate_image(http, session, ("gpt-image-2", "gpt-5"), "a lamp", &options, refs, &cancel()).await
}

#[tokio::test]
async fn a_chatgpt_engine_draws_in_the_chosen_format_and_a_gif_in_the_chosen_frames() {
    let http = Http::with(vec![answer(200, json!({"data": [{"b64_json": b64(b"GIF89a")}]}))]);
    let session = Codex::new(None);
    let image =
        codex_image::generate_image(&http, &session, ("gpt-image-2.6-flare", "gpt-5"), "a lamp", &json!({"format": "gif", "frames": 4}), &none(), &cancel())
            .await
            .unwrap();
    assert_eq!((image.images, image.mime.as_str(), image.actual_model.as_deref()), (vec![b"GIF89a".to_vec()], "image/gif", Some("gpt-image-2.6-flare")));
    assert_eq!(
        mixdog_js::json_stringify(&http.sent()[0].body),
        r#"{"prompt":"a lamp","model":"gpt-image-2.6-flare","size":"auto","quality":"auto","output_format":"gif","frame_count":4}"#
    );
    let webp = Http::with(vec![answer(200, json!({"data": [{"b64_json": b64(&png())}], "output_format": "webp"}))]);
    assert_eq!(codex(&webp, &session, json!({}), &none()).await.unwrap().mime, "image/webp", "the format the answer names wins");

    let refused = Http::default();
    for (options, message) in [
        (json!({"format": "bmp"}), "format must be png, jpeg, webp or gif."),
        (json!({"format": "png", "frames": 4}), "Frames are counted for a GIF only."),
        (json!({"format": "gif", "frames": 17}), "A GIF holds 2 to 16 frames."),
    ] {
        assert_eq!(codex(&refused, &session, options, &none()).await.unwrap_err().message, message);
    }
    assert!(refused.sent().is_empty());
}

fn event(value: Value) -> String {
    format!("data: {value}\n")
}

fn openai_key() -> Auth {
    Auth { token: "sk".into(), base_url: "https://api.openai.com/v1".into(), ..Auth::default() }
}

#[tokio::test]
async fn an_openai_key_draws_on_the_public_images_api_with_only_its_bearer() {
    let usage = json!({"input_tokens": 5, "output_tokens": 9, "output_tokens_details": {"image_tokens": 2}});
    let http = Http::with(vec![answer(200, json!({"data": [{"b64_json": b64(&png())}, {"b64_json": b64(&png())}], "usage": usage}))]);
    let refs = list(vec![reference("/9j/AA==")]);
    let image = codex_image::generate_api_image(&http, &openai_key(), "gpt-image-2", "a lamp", &json!({"size": "1536x1024", "count": 2}), &refs, &cancel())
        .await
        .unwrap();
    assert_eq!((image.images.len(), image.mime.as_str(), image.actual_model.as_deref()), (2, "image/png", Some("gpt-image-2")));
    assert_eq!(image.usage.as_ref().and_then(|u| u["outputImageTokens"].as_i64()), Some(2));
    let sent = http.sent();
    assert_eq!((sent.len(), sent[0].url.as_str()), (1, "https://api.openai.com/v1/images/edits"));
    assert_eq!(sent[0].headers, [("Authorization".to_owned(), "Bearer sk".to_owned()), ("Content-Type".to_owned(), "application/json".to_owned())]);
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"images":[{"image_url":"data:image/jpeg;base64,/9j/AA=="}],"prompt":"a lamp","model":"gpt-image-2","size":"1536x1024","quality":"auto","n":2}"#
    );
}

#[tokio::test]
async fn an_openai_key_reports_the_apis_refusal_without_trying_another_route() {
    let http = Http::with(vec![answer(404, json!({"error": {"message": "The model `gpt-image-9` does not exist", "type": "invalid_request_error"}}))]);
    let error = codex_image::generate_api_image(&http, &openai_key(), "gpt-image-9", "a lamp", &json!({}), &none(), &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("OpenAI image failed (404): The model `gpt-image-9` does not exist", Some("MEDIA_UPSTREAM_FAILED"), Some(404)));
    assert_eq!(http.sent().iter().map(|sent| sent.url.as_str()).collect::<Vec<_>>(), ["https://api.openai.com/v1/images/generations"]);
    let refused = Http::default();
    let error = codex_image::generate_api_image(&refused, &openai_key(), "gpt-image-2", "a lamp", &json!({"aspectRatio": "16:9"}), &none(), &cancel())
        .await
        .unwrap_err();
    assert_eq!(error.message, "OpenAI takes an output size, not an aspect ratio or a resolution.");
    assert!(refused.sent().is_empty());
}

#[tokio::test]
async fn references_turn_the_request_into_an_edit() {
    let http = Http::with(vec![answer(200, json!({"data": [{"b64_json": b64(&png())}]}))]);
    codex(&http, &Codex::new(None), json!({}), &list(vec![reference("/9j/AA==")])).await.unwrap();
    let sent = http.sent();
    assert_eq!(sent[0].url, "https://chatgpt.com/backend-api/codex/images/edits");
    assert_eq!(
        mixdog_js::json_stringify(&sent[0].body),
        r#"{"images":[{"image_url":"data:image/jpeg;base64,/9j/AA=="}],"prompt":"a lamp","model":"gpt-image-2","size":"auto","quality":"auto"}"#
    );
}

#[tokio::test]
async fn a_backend_that_does_not_serve_the_images_endpoint_falls_back_to_the_hosted_tool() {
    for first in [answer(404, ""), answer(405, ""), answer(501, ""), answer_with(403, &[("content-type", "text/html")], "<html>")] {
        let stream = [
            event(json!({"type": "response.image_generation_call.partial_image", "partial_image_b64": "AAAA"})),
            event(json!({"type": "response.output_item.done", "item": {"type": "image_generation_call", "result": b64(&png()), "model": "gpt-image-2", "revised_prompt": "a brighter lamp"}})),
            event(json!({"type": "response.completed", "response": {"usage": {"input_tokens": 3, "output_tokens": 4}, "tool_usage": {"image_gen": {"input_tokens": 50, "input_tokens_details": {"image_tokens": 30, "text_tokens": 20}, "output_tokens": 196, "output_tokens_details": {"image_tokens": 196, "text_tokens": 0}, "total_tokens": 246}}}})),
            "data: [DONE]\n".to_owned(),
        ]
        .concat();
        let http = Http::with(vec![first, answer(200, stream)]);
        let image = codex(&http, &Codex::new(None), json!({"background": "opaque"}), &list(vec![reference("AAAA")])).await.unwrap();
        assert_eq!((image.images, image.revised_prompt.as_deref(), image.actual_model.as_deref()), (vec![png()], Some("a brighter lamp"), Some("gpt-image-2")));
        assert_eq!(
            image.usage,
            Some(
                json!({"inputTokens": 50, "outputTokens": 196, "inputImageTokens": 30, "outputImageTokens": 196, "chat": {"inputTokens": 3, "outputTokens": 4}})
            )
        );
        let sent = http.sent();
        assert_eq!(sent[1].url, "https://chatgpt.com/backend-api/codex/responses");
        assert_eq!(header(&sent[1], "Accept"), Some("text/event-stream"));
        assert_eq!(header(&sent[1], "OpenAI-Beta"), Some("responses=experimental"));
        assert_eq!(
            mixdog_js::json_stringify(&sent[1].body),
            r#"{"model":"gpt-5","stream":true,"store":false,"instructions":"You generate images with the image_generation tool. Call the tool once for the user request; do not ask follow-up questions.","input":[{"type":"message","role":"user","content":[{"type":"input_image","image_url":"data:image/png;base64,AAAA"},{"type":"input_text","text":"a lamp"}]}],"tools":[{"type":"image_generation","model":"gpt-image-2","background":"opaque"}],"tool_choice":{"type":"image_generation"}}"#
        );
    }
    // A JSON 403 is a real refusal, not a missing route: it is reported and nothing is retried.
    let http = Http::with(vec![answer_with(403, &[("content-type", "application/json")], r#"{"error":"no"}"#)]);
    let error = codex(&http, &Codex::new(None), json!({}), &none()).await.unwrap_err();
    assert_eq!(error.message, upstream_error("ChatGPT image", 403, r#"{"error":"no"}"#).message);
    assert_eq!(http.sent().len(), 1);
}

// ---- downloading generated media ----

#[tokio::test]
async fn a_generated_address_is_followed_through_at_most_five_redirects() {
    let public = Public::default();
    public.serve("https://a.example/start", 302, &[("Location", "/next")], vec![]);
    public.serve("https://a.example/next", 301, &[("location", "https://b.example/file.png")], vec![]);
    public.serve("https://b.example/file.png", 200, &[], vec![b"ab".to_vec(), b"cd".to_vec()]);
    let bytes = download_public_media(&public, "https://a.example/start", &Limits::default(), &cancel()).await.unwrap();
    assert_eq!(bytes, b"abcd");
    assert_eq!(public.asked(), vec!["https://a.example/start", "https://a.example/next", "https://b.example/file.png"]);
    assert!(public.asked.lock().unwrap().iter().all(|(_, headers)| headers.is_empty()), "no credential travels");
    let looping = Public::default();
    looping.serve("https://a.example/loop", 302, &[("location", "/loop")], vec![]);
    let error = download_public_media(&looping, "https://a.example/loop", &Limits::default(), &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("generated media download redirected too many times", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
    assert_eq!(looping.asked().len(), 6, "the first request and five redirects");
}

#[tokio::test]
async fn a_download_that_fails_or_is_too_big_is_refused_in_the_callers_label() {
    let public = Public::default();
    public.serve("https://a.example/missing", 404, &[], vec![]);
    let error = download_public_media(&public, "https://a.example/missing", &Limits { max_bytes: 10, label: "Grok video" }, &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Grok video download failed (404)", Some("MEDIA_UPSTREAM_FAILED"), Some(404)));
    public.serve("https://a.example/advertised", 200, &[("Content-Length", "11")], vec![b"x".to_vec()]);
    let error = download_public_media(&public, "https://a.example/advertised", &Limits { max_bytes: 10, label: "Grok video" }, &cancel()).await.unwrap_err();
    assert_eq!(error.message, "Grok video: response exceeds the 10 byte limit");
    public.serve("https://a.example/streamed", 200, &[], vec![vec![0; 6], vec![0; 6]]);
    let error = download_public_media(&public, "https://a.example/streamed", &Limits { max_bytes: 10, label: "Grok video" }, &cancel()).await.unwrap_err();
    assert_eq!(error.message, "Grok video: response exceeds the 10 byte limit", "the bytes actually read are bounded too");
    public.serve("https://a.example/exact", 200, &[("content-length", "10")], vec![vec![0; 10]]);
    assert_eq!(download_public_media(&public, "https://a.example/exact", &Limits { max_bytes: 10, label: "x" }, &cancel()).await.unwrap().len(), 10);
    let refused = download_public_media(&public, "http://10.0.0.1/x", &Limits::default(), &cancel()).await.unwrap_err();
    assert_eq!(refused.message, "Blocked request to private address: http://10.0.0.1/x");
}

#[tokio::test]
async fn a_gemini_download_sends_the_key_in_a_header_and_never_follows_a_redirect() {
    let public = Public::default();
    let url = gemini_media_download_url(&json!(VEO_URI)).unwrap();
    public.serve(&url, 200, &[], vec![b"clip".to_vec()]);
    assert_eq!(download_gemini_media(&public, VEO_URI, "gk", &Limits::default(), &cancel()).await.unwrap(), b"clip");
    assert_eq!(public.asked.lock().unwrap()[0].1, vec![("x-goog-api-key".to_owned(), "gk".to_owned())]);
    public.serve(&url, 302, &[("location", "https://evil.example/")], vec![]);
    let error = download_gemini_media(&public, VEO_URI, "gk", &Limits { max_bytes: 5, label: "Veo video" }, &cancel()).await.unwrap_err();
    assert_eq!(failure_of(&error), ("Veo video download redirect was rejected", Some("MEDIA_UPSTREAM_FAILED"), Some(502)));
    public.serve(&url, 403, &[], vec![]);
    let error = download_gemini_media(&public, VEO_URI, "gk", &Limits { max_bytes: 5, label: "Veo video" }, &cancel()).await.unwrap_err();
    assert_eq!(error.message, "Veo video download failed (403)");
    assert_eq!(
        download_gemini_media(&public, "https://evil.example/x", "gk", &Limits::default(), &cancel()).await.unwrap_err().message,
        "Veo returned an untrusted video URI"
    );
}
