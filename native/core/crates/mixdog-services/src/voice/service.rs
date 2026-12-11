//! The `voice/` namespace: `getVoiceStatus`, `toggleVoice`, `setVoiceVocabulary`, `transcribeAudio`,
//! `prepareTranscription`. `transcribeAudio` is scoped `global("voice")` by the method table,
//! which is the one transcription queue (length one).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use mixdog_core_api::handle::RequestGuard;
use mixdog_core_api::ids::{ConnectionId, Method, ThreadId};
use mixdog_core_api::{Caller, ConnectionNotifier, CoreError, CoreRequest, DomainService, Reply, service::Admit};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::pipeline::{Liveness, VoiceError, VoiceErrorCode, VoicePipeline};
use super::prompt::{PromptContext, build_prompt_hint};
use super::setup::{ProgressHint, VoiceSetup, VoiceVocabularyStore};
use crate::lane::{io_on_lane, on_lane};

const MAX_PAYLOAD_CHARS: usize = 40_000_000;
const VOICE_TRANSCRIPTION_PROGRESS_METHOD: &str = "voice/transcription/progress";
const VOICE_TRANSCRIPTION_CANCEL_METHOD: &str = "voice/transcription/cancel";
/// Interval for transcription liveness notifications while `voice/transcribeAudio` is working.
const TRANSCRIPTION_PROGRESS_INTERVAL: Duration = Duration::from_secs(5);

/// The hint line of a thread (Node's `setProgressHint` of that session): the client shows the
/// voice install's progress there. Production: the daemon's `ThreadProgressHints`.
pub trait ProgressHints: Send + Sync {
    fn hint_for(&self, thread: &ThreadId) -> Arc<dyn ProgressHint>;
}

/// Session facts used to bias Whisper toward project, title, active files, and recent terms.
#[async_trait]
pub trait SessionPromptSource: Send + Sync {
    async fn prompt_context(&self, thread: &ThreadId) -> PromptContext;
}

struct NoPromptSource;

#[async_trait]
impl SessionPromptSource for NoPromptSource {
    async fn prompt_context(&self, _thread: &ThreadId) -> PromptContext {
        PromptContext::default()
    }
}

type ActiveTakes = Arc<StdMutex<HashMap<(ConnectionId, String), Vec<(u64, CancellationToken)>>>>;

struct TakeGuard {
    active: ActiveTakes,
    key: (ConnectionId, String),
    run_id: u64,
}

impl Drop for TakeGuard {
    fn drop(&mut self) {
        let mut map = self.active.lock().unwrap();
        if let Some(entries) = map.get_mut(&self.key) {
            entries.retain(|(id, _)| *id != self.run_id);
            if entries.is_empty() {
                map.remove(&self.key);
            }
        }
    }
}

fn take_id_from_input(input: Option<&Value>) -> Option<String> {
    input.and_then(|value| value.get("takeId")).and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
}

fn take_id_from_cancel(params: &Value) -> Option<String> {
    params.get("takeId").and_then(Value::as_str).map(str::trim).filter(|id| !id.is_empty()).map(str::to_owned)
}

pub struct VoiceService {
    pipeline: Arc<VoicePipeline>,
    setup: Arc<VoiceSetup>,
    hints: Arc<dyn ProgressHints>,
    prompt_source: Arc<dyn SessionPromptSource>,
    vocabulary_store: Option<Arc<dyn VoiceVocabularyStore>>,
    notifier: Option<Arc<dyn ConnectionNotifier>>,
    progress_interval: Duration,
    active_transcriptions: ActiveTakes,
    next_run: AtomicU64,
}

/// `Buffer.from(data, 'base64')` (`media.mjs`), as probed on Node: the string is read as UTF-16 code units cut to their low
/// byte (so U+013D is `=` and U+0141 is `A`); both alphabets, padding optional, characters outside the alphabet skipped, and
/// everything from the first `=` ignored; never an error.
pub(crate) fn node_base64(data: &str) -> Vec<u8> {
    let mut symbols: Vec<u8> = data
        .encode_utf16()
        .map(|unit| (unit & 0xff) as u8)
        .take_while(|byte| *byte != b'=')
        .filter_map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => Some(byte),
            b'-' => Some(b'+'),
            b'_' => Some(b'/'),
            _ => None,
        })
        .collect();
    // One leftover symbol carries no whole byte.
    if symbols.len() % 4 == 1 {
        symbols.pop();
    }
    let engine = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::RequireNone)
            .with_decode_allow_trailing_bits(true),
    );
    engine.decode(symbols).unwrap_or_default()
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn write_recording(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}

/// Removes the recording and the wav converted from it.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn remove_recording(path: &std::path::Path) {
    let _ = std::fs::remove_file(path);
    let _ = std::fs::remove_file(path.with_extension("wav"));
}

pub(crate) fn audio_extension(mime: &str) -> &'static str {
    let mime = mime.to_lowercase();
    if mime.contains("ogg") {
        "ogg"
    } else if mime.contains("wav") {
        "wav"
    } else if mime.contains("mp4") || mime.contains("m4a") {
        "m4a"
    } else {
        "webm"
    }
}

fn voice_domain_error(code: VoiceErrorCode, detail: impl Into<String>) -> CoreError {
    CoreError::DomainError { domain: "voice".into(), code: Some(code.as_str().into()), message: Some(detail.into().into()), detail: None }
}

fn voice_error(err: VoiceError) -> CoreError {
    voice_domain_error(err.code, err.detail)
}

fn voice_status_error(err: VoiceError) -> CoreError {
    CoreError::DomainError { domain: "voice".into(), code: None, message: Some(err.detail.into()), detail: None }
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

#[async_trait]
impl DomainService for VoiceService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        let value = match req.method.as_str() {
            "voice/getVoiceStatus" => self.setup.status().await.map_err(voice_status_error)?,
            "voice/toggleVoice" => {
                let enabled = req.params.get("enabled").and_then(Value::as_bool);
                // Without a thread there is no hint line to show the progress on.
                let result = match req.params.get("threadId").and_then(Value::as_str) {
                    Some(thread) => self.setup.toggle_with_hint(enabled, self.hints.hint_for(&ThreadId(thread.to_owned()))).await,
                    None => self.setup.toggle(enabled).await,
                };
                let mut status = self.setup.status().await.map_err(voice_status_error)?;
                status["result"] = result.to_json();
                status
            }
            "voice/setVoiceVocabulary" => {
                self.set_vocabulary(&req.params).await?;
                self.setup.status().await.map_err(voice_status_error)?
            }
            "voice/transcribeAudio" => {
                let thread = req.params.get("threadId").and_then(Value::as_str);
                let caller = match req.ctx.caller {
                    Caller::Connection(id) => Some(id),
                    Caller::Internal(_) => None,
                };
                self.transcribe_audio(req.params.get("input").unwrap_or(&Value::Null), thread, caller, &req.ctx.cancel).await?
            }
            "voice/prepareTranscription" if !self.pipeline.settings().enabled => {
                serde_json::json!({"ready": false, "code": VoiceErrorCode::Disabled.as_str(), "reason": VOICE_DISABLED})
            }
            "voice/prepareTranscription" => self.pipeline.prepare_transcription().await,
            _ => return Err(invalid("method", "voice/*")),
        };
        Ok(Reply::Value(value))
    }

    fn methods(&self) -> &'static [&'static str] {
        &[
            "voice/getVoiceStatus",
            "voice/toggleVoice",
            "voice/setVoiceVocabulary",
            "voice/transcribeAudio",
            "voice/prepareTranscription",
            VOICE_TRANSCRIPTION_CANCEL_METHOD,
        ]
    }

    fn accept_request(
        &self,
        method: Method,
        params: Option<&Value>,
        from: ConnectionId,
        connection_cancel: &CancellationToken,
    ) -> Option<(CancellationToken, RequestGuard)> {
        if method.as_str() != "voice/transcribeAudio" {
            return None;
        }
        let take_id = take_id_from_input(params.and_then(|p| p.get("input")))?;
        let (cancel, guard) = self.register_take(from, take_id, connection_cancel);
        Some((cancel, Box::new(guard)))
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        if method.as_str() == VOICE_TRANSCRIPTION_CANCEL_METHOD
            && let Some(take_id) = take_id_from_cancel(&params)
        {
            let tokens: Vec<CancellationToken> = self
                .active_transcriptions
                .lock()
                .unwrap()
                .get(&(from, take_id))
                .map(|entries| entries.iter().map(|(_, token)| token.clone()).collect())
                .unwrap_or_default();
            for token in tokens {
                token.cancel();
            }
        }
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `Buffer.from(data, 'base64')`: unpadded, URL-safe and whitespace-broken input decodes like the padded standard form.
    #[test]
    fn base64_is_read_as_nodes_buffer_reads_it() {
        // Every case below was run through `Buffer.from(s, 'base64').toString('hex')` on Node.
        let recorded: [(&str, &str); 28] = [
            ("aGk=", "6869"),
            ("aGk", "6869"),
            ("aGk==", "6869"),
            ("aGk=====", "6869"),
            ("aGk=garbage", "6869"),
            ("aGk=aGk=", "6869"),
            ("aG k=", "6869"),
            ("aG\nk=", "6869"),
            ("aG\u{2028}k", "6869"),
            ("aGk\0", "6869"),
            ("-_-_", "fbffbf"),
            ("+/+/", "fbffbf"),
            ("a", ""),
            ("Y", ""),
            ("aG", "68"),
            ("aG=k", "68"),
            ("a=Gk", ""),
            ("=aGk", ""),
            ("aGhp=bw", "686869"),
            ("aGhpb", "686869"),
            ("aGhpbG", "6868696c"),
            ("YQ=a", "61"),
            ("aG\u{13d}k=", "68"),
            ("aG\u{141}\u{142}k=", "686001"),
            ("\u{100}aGk", "6869"),
            ("aGk\u{e9}\u{e9}", "6869"),
            ("\u{1f600}aGk", ""),
            ("aG\u{100}\u{13d}k", "68"),
        ];
        for (text, hex) in recorded {
            let got: String = node_base64(text).iter().map(|byte| format!("{byte:02x}")).collect();
            assert_eq!(got, hex, "{text:?}");
        }
    }

    #[test]
    fn extension_follows_the_mime_type() {
        assert_eq!(audio_extension("audio/ogg; codecs=opus"), "ogg");
        assert_eq!(audio_extension("audio/x-wav"), "wav");
        assert_eq!(audio_extension("audio/mp4"), "m4a");
        assert_eq!(audio_extension("audio/webm"), "webm");
    }

    /// Defect caught: `voice/transcribeAudio` ignores `threadId` or `projectPath` and drops session vocabulary hints.
    #[tokio::test]
    async fn transcribe_audio_builds_and_forwards_session_prompt_hint() {
        use super::super::pipeline::tests::{FakeEngine, FakeTools, Fixed, install, manifest};
        use super::super::setup::{Missing, VoiceEnabledStore, VoiceInstaller};

        struct FixedPrompt(PromptContext);
        #[async_trait]
        impl SessionPromptSource for FixedPrompt {
            async fn prompt_context(&self, thread: &ThreadId) -> PromptContext {
                assert_eq!(thread.as_str(), "sess-42");
                self.0.clone()
            }
        }
        struct NoHints;
        impl ProgressHints for NoHints {
            fn hint_for(&self, _: &ThreadId) -> Arc<dyn ProgressHint> {
                struct Silent;
                #[async_trait]
                impl ProgressHint for Silent {
                    fn show(&self, _: String, _: Option<u8>) {}
                    async fn clear(&self) {}
                }
                Arc::new(Silent)
            }
        }
        struct Enabled;
        #[async_trait]
        impl VoiceEnabledStore for Enabled {
            async fn write_enabled(&self, _: bool, _: &(dyn Fn() -> bool + Send + Sync)) -> Result<bool, String> {
                Ok(true)
            }
        }
        struct NoInstall;
        #[async_trait]
        impl VoiceInstaller for NoInstall {
            async fn install(&self, _: Missing, _: Option<crate::model_install::ProgressSink>) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let engine = Arc::new(FakeEngine { text: "VoicePipeline 확인해줘".into(), ..Default::default() });
        let pipeline = Arc::new(VoicePipeline::new(
            dir.path().to_owned(),
            manifest(),
            Arc::new(Fixed(serde_json::json!({"enabled": true}))),
            engine.clone(),
            Arc::new(FakeTools::default()),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let setup = Arc::new(VoiceSetup::new(pipeline.clone(), Arc::new(Enabled), Arc::new(NoInstall)));
        let service = VoiceService::new(pipeline, setup, Arc::new(NoHints)).with_prompt_source(Arc::new(FixedPrompt(PromptContext {
            project_path: Some("/repo/mixdog-voice".into()),
            session_title: Some("Whisper 정확도".into()),
            recent_files: vec!["src/voice/whisper_server.rs".into()],
            recent_texts: vec!["`VoicePipeline`에서 beam_size 확인".into()],
        })));

        let reply = service
            .transcribe_audio(&serde_json::json!({"data": "YWJj", "mimeType": "audio/webm"}), Some("sess-42"), None, &CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(reply, Value::String("VoicePipeline 확인해줘".into()));
        let sent = engine.last_prompt.lock().unwrap().clone().expect("prompt forwarded");
        assert!(sent.contains("mixdog-voice"), "{sent}");
        assert!(sent.contains("VoicePipeline"), "{sent}");
        assert!(sent.contains("beam_size"), "{sent}");
    }

    struct NoHints;
    impl ProgressHints for NoHints {
        fn hint_for(&self, _: &ThreadId) -> Arc<dyn ProgressHint> {
            struct Silent;
            #[async_trait]
            impl ProgressHint for Silent {
                fn show(&self, _: String, _: Option<u8>) {}
                async fn clear(&self) {}
            }
            Arc::new(Silent)
        }
    }

    struct EnabledStore;
    #[async_trait]
    impl super::super::setup::VoiceEnabledStore for EnabledStore {
        async fn write_enabled(&self, _: bool, _: &(dyn Fn() -> bool + Send + Sync)) -> Result<bool, String> {
            Ok(true)
        }
    }

    struct NoopInstaller;
    #[async_trait]
    impl super::super::setup::VoiceInstaller for NoopInstaller {
        async fn install(&self, _: super::super::setup::Missing, _: Option<crate::model_install::ProgressSink>) -> Result<(), String> {
            Ok(())
        }
    }

    struct RecordingNotifier {
        sent: StdMutex<Vec<(ConnectionId, String, Value)>>,
        seen: Arc<tokio::sync::Notify>,
    }
    impl ConnectionNotifier for RecordingNotifier {
        fn notify(&self, to: ConnectionId, method: Method, params: Value) -> Result<(), CoreError> {
            self.sent.lock().unwrap().push((to, method.as_str().to_owned(), params));
            self.seen.notify_one();
            Ok(())
        }
    }

    fn test_voice_service(dir: &std::path::Path, engine: Arc<dyn super::super::pipeline::WhisperEngine>) -> VoiceService {
        use super::super::pipeline::tests::{FakeTools, Fixed, install, manifest};

        install(dir);
        let pipeline = Arc::new(VoicePipeline::new(
            dir.to_owned(),
            manifest(),
            Arc::new(Fixed(serde_json::json!({"enabled": true}))),
            engine,
            Arc::new(FakeTools::default()),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let setup = Arc::new(VoiceSetup::new(pipeline.clone(), Arc::new(EnabledStore), Arc::new(NoopInstaller)));
        VoiceService::new(pipeline, setup, Arc::new(NoHints))
    }

    fn transcribe_request_with_take(conn_id: u64, thread_id: Option<&str>, take_id: Option<&str>) -> CoreRequest {
        use mixdog_core_api::CallContext;
        use mixdog_protocol::Origin;

        let mut input = serde_json::json!({"data": "YWJj", "mimeType": "audio/webm"});
        if let Some(take) = take_id {
            input["takeId"] = Value::String(take.to_owned());
        }
        let mut params = serde_json::json!({"input": input});
        if let Some(id) = thread_id {
            params["threadId"] = Value::String(id.to_owned());
        }
        CoreRequest {
            method: Method("voice/transcribeAudio"),
            params,
            op: None,
            ctx: CallContext::connection(ConnectionId(conn_id), Origin::Relay, CancellationToken::new()),
        }
    }

    fn transcribe_request(conn_id: u64, thread_id: Option<&str>) -> CoreRequest {
        transcribe_request_with_take(conn_id, thread_id, None)
    }

    /// Defect caught: `voice/transcribeAudio` either emitted no progress signal (letting the phone's
    /// call deadline kill active work) or fired on a plain timer even when the engine was silent/hung.
    #[tokio::test]
    async fn transcribe_audio_emits_progress_only_on_real_liveness_and_stops_on_completion() {
        use tokio::sync::Notify;

        use super::super::pipeline::{Liveness, ServerContract, VoiceError, WhisperEngine};

        struct GatedEngine {
            started: Arc<Notify>,
            pulse_now: Arc<Notify>,
            release: Arc<Notify>,
            pulse_enabled: bool,
        }
        #[async_trait]
        impl WhisperEngine for GatedEngine {
            async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
                Ok(())
            }
            async fn transcribe(&self, _: &std::path::Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
                Ok("unused".into())
            }
            async fn transcribe_with_liveness(&self, _: &std::path::Path, _: Option<&str>, _: Option<&str>, liveness: &Liveness) -> Result<String, VoiceError> {
                self.started.notify_one();
                if self.pulse_enabled {
                    self.pulse_now.notified().await;
                    liveness.pulse();
                }
                self.release.notified().await;
                Ok("still working".into())
            }
        }

        // 1. Real liveness pulse emits `voice/transcription/progress` and stops once the take finishes.
        let dir = tempfile::tempdir().unwrap();
        let started = Arc::new(Notify::new());
        let pulse_now = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let progress_seen = Arc::new(Notify::new());
        let notifier = Arc::new(RecordingNotifier { sent: StdMutex::new(Vec::new()), seen: progress_seen.clone() });
        let service = Arc::new(
            test_voice_service(
                dir.path(),
                Arc::new(GatedEngine { started: started.clone(), pulse_now: pulse_now.clone(), release: release.clone(), pulse_enabled: true }),
            )
            .with_notifier(notifier.clone())
            .with_progress_interval(Duration::from_millis(10)),
        );

        let call = tokio::spawn({
            let service = service.clone();
            async move { service.call(transcribe_request(7, None)).await }
        });

        started.notified().await;
        assert!(notifier.sent.lock().unwrap().is_empty(), "no progress ping before real liveness arrives");
        pulse_now.notify_one();
        progress_seen.notified().await;
        let first_count = {
            let notes = notifier.sent.lock().unwrap();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].0, ConnectionId(7));
            assert_eq!(notes[0].1, VOICE_TRANSCRIPTION_PROGRESS_METHOD);
            assert_eq!(notes[0].2, serde_json::json!({"phase": "transcribing"}));
            notes.len()
        };

        release.notify_one();
        let reply = call.await.unwrap().unwrap();
        match reply {
            Reply::Value(value) => assert_eq!(value, Value::String("still working".into())),
            Reply::Subscribe(_) => panic!("expected value reply"),
        }
        let after_done = notifier.sent.lock().unwrap().len();
        assert_eq!(after_done, first_count);

        // 2. A silent/hung engine must emit ZERO progress pings even as time advances far past the interval.
        let silent_dir = tempfile::tempdir().unwrap();
        let silent_started = Arc::new(Notify::new());
        let silent_release = Arc::new(Notify::new());
        let silent_notifier = Arc::new(RecordingNotifier { sent: StdMutex::new(Vec::new()), seen: Arc::new(Notify::new()) });
        let silent_service = Arc::new(
            test_voice_service(
                silent_dir.path(),
                Arc::new(GatedEngine {
                    started: silent_started.clone(),
                    pulse_now: Arc::new(Notify::new()),
                    release: silent_release.clone(),
                    pulse_enabled: false,
                }),
            )
            .with_notifier(silent_notifier.clone())
            .with_progress_interval(Duration::from_millis(10)),
        );
        let silent_call = tokio::spawn({
            let service = silent_service.clone();
            async move { service.call(transcribe_request(8, None)).await }
        });
        silent_started.notified().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        assert!(silent_notifier.sent.lock().unwrap().is_empty(), "silent engine must never emit plain-timer progress pings");
        silent_release.notify_one();
        let _ = silent_call.await.unwrap().unwrap();
    }

    /// Defect caught: a hung prompt-context read kept resetting the phone's call deadline with plain-timer pings.
    #[tokio::test]
    async fn silent_prompt_context_read_emits_no_fake_progress_pings() {
        use tokio::sync::Notify;

        use super::super::pipeline::tests::FakeEngine;

        struct GatedPrompt {
            started: Arc<Notify>,
            release: Arc<Notify>,
        }
        #[async_trait]
        impl SessionPromptSource for GatedPrompt {
            async fn prompt_context(&self, _: &ThreadId) -> PromptContext {
                self.started.notify_one();
                self.release.notified().await;
                PromptContext::default()
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let prompt_started = Arc::new(Notify::new());
        let prompt_release = Arc::new(Notify::new());
        let progress_seen = Arc::new(Notify::new());
        let notifier = Arc::new(RecordingNotifier { sent: StdMutex::new(Vec::new()), seen: progress_seen.clone() });
        let service = Arc::new(
            test_voice_service(dir.path(), Arc::new(FakeEngine { text: "after prompt".into(), ..Default::default() }))
                .with_prompt_source(Arc::new(GatedPrompt { started: prompt_started.clone(), release: prompt_release.clone() }))
                .with_notifier(notifier.clone())
                .with_progress_interval(Duration::from_millis(10)),
        );

        let call = tokio::spawn({
            let service = service.clone();
            async move { service.call(transcribe_request(9, Some("sess-1"))).await }
        });

        prompt_started.notified().await;
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::task::yield_now().await;
        assert!(notifier.sent.lock().unwrap().is_empty(), "stalled prompt read must emit no fake progress pings");

        prompt_release.notify_one();
        let reply = call.await.unwrap().unwrap();
        match reply {
            Reply::Value(value) => assert_eq!(value, Value::String("after prompt".into())),
            Reply::Subscribe(_) => panic!("expected value reply"),
        }
    }

    /// Defect caught: `voice/transcription/cancel` does not stop server-side inference in flight for that caller.
    #[tokio::test]
    async fn transcribe_audio_cancel_notification_aborts_in_flight_work() {
        use tokio::sync::Notify;

        use super::super::pipeline::{ServerContract, VoiceError, WhisperEngine};

        struct DroppableEngine {
            started: Arc<Notify>,
            dropped: Arc<Notify>,
        }
        #[async_trait]
        impl WhisperEngine for DroppableEngine {
            async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
                Ok(())
            }
            async fn transcribe(&self, _: &std::path::Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
                struct OnDrop(Arc<Notify>);
                impl Drop for OnDrop {
                    fn drop(&mut self) {
                        self.0.notify_one();
                    }
                }
                let _guard = OnDrop(self.dropped.clone());
                self.started.notify_one();
                std::future::pending::<()>().await;
                unreachable!()
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let started = Arc::new(Notify::new());
        let dropped = Arc::new(Notify::new());
        let service = Arc::new(test_voice_service(dir.path(), Arc::new(DroppableEngine { started: started.clone(), dropped: dropped.clone() })));

        let call = tokio::spawn({
            let service = service.clone();
            async move { service.call(transcribe_request_with_take(11, None, Some("take-11"))).await }
        });

        started.notified().await;
        // Cancel from another connection, without takeId, or for an unknown takeId must do nothing.
        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-11"}), ConnectionId(99));
        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({}), ConnectionId(11));
        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-unknown"}), ConnectionId(11));
        tokio::task::yield_now().await;
        assert!(!call.is_finished(), "unrelated or unknown cancel must not abort this transcription");

        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-11"}), ConnectionId(11));
        dropped.notified().await;
        let err = call.await.unwrap().unwrap_err();
        match err {
            CoreError::DomainError { domain, code, .. } => {
                assert_eq!(&*domain, "voice");
                assert_eq!(code.as_deref(), Some(VoiceErrorCode::Cancelled.as_str()));
            }
            other => panic!("expected voice DomainError(VOICE_CANCELLED), got {other:?}"),
        }
        // Cancelling a finished take does nothing.
        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-11"}), ConnectionId(11));
    }

    /// Defect caught: keying active transcriptions by connection alone let cancelling take A kill concurrent take B
    /// on the same connection, and let cancelling a queued take kill the running take instead of itself.
    #[tokio::test]
    async fn transcribe_audio_cancel_only_aborts_addressed_take_not_concurrent_or_running_peer() {
        use std::sync::atomic::AtomicUsize;
        use tokio::sync::Notify;

        use super::super::pipeline::{ServerContract, VoiceError, WhisperEngine};

        struct IndexedEngine {
            calls: AtomicUsize,
            started: Vec<Arc<Notify>>,
            releases: Vec<Arc<Notify>>,
            dropped: Vec<Arc<Notify>>,
        }
        #[async_trait]
        impl WhisperEngine for IndexedEngine {
            async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
                Ok(())
            }
            async fn transcribe(&self, _: &std::path::Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
                let idx = self.calls.fetch_add(1, Ordering::SeqCst);
                struct OnDrop(Arc<Notify>);
                impl Drop for OnDrop {
                    fn drop(&mut self) {
                        self.0.notify_one();
                    }
                }
                let _guard = OnDrop(self.dropped[idx].clone());
                self.started[idx].notify_one();
                self.releases[idx].notified().await;
                Ok(format!("take-{idx}"))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let started: Vec<_> = (0..3).map(|_| Arc::new(Notify::new())).collect();
        let releases: Vec<_> = (0..3).map(|_| Arc::new(Notify::new())).collect();
        let dropped: Vec<_> = (0..3).map(|_| Arc::new(Notify::new())).collect();
        let engine = Arc::new(IndexedEngine { calls: AtomicUsize::new(0), started: started.clone(), releases: releases.clone(), dropped: dropped.clone() });
        let service = Arc::new(test_voice_service(dir.path(), engine.clone()));

        // 1. Two concurrent takes on the same connection (different sessions): cancelling A leaves B running.
        let call_a = tokio::spawn({
            let service = service.clone();
            async move { service.call(transcribe_request_with_take(21, Some("sess-a"), Some("take-a"))).await }
        });
        started[0].notified().await;
        let call_b = tokio::spawn({
            let service = service.clone();
            async move { service.call(transcribe_request_with_take(21, Some("sess-b"), Some("take-b"))).await }
        });
        started[1].notified().await;

        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-a"}), ConnectionId(21));
        dropped[0].notified().await;
        match call_a.await.unwrap().unwrap_err() {
            CoreError::DomainError { domain, code, .. } => {
                assert_eq!(&*domain, "voice");
                assert_eq!(code.as_deref(), Some(VoiceErrorCode::Cancelled.as_str()));
            }
            other => panic!("expected take-a cancelled, got {other:?}"),
        }
        tokio::task::yield_now().await;
        assert!(!call_b.is_finished(), "cancelling take-a must not cancel concurrent take-b");
        releases[1].notify_one();
        match call_b.await.unwrap().unwrap() {
            Reply::Value(value) => assert_eq!(value, Value::String("take-1".into())),
            Reply::Subscribe(_) => panic!("expected value reply"),
        }

        // 2. Queued take accepted via accept_request while another take is running: cancelling the queued take
        // leaves the running take intact, and the queued take returns VOICE_CANCELLED without invoking Whisper.
        let conn_cancel = CancellationToken::new();
        let req_c_params = serde_json::json!({"input": {"data": "YWJj", "mimeType": "audio/webm", "takeId": "take-c"}});
        let req_d_params = serde_json::json!({"input": {"data": "YWJj", "mimeType": "audio/webm", "takeId": "take-d"}});
        let (token_c, _guard_c) =
            service.accept_request(Method("voice/transcribeAudio"), Some(&req_c_params), ConnectionId(21), &conn_cancel).expect("take-c registered on accept");
        let (token_d, _guard_d) = service
            .accept_request(Method("voice/transcribeAudio"), Some(&req_d_params), ConnectionId(21), &conn_cancel)
            .expect("take-d registered on accept while queued");

        let mut req_c = transcribe_request_with_take(21, None, Some("take-c"));
        req_c.ctx.cancel = token_c;
        let call_c = tokio::spawn({
            let service = service.clone();
            async move { service.call(req_c).await }
        });
        started[2].notified().await;

        // Cancel take-d while it has not entered call() yet.
        service.notify(Method(VOICE_TRANSCRIPTION_CANCEL_METHOD), serde_json::json!({"takeId": "take-d"}), ConnectionId(21));
        tokio::task::yield_now().await;
        assert!(!call_c.is_finished(), "cancelling queued take-d must not cancel running take-c");

        releases[2].notify_one();
        match call_c.await.unwrap().unwrap() {
            Reply::Value(value) => assert_eq!(value, Value::String("take-2".into())),
            Reply::Subscribe(_) => panic!("expected value reply"),
        }

        let mut req_d = transcribe_request_with_take(21, None, Some("take-d"));
        req_d.ctx.cancel = token_d;
        match service.call(req_d).await.unwrap_err() {
            CoreError::DomainError { domain, code, .. } => {
                assert_eq!(&*domain, "voice");
                assert_eq!(code.as_deref(), Some(VoiceErrorCode::Cancelled.as_str()));
            }
            other => panic!("expected queued take-d cancelled, got {other:?}"),
        }
        assert_eq!(engine.calls.load(Ordering::SeqCst), 3, "cancelled queued take-d must not invoke engine");
    }

    /// Defect caught: `voice/transcribeAudio` and `voice/prepareTranscription` dropped or changed closed voice error
    /// codes, forcing clients back to matching English error text.
    #[tokio::test]
    async fn transcribe_audio_reports_closed_voice_error_codes() {
        use super::super::pipeline::tests::{FakeEngine, FakeTools, Fixed, install, manifest};
        use super::super::pipeline::{AudioTools, ServerContract, VoiceError, WhisperEngine};

        fn assert_voice_code(err: CoreError, expected: VoiceErrorCode) {
            match err {
                CoreError::DomainError { domain, code, message, .. } => {
                    assert_eq!(&*domain, "voice");
                    assert_eq!(code.as_deref(), Some(expected.as_str()), "detail: {message:?}");
                    assert!(message.as_deref().is_some_and(|m| !m.is_empty()), "expected diagnostic detail");
                }
                other => panic!("expected voice DomainError({}), got {other:?}", expected.as_str()),
            }
        }

        fn make_service(dir: &std::path::Path, installed: bool, section: Value, tools: Arc<dyn AudioTools>, engine: Arc<dyn WhisperEngine>) -> VoiceService {
            if installed {
                install(dir);
            }
            let pipeline =
                Arc::new(VoicePipeline::new(dir.to_owned(), manifest(), Arc::new(Fixed(section)), engine, tools, mixdog_rt::testing::tokens().durability_io));
            let setup = Arc::new(VoiceSetup::new(pipeline.clone(), Arc::new(EnabledStore), Arc::new(NoopInstaller)));
            VoiceService::new(pipeline, setup, Arc::new(NoHints))
        }

        // Disabled voice returns VOICE_DISABLED for both transcribeAudio and prepareTranscription.
        let dir = tempfile::tempdir().unwrap();
        let disabled = make_service(dir.path(), true, serde_json::json!({"enabled": false}), Arc::new(FakeTools::default()), Arc::new(FakeEngine::default()));
        assert_voice_code(disabled.call(transcribe_request(1, None)).await.unwrap_err(), VoiceErrorCode::Disabled);
        let prepare_req = CoreRequest {
            method: Method("voice/prepareTranscription"),
            params: serde_json::json!({}),
            op: None,
            ctx: mixdog_core_api::CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Relay, CancellationToken::new()),
        };
        match disabled.call(prepare_req).await.unwrap() {
            Reply::Value(value) => {
                assert_eq!(value["ready"], false);
                assert_eq!(value["code"], VoiceErrorCode::Disabled.as_str());
            }
            Reply::Subscribe(_) => panic!("expected value reply"),
        }

        // Missing runtime returns VOICE_RUNTIME_NOT_INSTALLED.
        let missing_dir = tempfile::tempdir().unwrap();
        let missing =
            make_service(missing_dir.path(), false, serde_json::json!({"enabled": true}), Arc::new(FakeTools::default()), Arc::new(FakeEngine::default()));
        assert_voice_code(missing.call(transcribe_request(2, None)).await.unwrap_err(), VoiceErrorCode::RuntimeNotInstalled);

        // Empty payload and ffmpeg conversion failure both return VOICE_CONVERSION_FAILED.
        struct FailingTools;
        #[async_trait]
        impl AudioTools for FailingTools {
            async fn convert_to_wav(
                &self,
                _: &std::path::Path,
                _: &std::path::Path,
                _: &std::path::Path,
                _: crate::voice::pipeline::WavSpec,
                _: &CancellationToken,
            ) -> Result<(), VoiceError> {
                Err(VoiceError::conversion_failed("ffmpeg exit 1"))
            }
            async fn probe_duration_sec(&self, _: &std::path::Path, _: &CancellationToken) -> Option<f64> {
                None
            }
        }
        let conv_dir = tempfile::tempdir().unwrap();
        let conv = make_service(conv_dir.path(), true, serde_json::json!({"enabled": true}), Arc::new(FailingTools), Arc::new(FakeEngine::default()));
        let empty_req = CoreRequest {
            method: Method("voice/transcribeAudio"),
            params: serde_json::json!({"input": {"data": "", "mimeType": "audio/webm"}}),
            op: None,
            ctx: mixdog_core_api::CallContext::connection(ConnectionId(3), mixdog_protocol::Origin::Relay, CancellationToken::new()),
        };
        assert_voice_code(conv.call(empty_req).await.unwrap_err(), VoiceErrorCode::ConversionFailed);
        assert_voice_code(conv.call(transcribe_request(3, None)).await.unwrap_err(), VoiceErrorCode::ConversionFailed);

        // Over-limit file size and duration return VOICE_RECORDING_TOO_LARGE and VOICE_RECORDING_TOO_LONG.
        let size_dir = tempfile::tempdir().unwrap();
        let over_size = make_service(
            size_dir.path(),
            true,
            serde_json::json!({"enabled": true, "transcription": {"maxFileSizeMB": 0.000001}}),
            Arc::new(FakeTools::default()),
            Arc::new(FakeEngine::default()),
        );
        assert_voice_code(over_size.call(transcribe_request(4, None)).await.unwrap_err(), VoiceErrorCode::RecordingTooLarge);

        let dur_dir = tempfile::tempdir().unwrap();
        let over_dur = make_service(
            dur_dir.path(),
            true,
            serde_json::json!({"enabled": true, "transcription": {"maxDurationSec": 10}}),
            Arc::new(FakeTools { duration: Some(12.0), ..Default::default() }),
            Arc::new(FakeEngine::default()),
        );
        assert_voice_code(over_dur.call(transcribe_request(5, None)).await.unwrap_err(), VoiceErrorCode::RecordingTooLong);

        // Inference timeout and generic backend failure return VOICE_TRANSCRIPTION_TIMED_OUT and VOICE_TRANSCRIPTION_FAILED.
        struct ErrorEngine(VoiceError);
        #[async_trait]
        impl WhisperEngine for ErrorEngine {
            async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
                Ok(())
            }
            async fn transcribe(&self, _: &std::path::Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
                Err(self.0.clone())
            }
        }
        let timeout_dir = tempfile::tempdir().unwrap();
        let timed_out = make_service(
            timeout_dir.path(),
            true,
            serde_json::json!({"enabled": true}),
            Arc::new(FakeTools::default()),
            Arc::new(ErrorEngine(VoiceError::timed_out("whisper-server /inference timed out after 30s"))),
        );
        assert_voice_code(timed_out.call(transcribe_request(6, None)).await.unwrap_err(), VoiceErrorCode::TimedOut);

        let fail_dir = tempfile::tempdir().unwrap();
        let failed = make_service(
            fail_dir.path(),
            true,
            serde_json::json!({"enabled": true}),
            Arc::new(FakeTools::default()),
            Arc::new(ErrorEngine(VoiceError::transcription_failed("whisper-server /inference HTTP 500"))),
        );
        assert_voice_code(failed.call(transcribe_request(7, None)).await.unwrap_err(), VoiceErrorCode::TranscriptionFailed);
    }
}

impl VoiceService {
    pub fn new(pipeline: Arc<VoicePipeline>, setup: Arc<VoiceSetup>, hints: Arc<dyn ProgressHints>) -> Self {
        Self {
            pipeline,
            setup,
            hints,
            prompt_source: Arc::new(NoPromptSource),
            vocabulary_store: None,
            notifier: None,
            progress_interval: TRANSCRIPTION_PROGRESS_INTERVAL,
            active_transcriptions: Arc::new(StdMutex::new(HashMap::new())),
            next_run: AtomicU64::new(1),
        }
    }

    fn register_take(&self, conn: ConnectionId, take_id: String, parent: &CancellationToken) -> (CancellationToken, TakeGuard) {
        let cancel = parent.child_token();
        let run_id = self.next_run.fetch_add(1, Ordering::SeqCst);
        let key = (conn, take_id);
        self.active_transcriptions.lock().unwrap().entry(key.clone()).or_default().push((run_id, cancel.clone()));
        let guard = TakeGuard { active: Arc::clone(&self.active_transcriptions), key, run_id };
        (cancel, guard)
    }

    pub fn with_prompt_source(mut self, prompt_source: Arc<dyn SessionPromptSource>) -> Self {
        self.prompt_source = prompt_source;
        self
    }

    pub fn with_notifier(mut self, notifier: Arc<dyn ConnectionNotifier>) -> Self {
        self.notifier = Some(notifier);
        self
    }

    pub fn with_vocabulary_store(mut self, store: Arc<dyn VoiceVocabularyStore>) -> Self {
        self.vocabulary_store = Some(store);
        self
    }

    /// Saves the entered lines, trimmed, without the blank ones; repeats stay as entered and the fit skips them.
    async fn set_vocabulary(&self, params: &Value) -> Result<(), CoreError> {
        let terms = params
            .get("terms")
            .and_then(Value::as_array)
            .and_then(|lines| lines.iter().map(|line| line.as_str().map(str::trim)).collect::<Option<Vec<&str>>>())
            .ok_or_else(|| invalid("/terms", "an array of strings"))?;
        let store = self
            .vocabulary_store
            .as_ref()
            .ok_or_else(|| voice_status_error(VoiceError::transcription_failed("the dictation vocabulary cannot be saved on this host")))?;
        let terms = terms.into_iter().filter(|term| !term.is_empty()).map(str::to_owned).collect();
        store.write_vocabulary(terms).await.map_err(|detail| voice_status_error(VoiceError::transcription_failed(detail)))
    }

    #[cfg(test)]
    pub(crate) fn with_progress_interval(mut self, interval: Duration) -> Self {
        self.progress_interval = interval;
        self
    }

    async fn run_with_progress<F, T>(
        &self,
        caller: Option<ConnectionId>,
        cancel: &CancellationToken,
        mut liveness_rx: tokio::sync::watch::Receiver<u64>,
        work: F,
    ) -> Result<T, CoreError>
    where
        F: std::future::Future<Output = Result<T, CoreError>>,
    {
        let mut work = std::pin::pin!(work);
        let Some((conn, notifier)) = caller.zip(self.notifier.as_ref()) else {
            return tokio::select! {
                result = &mut work => result,
                () = cancel.cancelled() => Err(voice_domain_error(VoiceErrorCode::Cancelled, "transcription cancelled")),
            };
        };
        let min_interval = self.progress_interval;
        let mut last_sent: Option<tokio::time::Instant> = None;
        let mut pending_pulse = false;
        let mut liveness_open = true;
        loop {
            let next_send = match (pending_pulse, last_sent) {
                (true, Some(sent)) => Some(sent + min_interval),
                _ => None,
            };
            tokio::select! {
                result = &mut work => return result,
                () = cancel.cancelled() => return Err(voice_domain_error(VoiceErrorCode::Cancelled, "transcription cancelled")),
                changed = liveness_rx.changed(), if liveness_open => match changed {
                    Ok(()) => {
                        let now = tokio::time::Instant::now();
                        if last_sent.is_none_or(|sent| now.saturating_duration_since(sent) >= min_interval) {
                            let _ = notifier.notify(
                                conn,
                                Method(VOICE_TRANSCRIPTION_PROGRESS_METHOD),
                                serde_json::json!({ "phase": "transcribing" }),
                            );
                            last_sent = Some(now);
                            pending_pulse = false;
                        } else {
                            pending_pulse = true;
                        }
                    }
                    Err(_) => liveness_open = false,
                },
                () = async {
                    match next_send {
                        Some(deadline) => mixdog_rt::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                }, if next_send.is_some() => {
                    let _ = notifier.notify(
                        conn,
                        Method(VOICE_TRANSCRIPTION_PROGRESS_METHOD),
                        serde_json::json!({ "phase": "transcribing" }),
                    );
                    last_sent = Some(tokio::time::Instant::now());
                    pending_pulse = false;
                }
            }
        }
    }

    async fn transcribe_audio(
        &self,
        input: &Value,
        thread_id: Option<&str>,
        caller: Option<ConnectionId>,
        parent_cancel: &CancellationToken,
    ) -> Result<Value, CoreError> {
        if parent_cancel.is_cancelled() {
            return Err(voice_domain_error(VoiceErrorCode::Cancelled, "transcription cancelled"));
        }
        let generation = self.setup.off_generation();
        self.require_dictation_enabled(generation)?;
        let data = input.get("data").and_then(Value::as_str).unwrap_or("");
        if data.is_empty() {
            return Err(voice_domain_error(VoiceErrorCode::ConversionFailed, "transcribeAudio: audio payload is required"));
        }
        if data.len() > MAX_PAYLOAD_CHARS {
            return Err(voice_domain_error(VoiceErrorCode::RecordingTooLarge, "transcribeAudio: recording too large"));
        }
        let mime = input.get("mimeType").and_then(Value::as_str).unwrap_or("audio/webm");
        let bytes = node_base64(data);
        let path = std::env::temp_dir().join(format!("mixdog-dictation-{}-{}.{}", std::process::id(), uuid::Uuid::new_v4().simple(), audio_extension(mime)));
        let lane = self.pipeline.lane();
        let (cancel, _active) = match caller.zip(take_id_from_input(Some(input))) {
            Some((conn, take_id)) => {
                let already_registered = self.active_transcriptions.lock().unwrap().contains_key(&(conn, take_id.clone()));
                if already_registered {
                    (parent_cancel.child_token(), None)
                } else {
                    let (token, guard) = self.register_take(conn, take_id, parent_cancel);
                    (token, Some(guard))
                }
            }
            None => (parent_cancel.child_token(), None),
        };

        let fallback_project = input.get("projectPath").and_then(Value::as_str).filter(|p| !p.trim().is_empty()).map(str::to_owned);
        let cleanup_path = path.clone();
        let (liveness, liveness_rx) = Liveness::new();
        let outcome = self
            .run_with_progress(caller, &cancel, liveness_rx, async {
                let target = path.clone();
                io_on_lane(lane, move || write_recording(&target, &bytes))
                    .await
                    .map_err(|e| voice_domain_error(VoiceErrorCode::TranscriptionFailed, e.to_string()))?;
                let mut prompt_context = match thread_id.filter(|id| !id.trim().is_empty()) {
                    Some(id) => self.prompt_source.prompt_context(&ThreadId(id.to_owned())).await,
                    None => PromptContext::default(),
                };
                if prompt_context.project_path.is_none() {
                    prompt_context.project_path = fallback_project;
                }
                let prompt = build_prompt_hint(&prompt_context, &self.pipeline.settings().vocabulary);
                let attachment = format!("dictation-{}", uuid::Uuid::new_v4());
                struct ForgetOnDrop<'a>(&'a VoicePipeline, &'a str);
                impl Drop for ForgetOnDrop<'_> {
                    fn drop(&mut self) {
                        self.0.forget_attachment(self.1);
                    }
                }
                let _forget = ForgetOnDrop(&self.pipeline, &attachment);
                let result = match self.require_dictation_enabled(generation) {
                    Ok(()) => self
                        .pipeline
                        .transcribe_with_prompt_and_liveness(&path, Some(&attachment), prompt.as_deref(), &cancel, &liveness)
                        .await
                        .map_err(voice_error),
                    Err(error) => Err(error),
                };
                let remove_path = path.clone();
                let _ = on_lane(lane, move || remove_recording(&remove_path)).await;
                drop(_forget);
                result
            })
            .await;

        if cancel.is_cancelled() {
            let _ = on_lane(lane, move || remove_recording(&cleanup_path)).await;
            return Err(voice_domain_error(VoiceErrorCode::Cancelled, "transcription cancelled"));
        }
        let text = outcome?;
        self.require_dictation_enabled(generation)?;
        Ok(Value::String(text.unwrap_or_default()))
    }

    fn require_dictation_enabled(&self, generation: u64) -> Result<(), CoreError> {
        if self.pipeline.settings().enabled && self.setup.off_generation() == generation {
            Ok(())
        } else {
            Err(voice_domain_error(VoiceErrorCode::Disabled, VOICE_DISABLED))
        }
    }
}

const VOICE_DISABLED: &str = "Voice transcription is turned off. Turn it on in Extensions to dictate.";
