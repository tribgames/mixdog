//! Audio → text: size and duration gates, transcript cache, one whisper-ready wav per
//! attachment, then the managed whisper server. Serialisation of transcriptions is the
//! protocol's `global("voice")` scope (queue of one), not a queue here.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use async_trait::async_trait;
use mixdog_rt::{DurabilityIo, Scope, Scoped};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::cleanup::clean_transcript;
use super::language::{device_language, resolve_whisper_language};
use super::runtime::{RuntimeManifest, VoiceRuntime, VoiceRuntimeInfo, digest_matches, resolve_voice_runtime, voice_runtime_info};
use super::single_flight::SingleFlight;
use super::wav::{NoPcmData, ONSET_SILENCE_SECONDS, has_samples, prepend_wav_silence};
use crate::lane::on_lane;

/// Closed set of voice failure codes reported to clients.
/// Clients map these codes to localized one-line notices; `VoiceError::detail` is diagnostic text only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceErrorCode {
    TimedOut,
    RecordingTooLong,
    RecordingTooLarge,
    ConversionFailed,
    RuntimeNotInstalled,
    Disabled,
    Cancelled,
    TranscriptionFailed,
}

impl VoiceErrorCode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TimedOut => "VOICE_TRANSCRIPTION_TIMED_OUT",
            Self::RecordingTooLong => "VOICE_RECORDING_TOO_LONG",
            Self::RecordingTooLarge => "VOICE_RECORDING_TOO_LARGE",
            Self::ConversionFailed => "VOICE_CONVERSION_FAILED",
            Self::RuntimeNotInstalled => "VOICE_RUNTIME_NOT_INSTALLED",
            Self::Disabled => "VOICE_DISABLED",
            Self::Cancelled => "VOICE_CANCELLED",
            Self::TranscriptionFailed => "VOICE_TRANSCRIPTION_FAILED",
        }
    }
}

/// A coded voice failure with diagnostic detail text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceError {
    pub code: VoiceErrorCode,
    pub detail: String,
}

pub(crate) const VOICE_RECORDING_TOO_LARGE: &str = "Recording is too large to transcribe.";
pub(crate) const VOICE_RECORDING_TOO_LONG: &str = "Recording is too long to transcribe.";

impl VoiceError {
    pub fn new(code: VoiceErrorCode, detail: impl Into<String>) -> Self {
        Self { code, detail: detail.into() }
    }

    pub fn timed_out(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::TimedOut, detail)
    }

    pub fn recording_too_long(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::RecordingTooLong, detail)
    }

    pub fn recording_too_large(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::RecordingTooLarge, detail)
    }

    pub fn conversion_failed(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::ConversionFailed, detail)
    }

    pub fn runtime_not_installed(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::RuntimeNotInstalled, detail)
    }

    pub fn disabled(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::Disabled, detail)
    }

    pub fn cancelled(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::Cancelled, detail)
    }

    pub fn transcription_failed(detail: impl Into<String>) -> Self {
        Self::new(VoiceErrorCode::TranscriptionFailed, detail)
    }
}

impl std::fmt::Display for VoiceError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for VoiceError {}

/// The `voice` section of the config.
#[derive(Clone, Debug, PartialEq)]
pub struct VoiceSettings {
    pub enabled: bool,
    pub language: Option<String>,
    pub max_file_size_mb: f64,
    pub max_duration_sec: f64,
    pub thread_count: Option<usize>,
    pub sample_rate: u32,
    pub channels: u32,
    /// The user's dictation vocabulary, one term per entry, top priority first.
    pub vocabulary: Vec<String>,
}

impl VoiceSettings {
    pub fn from_section(section: &Value) -> Self {
        let transcription = section.get("transcription");
        let number = |key: &str| transcription.and_then(|t| t.get(key)).and_then(Value::as_f64);
        Self {
            enabled: section.get("enabled") == Some(&Value::Bool(true)),
            language: section.get("language").and_then(Value::as_str).map(str::to_owned),
            max_file_size_mb: number("maxFileSizeMB").unwrap_or(0.0),
            max_duration_sec: number("maxDurationSec").unwrap_or(0.0),
            thread_count: number("threadCount").map(|n| n.max(1.0) as usize),
            sample_rate: number("sampleRate").map_or(16000, |n| n as u32),
            channels: number("channels").map_or(1, |n| n as u32),
            vocabulary: section
                .get("vocabulary")
                .and_then(Value::as_array)
                .map(|terms| terms.iter().filter_map(Value::as_str).map(str::to_owned).collect())
                .unwrap_or_default(),
        }
    }

    /// Configured whisper thread count, else a quarter of the cores (at least one).
    pub fn whisper_threads(&self) -> usize {
        self.thread_count.unwrap_or_else(|| {
            let cpus = std::thread::available_parallelism().map_or(2, |n| n.get());
            cpus.div_ceil(4).max(1)
        })
    }
}

/// The exact whisper-server contract: a running server matches it or is replaced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerContract {
    pub server_cmd: PathBuf,
    pub model_path: PathBuf,
    pub thread_count: usize,
    pub host: String,
    pub backend: Option<String>,
    /// The Silero VAD weight the server cuts non-speech with; `None` decodes takes whole.
    pub vad_model: Option<PathBuf>,
}

/// Real-work liveness pulse channel: producers call [`Liveness::pulse`] only when
/// concrete work progresses (stage completion, child process output, response bytes).
#[derive(Clone)]
pub struct Liveness(Arc<tokio::sync::watch::Sender<u64>>);

impl Liveness {
    pub fn new() -> (Self, tokio::sync::watch::Receiver<u64>) {
        let (tx, rx) = tokio::sync::watch::channel(0u64);
        (Self(Arc::new(tx)), rx)
    }

    pub fn noop() -> Self {
        Self::new().0
    }

    pub fn pulse(&self) {
        self.0.send_modify(|n| *n = n.wrapping_add(1));
    }
}

#[derive(Clone, Copy, Debug)]
pub struct WavSpec {
    pub sample_rate: u32,
    pub channels: u32,
    pub threads: usize,
}

/// Process-level audio helpers.
#[async_trait]
pub trait AudioTools: Send + Sync {
    async fn convert_to_wav(&self, ffmpeg: &Path, audio: &Path, wav: &Path, spec: WavSpec, cancel: &CancellationToken) -> Result<(), VoiceError>;

    /// Like [`AudioTools::convert_to_wav`], pulsing `liveness` on real child progress output.
    async fn convert_to_wav_with_liveness(
        &self,
        ffmpeg: &Path,
        audio: &Path,
        wav: &Path,
        spec: WavSpec,
        cancel: &CancellationToken,
        _liveness: &Liveness,
    ) -> Result<(), VoiceError> {
        self.convert_to_wav(ffmpeg, audio, wav, spec, cancel).await
    }

    /// Container duration; `None` when it cannot be measured, so a gate never rejects a file it
    /// could not measure.
    async fn probe_duration_sec(&self, audio: &Path, cancel: &CancellationToken) -> Option<f64>;
}

#[async_trait]
pub trait WhisperEngine: Send + Sync {
    /// Resolves when a server matching `contract` is bound and has loaded its model.
    async fn ensure_ready(&self, contract: &ServerContract) -> Result<(), VoiceError>;
    /// Like [`WhisperEngine::ensure_ready`], pulsing `liveness` on real startup output.
    async fn ensure_ready_with_liveness(&self, contract: &ServerContract, _liveness: &Liveness) -> Result<(), VoiceError> {
        self.ensure_ready(contract).await
    }
    async fn transcribe(&self, wav: &Path, language: Option<&str>, prompt: Option<&str>) -> Result<String, VoiceError>;
    /// Like [`WhisperEngine::transcribe`], pulsing `liveness` on real inference progress output.
    async fn transcribe_with_liveness(&self, wav: &Path, language: Option<&str>, prompt: Option<&str>, _liveness: &Liveness) -> Result<String, VoiceError> {
        self.transcribe(wav, language, prompt).await
    }
}

/// Live `voice` config section.
pub trait VoiceSettingsSource: Send + Sync {
    fn voice_section(&self) -> Value;
    /// The user's Mixdog response language id (`agent.profile.language`: `ko`, `zh-Hans`, `system`).
    fn profile_language(&self) -> Option<String> {
        None
    }
}

struct AttachmentState {
    sessions: HashMap<String, std::collections::HashSet<String>>,
    next_run: u64,
    /// Per in-flight attachment: `(live_runs, forgotten_before_run)`.
    in_flight: HashMap<String, (usize, u64)>,
}

impl Default for AttachmentState {
    fn default() -> Self {
        Self { sessions: HashMap::new(), next_run: 1, in_flight: HashMap::new() }
    }
}

impl AttachmentState {
    fn begin_run(&mut self, attachment_id: &str) -> u64 {
        let run_id = self.next_run;
        self.next_run = self.next_run.wrapping_add(1).max(1);
        let entry = self.in_flight.entry(attachment_id.to_owned()).or_insert((0, 0));
        entry.0 += 1;
        run_id
    }

    fn end_run(&mut self, attachment_id: &str) {
        if let Some(entry) = self.in_flight.get_mut(attachment_id) {
            entry.0 = entry.0.saturating_sub(1);
            if entry.0 == 0 {
                self.in_flight.remove(attachment_id);
                if self.in_flight.is_empty() {
                    self.in_flight.shrink_to_fit();
                }
            }
        }
    }

    fn invalidate_in_flight(&mut self, attachment_id: &str) {
        if let Some(entry) = self.in_flight.get_mut(attachment_id) {
            entry.1 = self.next_run;
        }
    }

    fn can_cache(&self, attachment_id: &str, session_id: Option<&str>, run_id: u64) -> bool {
        let not_forgotten = self.in_flight.get(attachment_id).is_some_and(|&(_, forgotten_before)| run_id >= forgotten_before);
        if !not_forgotten {
            return false;
        }
        match session_id {
            Some(sid) => self.sessions.get(sid).is_some_and(|set| set.contains(attachment_id)) || self.sessions.values().any(|set| set.contains(attachment_id)),
            None => true,
        }
    }
}

struct RunGuard {
    pipeline: Arc<VoicePipeline>,
    attachment_id: String,
    run_id: u64,
}

impl RunGuard {
    fn begin(pipeline: &Arc<VoicePipeline>, attachment_id: &str) -> Self {
        let run_id = pipeline.attachments.lock().unwrap().begin_run(attachment_id);
        Self { pipeline: Arc::clone(pipeline), attachment_id: attachment_id.to_owned(), run_id }
    }
}

impl Drop for RunGuard {
    fn drop(&mut self) {
        self.pipeline.attachments.lock().unwrap().end_run(&self.attachment_id);
    }
}

pub struct VoicePipeline {
    data_dir: PathBuf,
    manifest: RuntimeManifest,
    settings: Arc<dyn VoiceSettingsSource>,
    engine: Arc<dyn WhisperEngine>,
    tools: Arc<dyn AudioTools>,
    device_language: OnceLock<String>,
    transcripts: Mutex<HashMap<String, String>>,
    transcribing: SingleFlight<Result<Option<String>, VoiceError>>,
    wav_by_attachment: Mutex<HashMap<String, PathBuf>>,
    attachments: Mutex<AttachmentState>,
    /// `Ok(false)`: the converted take holds no samples.
    converting: SingleFlight<Result<bool, VoiceError>>,
    /// The lane every file read and write of the voice path runs on.
    lane: DurabilityIo,
}

/// Size of `path`, `None` when it cannot be read.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn file_size(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok().map(|m| m.len())
}

/// Where `audio` is converted to; a take that is already a `.wav` gets a distinct file, since ffmpeg cannot convert in place.
pub(crate) fn converted_wav_path(audio: &Path) -> PathBuf {
    if audio.extension().is_some_and(|ext| ext.eq_ignore_ascii_case("wav")) { audio.with_extension("converted.wav") } else { audio.with_extension("wav") }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn file_exists(path: &Path) -> bool {
    path.exists()
}

/// Prepends the onset silence to the converted WAV in place; `false` when it holds no samples at all.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn prepare_wav(wav: &Path) -> Result<bool, VoiceError> {
    let bytes = std::fs::read(wav).map_err(|e| VoiceError::conversion_failed(e.to_string()))?;
    let unreadable = |e: NoPcmData| VoiceError::conversion_failed(format!("{e}: {}", wav.display()));
    if !has_samples(&bytes).map_err(unreadable)? {
        return Ok(false);
    }
    let padded = prepend_wav_silence(&bytes, ONSET_SILENCE_SECONDS).map_err(unreadable)?;
    std::fs::write(wav, padded).map_err(|e| VoiceError::conversion_failed(e.to_string()))?;
    Ok(true)
}

impl VoicePipeline {
    pub fn new(
        data_dir: PathBuf,
        manifest: RuntimeManifest,
        settings: Arc<dyn VoiceSettingsSource>,
        engine: Arc<dyn WhisperEngine>,
        tools: Arc<dyn AudioTools>,
        lane: DurabilityIo,
    ) -> Self {
        Self {
            data_dir,
            manifest,
            settings,
            engine,
            tools,
            device_language: OnceLock::new(),
            transcripts: Mutex::default(),
            transcribing: SingleFlight::default(),
            wav_by_attachment: Mutex::default(),
            attachments: Mutex::default(),
            converting: SingleFlight::default(),
            lane,
        }
    }

    /// Associates an attachment with `session_id` so ending the session releases its cached entries.
    pub fn bind_session(&self, session_id: &str, attachment_id: &str) {
        self.attachments.lock().unwrap().sessions.entry(session_id.to_owned()).or_default().insert(attachment_id.to_owned());
    }

    /// Transcribes an attachment belonging to `session_id`, binding its lifecycle to that session.
    pub async fn transcribe_for_session(
        self: &Arc<Self>,
        session_id: &str,
        audio: &Path,
        attachment_id: &str,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        self.bind_session(session_id, attachment_id);
        self.transcribe_inner(audio, Some(attachment_id), Some(session_id), None, false, cancel, &Liveness::noop()).await
    }

    fn evict_cached<'a>(&self, ids: impl IntoIterator<Item = &'a str> + Clone) {
        {
            let mut transcripts = self.transcripts.lock().unwrap();
            for id in ids.clone() {
                transcripts.remove(id);
            }
            if transcripts.is_empty() {
                transcripts.shrink_to_fit();
            }
        }
        {
            let mut wavs = self.wav_by_attachment.lock().unwrap();
            for id in ids {
                wavs.remove(id);
            }
            if wavs.is_empty() {
                wavs.shrink_to_fit();
            }
        }
    }

    /// Drops the cached transcript and converted WAV path once the attachment is sent or removed.
    pub fn forget_attachment(&self, attachment_id: &str) {
        let mut state = self.attachments.lock().unwrap();
        state.sessions.retain(|_, attachments| {
            attachments.remove(attachment_id);
            !attachments.is_empty()
        });
        if state.sessions.is_empty() {
            state.sessions.shrink_to_fit();
        }
        state.invalidate_in_flight(attachment_id);
        self.evict_cached([attachment_id]);
    }

    /// Drops every cached transcript and WAV path associated with a session that ended.
    pub fn forget_session(&self, session_id: &str) {
        let mut state = self.attachments.lock().unwrap();
        let removed = state.sessions.remove(session_id);
        if state.sessions.is_empty() {
            state.sessions.shrink_to_fit();
        }
        let Some(attachments) = removed else { return };
        let orphaned: Vec<String> = attachments.into_iter().filter(|id| !state.sessions.values().any(|set| set.contains(id))).collect();
        for id in &orphaned {
            state.invalidate_in_flight(id);
        }
        self.evict_cached(orphaned.iter().map(String::as_str));
    }

    #[cfg(test)]
    pub(crate) fn cache_counts(&self) -> (usize, usize) {
        (self.transcripts.lock().unwrap().len(), self.wav_by_attachment.lock().unwrap().len())
    }

    pub fn lane(&self) -> DurabilityIo {
        self.lane
    }

    pub fn settings(&self) -> VoiceSettings {
        VoiceSettings::from_section(&self.settings.voice_section())
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn manifest(&self) -> &RuntimeManifest {
        &self.manifest
    }

    /// What is installed now, resolved on the lane; a lane that cannot answer reads as nothing
    /// installed.
    pub async fn runtime(&self) -> Result<VoiceRuntime, VoiceError> {
        let (dir, manifest) = (self.data_dir.clone(), self.manifest.clone());
        on_lane(self.lane, move || resolve_voice_runtime(&dir, &manifest))
            .await
            .map_err(|e| VoiceError::transcription_failed(format!("the voice runtime state could not be read: {e}")))
    }

    /// [`voice_runtime_info`] for `runtime`, read on the lane.
    pub async fn runtime_info(&self, runtime: &VoiceRuntime) -> VoiceRuntimeInfo {
        let (runtime, manifest) = (runtime.clone(), self.manifest.clone());
        on_lane(self.lane, move || voice_runtime_info(&runtime, &manifest)).await.unwrap_or_default()
    }

    /// The VAD weight the server may load: at its pinned digest, read on each take (the weight is under a megabyte), so
    /// a weight that changed since is never trusted; one that does not match is left out while the background repair
    /// replaces it.
    pub(super) async fn verified_vad(&self, runtime: &VoiceRuntime) -> Option<PathBuf> {
        let path = runtime.vad_model_path.clone()?;
        let expected = self.manifest.vad.as_ref()?.sha256.clone();
        let probe = path.clone();
        on_lane(self.lane, move || digest_matches(&probe, &expected)).await.unwrap_or(false).then_some(path)
    }

    async fn contract(&self, settings: &VoiceSettings) -> Result<(VoiceRuntime, ServerContract), VoiceError> {
        let runtime = self.runtime().await?;
        if !runtime.installed {
            let missing: Vec<&str> = [(runtime.binary, "binary"), (runtime.model, "model"), (runtime.ffmpeg, "ffmpeg")]
                .into_iter()
                .filter(|(present, _)| !present)
                .map(|(_, name)| name)
                .collect();
            return Err(VoiceError::runtime_not_installed(format!(
                "voice runtime not installed (missing: {}) — open the setup wizard and click \"Install voice\"",
                missing.join(" + ")
            )));
        }
        let contract = ServerContract {
            server_cmd: runtime.server_cmd.clone().expect("installed implies server"),
            model_path: runtime.model_path.clone().expect("installed implies model"),
            thread_count: settings.whisper_threads(),
            host: "127.0.0.1".to_owned(),
            backend: runtime.backend.clone(),
            vad_model: self.verified_vad(&runtime).await,
        };
        Ok((runtime, contract))
    }

    /// The Whisper language code takes are sent with, or `auto`.
    pub fn whisper_language(&self) -> String {
        self.language(&self.settings())
    }

    fn language(&self, settings: &VoiceSettings) -> String {
        let env = |key: &str| std::env::var(key).ok();
        let configured = settings.language.clone().filter(|language| !language.trim().is_empty()).or_else(|| env("MIXDOG_CHANNELS_WHISPER_LANGUAGE"));
        resolve_whisper_language(configured.as_deref(), self.settings.profile_language().as_deref(), || {
            self.device_language
                .get_or_init(|| {
                    let vars = [env("LC_ALL"), env("LC_MESSAGES"), env("LANG")];
                    device_language(vars, cfg!(windows), mixdog_js::default_locale_tag)
                })
                .clone()
        })
    }

    /// `Ok(None)` is a skipped file (over a gate) or a legitimately empty transcript; every real
    /// failure is an error so the caller can retry and mark the failure. Callers of the same
    /// attachment share one run, and the run (including conversion and inference) is cancelled only
    /// when the last waiter leaves.
    pub async fn transcribe(self: &Arc<Self>, audio: &Path, attachment_id: Option<&str>, cancel: &CancellationToken) -> Result<Option<String>, VoiceError> {
        self.transcribe_inner(audio, attachment_id, None, None, false, cancel, &Liveness::noop()).await
    }

    /// Transcribes `audio` with an optional Whisper `initial_prompt` vocabulary hint.
    pub async fn transcribe_with_prompt(
        self: &Arc<Self>,
        audio: &Path,
        attachment_id: Option<&str>,
        prompt: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<Option<String>, VoiceError> {
        self.transcribe_with_prompt_and_liveness(audio, attachment_id, prompt, cancel, &Liveness::noop()).await
    }

    /// Transcribes `audio` with an optional prompt hint and real-work [`Liveness`] pulses.
    pub async fn transcribe_with_prompt_and_liveness(
        self: &Arc<Self>,
        audio: &Path,
        attachment_id: Option<&str>,
        prompt: Option<&str>,
        cancel: &CancellationToken,
        liveness: &Liveness,
    ) -> Result<Option<String>, VoiceError> {
        self.transcribe_inner(audio, attachment_id, None, prompt, true, cancel, liveness).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn transcribe_inner(
        self: &Arc<Self>,
        audio: &Path,
        attachment_id: Option<&str>,
        session_id: Option<&str>,
        prompt: Option<&str>,
        reject_over_limit: bool,
        cancel: &CancellationToken,
        liveness: &Liveness,
    ) -> Result<Option<String>, VoiceError> {
        match Scope::new()
            .cancel(cancel)
            .run(self.transcribe_gated(audio, attachment_id, session_id, prompt, reject_over_limit, cancel.clone(), liveness.clone()))
            .await
        {
            Scoped::Done(result) => result,
            Scoped::Cancelled | Scoped::DeadlineExceeded => Err(VoiceError::cancelled("transcribe: cancelled")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn transcribe_gated(
        self: &Arc<Self>,
        audio: &Path,
        attachment_id: Option<&str>,
        session_id: Option<&str>,
        prompt: Option<&str>,
        reject_over_limit: bool,
        cancel: CancellationToken,
        liveness: Liveness,
    ) -> Result<Option<String>, VoiceError> {
        if let Some(id) = attachment_id
            && let Some(text) = self.transcripts.lock().unwrap().get(id).cloned()
        {
            return Ok(Some(text));
        }
        let run_guard = attachment_id.map(|id| RunGuard::begin(self, id));
        let settings = self.settings();
        let max_bytes = settings.max_file_size_mb * 1024.0 * 1024.0;
        if max_bytes > 0.0 {
            let path = audio.to_owned();
            // A size check that never ran must not wave an over-limit file through.
            let size = on_lane(self.lane, move || file_size(&path))
                .await
                .map_err(|e| VoiceError::transcription_failed(format!("the audio file size could not be checked: {e}")))?;
            if size.is_some_and(|size| size as f64 > max_bytes) {
                return if reject_over_limit { Err(VoiceError::recording_too_large(VOICE_RECORDING_TOO_LARGE)) } else { Ok(None) };
            }
        }
        if settings.max_duration_sec > 0.0
            && let Some(duration) = self.tools.probe_duration_sec(audio, &cancel).await
            && duration > settings.max_duration_sec
        {
            return if reject_over_limit { Err(VoiceError::recording_too_long(VOICE_RECORDING_TOO_LONG)) } else { Ok(None) };
        }
        let prompt = prompt.map(str::to_owned);
        let Some((id, run_guard)) = attachment_id.zip(run_guard) else {
            return Arc::clone(self).transcribe_uncached(audio.to_owned(), None, None, prompt, liveness).await;
        };
        if let Some(text) = self.transcripts.lock().unwrap().get(id).cloned() {
            return Ok(Some(text));
        }
        let (this, audio, session) = (Arc::clone(self), audio.to_owned(), session_id.map(str::to_owned));
        self.transcribing.run_cancellable(id, move |_flight_cancel| this.transcribe_uncached(audio, Some(run_guard), session, prompt, liveness)).await
    }

    async fn transcribe_uncached(
        self: Arc<Self>,
        audio: PathBuf,
        run: Option<RunGuard>,
        session_id: Option<String>,
        prompt: Option<String>,
        liveness: Liveness,
    ) -> Result<Option<String>, VoiceError> {
        let session_id = session_id.as_deref();
        let settings = self.settings();
        let (runtime, contract) = self.contract(&settings).await?;
        let language = self.language(&settings);
        let Some(wav) = self.ensure_wav(&audio, run.as_ref(), session_id, &runtime, &settings, &liveness).await? else {
            return Ok(None);
        };
        self.engine.ensure_ready_with_liveness(&contract, &liveness).await?;
        let text = self.engine.transcribe_with_liveness(&wav, Some(&language), prompt.as_deref(), &liveness).await?;
        let text = clean_transcript(&text);
        if text.is_empty() {
            return Ok(None);
        }
        if let Some(run) = &run {
            let state = self.attachments.lock().unwrap();
            if state.can_cache(&run.attachment_id, session_id, run.run_id) {
                self.transcripts.lock().unwrap().insert(run.attachment_id.clone(), text.clone());
            }
        }
        Ok(Some(text))
    }

    async fn ensure_wav(
        self: &Arc<Self>,
        audio: &Path,
        run: Option<&RunGuard>,
        session_id: Option<&str>,
        runtime: &VoiceRuntime,
        settings: &VoiceSettings,
        liveness: &Liveness,
    ) -> Result<Option<PathBuf>, VoiceError> {
        let attachment_id = run.map(|r| r.attachment_id.as_str());
        if let Some(id) = attachment_id {
            let cached = self.wav_by_attachment.lock().unwrap().get(id).cloned();
            if let Some(path) = cached {
                let probed = path.clone();
                if on_lane(self.lane, move || file_exists(&probed)).await.unwrap_or(false) {
                    return Ok(Some(path));
                }
                self.wav_by_attachment.lock().unwrap().remove(id);
            }
        }
        let wav = converted_wav_path(audio);
        let key = attachment_id.map_or_else(|| wav.to_string_lossy().into_owned(), str::to_owned);
        let ffmpeg = runtime.ffmpeg_path.clone().expect("installed implies ffmpeg");
        let threads = settings.whisper_threads();
        let (tools, lane, audio, converted, liveness) = (Arc::clone(&self.tools), self.lane, audio.to_owned(), wav.clone(), liveness.clone());
        let (sample_rate, channels) = (settings.sample_rate, settings.channels);
        let has_samples = self
            .converting
            .run_cancellable(&key, move |convert_cancel| async move {
                tools.convert_to_wav_with_liveness(&ffmpeg, &audio, &converted, WavSpec { sample_rate, channels, threads }, &convert_cancel, &liveness).await?;
                let prepared = converted.clone();
                on_lane(lane, move || prepare_wav(&prepared)).await.map_err(|e| VoiceError::conversion_failed(e.to_string()))?
            })
            .await?;
        if !has_samples {
            return Ok(None);
        }
        if let Some(run) = run {
            let state = self.attachments.lock().unwrap();
            if state.can_cache(&run.attachment_id, session_id, run.run_id) {
                self.wav_by_attachment.lock().unwrap().insert(run.attachment_id.clone(), wav.clone());
            }
        }
        Ok(Some(wav))
    }

    /// Warms the managed server for the current contract so the next transcription skips the
    /// cold model load. Never fails: warm-up is advisory.
    pub async fn prepare_transcription(&self) -> Value {
        let settings = self.settings();
        let ready = async {
            let (_, contract) = self.contract(&settings).await?;
            self.engine.ensure_ready(&contract).await
        };
        match ready.await {
            Ok(()) => json!({"ready": true}),
            Err(err) => json!({"ready": false, "code": err.code.as_str(), "reason": err.detail}),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::runtime::SERVER_NAME;
    use super::*;

    pub struct Fixed(pub Value);
    impl VoiceSettingsSource for Fixed {
        fn voice_section(&self) -> Value {
            self.0.clone()
        }
    }

    #[derive(Default)]
    pub struct FakeTools {
        pub converts: AtomicUsize,
        pub probes: AtomicUsize,
        pub duration: Option<f64>,
        /// The samples the conversion leaves, instead of [`write_fake_wav`]'s tone.
        pub samples: Option<Vec<i16>>,
    }

    /// A 16-bit mono WAV of `samples` at `rate`.
    fn write_samples(wav: &Path, rate: u32, samples: &[i16]) {
        let mut w = b"RIFF\0\0\0\0WAVEfmt ".to_vec();
        w.extend(16u32.to_le_bytes());
        w.extend([1, 0, 1, 0]);
        w.extend(rate.to_le_bytes());
        w.extend((rate * 2).to_le_bytes());
        w.extend([2, 0, 16, 0]);
        w.extend(b"data");
        w.extend((samples.len() as u32 * 2).to_le_bytes());
        w.extend(samples.iter().flat_map(|s| s.to_le_bytes()));
        std::fs::write(wav, w).unwrap();
    }

    /// What a conversion leaves: half a second of silence, then half a second of a loud tone.
    fn write_fake_wav(wav: &Path, rate: u32) {
        let half = rate as usize / 2;
        let samples: Vec<i16> = (0..2 * half)
            .map(|i| {
                if i < half {
                    0
                } else if (i / 40) % 2 == 0 {
                    8000
                } else {
                    -8000
                }
            })
            .collect();
        write_samples(wav, rate, &samples);
    }

    #[async_trait]
    impl AudioTools for FakeTools {
        async fn convert_to_wav(&self, _: &Path, _: &Path, wav: &Path, spec: WavSpec, _: &CancellationToken) -> Result<(), VoiceError> {
            self.converts.fetch_add(1, Ordering::SeqCst);
            match &self.samples {
                Some(samples) => write_samples(wav, spec.sample_rate, samples),
                None => write_fake_wav(wav, spec.sample_rate),
            }
            Ok(())
        }
        async fn probe_duration_sec(&self, _: &Path, _: &CancellationToken) -> Option<f64> {
            self.probes.fetch_add(1, Ordering::SeqCst);
            self.duration
        }
    }

    #[derive(Default)]
    pub struct FakeEngine {
        pub ready: AtomicUsize,
        pub runs: AtomicUsize,
        pub text: String,
        pub last_prompt: Mutex<Option<String>>,
        pub last_language: Mutex<Option<String>>,
        pub last_contract: Mutex<Option<ServerContract>>,
    }

    #[async_trait]
    impl WhisperEngine for FakeEngine {
        async fn ensure_ready(&self, contract: &ServerContract) -> Result<(), VoiceError> {
            self.ready.fetch_add(1, Ordering::SeqCst);
            *self.last_contract.lock().unwrap() = Some(contract.clone());
            Ok(())
        }
        async fn transcribe(&self, wav: &Path, language: Option<&str>, prompt: Option<&str>) -> Result<String, VoiceError> {
            assert!(std::fs::metadata(wav).unwrap().len() > 46, "the onset pad is in the wav");
            self.runs.fetch_add(1, Ordering::SeqCst);
            *self.last_prompt.lock().unwrap() = prompt.map(str::to_owned);
            *self.last_language.lock().unwrap() = language.map(str::to_owned);
            Ok(self.text.clone())
        }
    }

    fn put(dir: &Path, rel: &str, bytes: &[u8]) {
        let p = dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    /// The whisper runtime alone: what an install leaves behind when the model then fails.
    pub fn install_whisper(dir: &Path) {
        put(dir, "voice-runtime/active-version", b"whisper-1.10.1-vulkan");
        put(dir, "voice-runtime/whisper-1.10.1-vulkan/Release/whisper-cli", b"x");
        put(dir, &format!("voice-runtime/whisper-1.10.1-vulkan/Release/{SERVER_NAME}"), b"x");
    }

    pub fn install(dir: &Path) {
        install_whisper(dir);
        put(dir, "voice/models/ggml.bin", b"model");
        put(dir, "ffmpeg-runtime/active-version", b"ffmpeg-6");
        put(dir, "ffmpeg-runtime/ffmpeg-6/ffmpeg", b"x");
    }

    pub fn manifest() -> RuntimeManifest {
        RuntimeManifest {
            version: "1.10.1".into(),
            variants: vec![("vulkan".into(), "Release/whisper-cli".into())],
            model_key: "standard".into(),
            model_id: "standard".into(),
            model_filename: "ggml.bin".into(),
            model_size: 5,
            ffmpeg_executable: Some("ffmpeg".into()),
            vad: Some(super::super::runtime::tests::silero_pin("vad.bin")),
        }
    }

    fn pipeline(dir: &Path, section: Value, tools: FakeTools, engine: FakeEngine) -> (Arc<VoicePipeline>, Arc<FakeTools>, Arc<FakeEngine>) {
        let (tools, engine) = (Arc::new(tools), Arc::new(engine));
        let p = Arc::new(VoicePipeline::new(
            dir.to_owned(),
            manifest(),
            Arc::new(Fixed(section)),
            engine.clone(),
            tools.clone(),
            mixdog_rt::testing::tokens().durability_io,
        ));
        (p, tools, engine)
    }

    #[tokio::test]
    async fn missing_runtime_is_a_user_actionable_error_and_prepare_reports_it() {
        let dir = tempfile::tempdir().unwrap();
        let (p, _, engine) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine::default());
        let err = p.transcribe(&dir.path().join("a.ogg"), None, &CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::RuntimeNotInstalled);
        assert!(err.detail.starts_with("voice runtime not installed (missing: binary + model + ffmpeg)"));
        let prepared = p.prepare_transcription().await;
        assert_eq!(prepared["ready"], false);
        assert_eq!(prepared["code"], VoiceErrorCode::RuntimeNotInstalled.as_str());
        assert_eq!(engine.ready.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn transcript_and_wav_are_cached_per_attachment() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        let (p, tools, engine) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: " hello \n".into(), ..Default::default() });
        let first = p.transcribe(&audio, Some("att"), &CancellationToken::new()).await.unwrap();
        let second = p.transcribe(&audio, Some("att"), &CancellationToken::new()).await.unwrap();
        assert_eq!((first.as_deref(), second.as_deref()), (Some("hello"), Some("hello")));
        assert_eq!(tools.converts.load(Ordering::SeqCst), 1);
        assert_eq!(engine.runs.load(Ordering::SeqCst), 1);
        assert_eq!(p.prepare_transcription().await, json!({"ready": true}));
    }

    /// An engine that holds every transcription until `gate` opens.
    struct Gated {
        gate: Arc<tokio::sync::Notify>,
        runs: AtomicUsize,
    }

    #[async_trait]
    impl WhisperEngine for Gated {
        async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
            Ok(())
        }
        async fn transcribe(&self, _: &Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            self.gate.notified().await;
            Ok("after".into())
        }
    }

    /// The caller that started the run cancels while another waits on the same attachment: the
    /// canceller gets the cancelled error at once and the other still gets the transcript, from the
    /// one run.
    #[tokio::test]
    async fn a_caller_cancelling_leaves_the_run_to_the_other_waiter() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        let engine = Arc::new(Gated { gate: Arc::default(), runs: AtomicUsize::new(0) });
        let p = Arc::new(VoicePipeline::new(
            dir.path().to_owned(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            engine.clone(),
            Arc::new(FakeTools::default()),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let (first, second) = (CancellationToken::new(), CancellationToken::new());
        let leader = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio.clone(), first.clone());
            async move { p.transcribe(&audio, Some("att"), &cancel).await }
        });
        while p.transcribing.waiters("att") < 1 {
            tokio::task::yield_now().await;
        }
        let follower = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio.clone(), second.clone());
            async move { p.transcribe(&audio, Some("att"), &cancel).await }
        });
        while p.transcribing.waiters("att") < 2 {
            tokio::task::yield_now().await;
        }
        first.cancel();
        let cancelled = leader.await.unwrap().unwrap_err();
        assert_eq!(cancelled.code, VoiceErrorCode::Cancelled);
        assert_eq!(cancelled.detail, "transcribe: cancelled");
        engine.gate.notify_one();
        assert_eq!(follower.await.unwrap().unwrap().as_deref(), Some("after"));
        assert_eq!(engine.runs.load(Ordering::SeqCst), 1);
    }

    /// Defect caught: leader's cancel token was captured into the shared attachment transcription,
    /// killing ffmpeg during conversion for waiting followers instead of ending only when the last caller leaves.
    #[tokio::test]
    async fn cancelling_leader_during_conversion_keeps_shared_tool_alive_until_last_caller_leaves() {
        use std::sync::atomic::AtomicBool;

        struct CancellableTools {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            cancelled_seen: Arc<AtomicBool>,
            cancelled_notify: Arc<tokio::sync::Notify>,
            converts: AtomicUsize,
        }

        #[async_trait]
        impl AudioTools for CancellableTools {
            async fn convert_to_wav(&self, _: &Path, _: &Path, wav: &Path, spec: WavSpec, _: &CancellationToken) -> Result<(), VoiceError> {
                // The shared run ends its tool by dropping it: what the test observes is the conversion ending unfinished.
                struct Left(Arc<AtomicBool>, Arc<tokio::sync::Notify>, bool);
                impl Drop for Left {
                    fn drop(&mut self) {
                        if !self.2 {
                            self.0.store(true, Ordering::SeqCst);
                            self.1.notify_one();
                        }
                    }
                }
                let mut left = Left(self.cancelled_seen.clone(), self.cancelled_notify.clone(), false);
                self.converts.fetch_add(1, Ordering::SeqCst);
                self.entered.notify_one();
                self.release.notified().await;
                left.2 = true;
                write_fake_wav(wav, spec.sample_rate);
                Ok(())
            }

            async fn probe_duration_sec(&self, _: &Path, _: &CancellationToken) -> Option<f64> {
                None
            }
        }

        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("shared.ogg");
        std::fs::write(&audio, b"audio").unwrap();

        // 1. Leader cancels during conversion while follower waits -> tool is NOT cancelled, follower succeeds.
        let tools = Arc::new(CancellableTools {
            entered: Arc::default(),
            release: Arc::default(),
            cancelled_seen: Arc::new(AtomicBool::new(false)),
            cancelled_notify: Arc::default(),
            converts: AtomicUsize::new(0),
        });
        let engine = Arc::new(FakeEngine { text: "shared ok".into(), ..Default::default() });
        let p = Arc::new(VoicePipeline::new(
            dir.path().to_owned(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            engine.clone(),
            tools.clone(),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let (lead_cancel, follow_cancel) = (CancellationToken::new(), CancellationToken::new());
        let leader = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio.clone(), lead_cancel.clone());
            async move { p.transcribe(&audio, Some("att-conv"), &cancel).await }
        });
        tools.entered.notified().await;
        let follower = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio.clone(), follow_cancel.clone());
            async move { p.transcribe(&audio, Some("att-conv"), &cancel).await }
        });
        while p.transcribing.waiters("att-conv") < 2 {
            tokio::task::yield_now().await;
        }
        lead_cancel.cancel();
        assert_eq!(leader.await.unwrap().unwrap_err().code, VoiceErrorCode::Cancelled);
        assert!(!tools.cancelled_seen.load(Ordering::SeqCst), "cancelling one caller must not cancel shared conversion");
        tools.release.notify_one();
        assert_eq!(follower.await.unwrap().unwrap().as_deref(), Some("shared ok"));
        assert_eq!(tools.converts.load(Ordering::SeqCst), 1);

        // 2. When the last caller also cancels during conversion, the shared tool's cancel token fires.
        let audio2 = dir.path().join("shared2.ogg");
        std::fs::write(&audio2, b"audio").unwrap();
        let (c1, c2) = (CancellationToken::new(), CancellationToken::new());
        let first = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio2.clone(), c1.clone());
            async move { p.transcribe(&audio, Some("att-conv-2"), &cancel).await }
        });
        tools.entered.notified().await;
        let second = tokio::spawn({
            let (p, audio, cancel) = (p.clone(), audio2.clone(), c2.clone());
            async move { p.transcribe(&audio, Some("att-conv-2"), &cancel).await }
        });
        while p.transcribing.waiters("att-conv-2") < 2 {
            tokio::task::yield_now().await;
        }
        c1.cancel();
        assert_eq!(first.await.unwrap().unwrap_err().code, VoiceErrorCode::Cancelled);
        assert!(!tools.cancelled_seen.load(Ordering::SeqCst));
        c2.cancel();
        assert_eq!(second.await.unwrap().unwrap_err().code, VoiceErrorCode::Cancelled);
        tools.cancelled_notify.notified().await;
        assert!(tools.cancelled_seen.load(Ordering::SeqCst), "shared conversion must cancel once the last caller leaves");
    }

    /// Defect caught: `ffprobe` was spawned unconditionally even when `maxDurationSec` was disabled (0 / unset).
    #[tokio::test]
    async fn duration_probe_is_skipped_when_max_duration_limit_is_off() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("clip.ogg");
        std::fs::write(&audio, b"audio").unwrap();

        let (p_off, tools_off, _) =
            pipeline(dir.path(), json!({}), FakeTools { duration: Some(5.0), ..Default::default() }, FakeEngine { text: "ok".into(), ..Default::default() });
        assert_eq!(p_off.transcribe(&audio, None, &CancellationToken::new()).await.unwrap().as_deref(), Some("ok"));
        assert_eq!(tools_off.probes.load(Ordering::SeqCst), 0, "ffprobe must not run when maxDurationSec is off");

        let (p_on, tools_on, _) = pipeline(
            dir.path(),
            json!({"transcription": {"maxDurationSec": 10}}),
            FakeTools { duration: Some(5.0), ..Default::default() },
            FakeEngine { text: "ok".into(), ..Default::default() },
        );
        assert_eq!(p_on.transcribe(&audio, None, &CancellationToken::new()).await.unwrap().as_deref(), Some("ok"));
        assert_eq!(tools_on.probes.load(Ordering::SeqCst), 1, "ffprobe must run when maxDurationSec > 0");
    }

    #[tokio::test]
    async fn gates_skip_big_and_long_files_and_empty_transcript_is_none() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, vec![0u8; 2 * 1024 * 1024]).unwrap();
        let (p, _, engine) = pipeline(dir.path(), json!({"transcription": {"maxFileSizeMB": 1}}), FakeTools::default(), FakeEngine::default());
        assert_eq!(p.transcribe(&audio, None, &CancellationToken::new()).await.unwrap(), None);
        let (p, _, _) = pipeline(
            dir.path(),
            json!({"transcription": {"maxDurationSec": 10}}),
            FakeTools { duration: Some(11.0), ..Default::default() },
            FakeEngine::default(),
        );
        assert_eq!(p.transcribe(&audio, None, &CancellationToken::new()).await.unwrap(), None);
        assert_eq!(engine.runs.load(Ordering::SeqCst), 0);
        let (p, _, engine) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "  ".into(), ..Default::default() });
        assert_eq!(p.transcribe(&audio, Some("e"), &CancellationToken::new()).await.unwrap(), None);
        assert_eq!(engine.runs.load(Ordering::SeqCst), 1);
    }

    /// Defect caught: dictation over `maxFileSizeMB`/`maxDurationSec` returned `Ok(None)` and read as "No speech was detected".
    #[tokio::test]
    async fn dictation_rejects_over_limit_takes_with_explicit_errors() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("big.ogg");
        std::fs::write(&audio, vec![0u8; 2 * 1024 * 1024]).unwrap();

        let (p, _, engine) = pipeline(dir.path(), json!({"transcription": {"maxFileSizeMB": 1}}), FakeTools::default(), FakeEngine::default());
        let err = p.transcribe_with_prompt(&audio, None, None, &CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::RecordingTooLarge);
        assert_eq!(err.detail, VOICE_RECORDING_TOO_LARGE);
        assert_eq!(engine.runs.load(Ordering::SeqCst), 0);

        let (p, _, engine) = pipeline(
            dir.path(),
            json!({"transcription": {"maxDurationSec": 10}}),
            FakeTools { duration: Some(11.0), ..Default::default() },
            FakeEngine::default(),
        );
        let err = p.transcribe_with_prompt(&audio, None, None, &CancellationToken::new()).await.unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::RecordingTooLong);
        assert_eq!(err.detail, VOICE_RECORDING_TOO_LONG);
        assert_eq!(engine.runs.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn forgetting_an_attachment_or_ending_its_session_releases_transcript_and_wav() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let a1 = dir.path().join("a1.ogg");
        let a2 = dir.path().join("a2.ogg");
        let a3 = dir.path().join("a3.ogg");
        for path in [&a1, &a2, &a3] {
            std::fs::write(path, b"audio").unwrap();
        }
        let (p, _, _) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "hello".into(), ..Default::default() });
        p.transcribe(&a1, Some("att-sent"), &CancellationToken::new()).await.unwrap();
        p.transcribe_for_session("sess-1", &a2, "att-s1", &CancellationToken::new()).await.unwrap();
        p.transcribe_for_session("sess-2", &a3, "att-s2", &CancellationToken::new()).await.unwrap();
        assert_eq!(p.cache_counts(), (3, 3));

        // Attachment sent or removed.
        p.forget_attachment("att-sent");
        assert_eq!(p.cache_counts(), (2, 2));

        // Session 1 ends: its entries go while session 2's live attachment stays.
        p.forget_session("sess-1");
        assert_eq!(p.cache_counts(), (1, 1));
        assert!(p.transcripts.lock().unwrap().contains_key("att-s2"));

        // Session 2 ends: everything is released.
        p.forget_session("sess-2");
        assert_eq!(p.cache_counts(), (0, 0));
    }

    #[tokio::test]
    async fn forgetting_mid_flight_does_not_leak_wav_or_transcript_cache_entries() {
        struct GatedTools {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            gate_convert: bool,
        }
        #[async_trait]
        impl AudioTools for GatedTools {
            async fn convert_to_wav(&self, _: &Path, _: &Path, wav: &Path, spec: WavSpec, _: &CancellationToken) -> Result<(), VoiceError> {
                if self.gate_convert {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                write_fake_wav(wav, spec.sample_rate);
                Ok(())
            }
            async fn probe_duration_sec(&self, _: &Path, _: &CancellationToken) -> Option<f64> {
                None
            }
        }
        struct GatedEngine {
            entered: Arc<tokio::sync::Notify>,
            release: Arc<tokio::sync::Notify>,
            gate_transcribe: bool,
        }
        #[async_trait]
        impl WhisperEngine for GatedEngine {
            async fn ensure_ready(&self, _: &ServerContract) -> Result<(), VoiceError> {
                Ok(())
            }
            async fn transcribe(&self, _: &Path, _: Option<&str>, _: Option<&str>) -> Result<String, VoiceError> {
                if self.gate_transcribe {
                    self.entered.notify_one();
                    self.release.notified().await;
                }
                Ok("transcribed text".into())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        install(dir.path());

        // Case 1: forget_session runs while convert_to_wav is in flight -> neither wav nor transcript is cached.
        let a1 = dir.path().join("mid1.ogg");
        std::fs::write(&a1, b"audio").unwrap();
        let conv_entered = Arc::new(tokio::sync::Notify::new());
        let conv_release = Arc::new(tokio::sync::Notify::new());
        let p1 = Arc::new(VoicePipeline::new(
            dir.path().to_path_buf(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            Arc::new(GatedEngine { entered: Arc::new(tokio::sync::Notify::new()), release: Arc::new(tokio::sync::Notify::new()), gate_transcribe: false }),
            Arc::new(GatedTools { entered: conv_entered.clone(), release: conv_release.clone(), gate_convert: true }),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let task1 = {
            let p = Arc::clone(&p1);
            let a = a1.clone();
            tokio::spawn(async move { p.transcribe_for_session("sess-1", &a, "att-1", &CancellationToken::new()).await })
        };
        conv_entered.notified().await;
        p1.forget_session("sess-1");
        conv_release.notify_one();
        assert_eq!(task1.await.unwrap().unwrap().as_deref(), Some("transcribed text"));
        assert_eq!(p1.cache_counts(), (0, 0), "mid-flight forget_session must not leave orphaned wav or transcript");

        // Case 2: forget_attachment runs while engine.transcribe is in flight -> neither wav nor transcript survives.
        let a2 = dir.path().join("mid2.ogg");
        std::fs::write(&a2, b"audio").unwrap();
        let tx_entered = Arc::new(tokio::sync::Notify::new());
        let tx_release = Arc::new(tokio::sync::Notify::new());
        let p2 = Arc::new(VoicePipeline::new(
            dir.path().to_path_buf(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            Arc::new(GatedEngine { entered: tx_entered.clone(), release: tx_release.clone(), gate_transcribe: true }),
            Arc::new(GatedTools { entered: Arc::new(tokio::sync::Notify::new()), release: Arc::new(tokio::sync::Notify::new()), gate_convert: false }),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let task2 = {
            let p = Arc::clone(&p2);
            let a = a2.clone();
            tokio::spawn(async move { p.transcribe_for_session("sess-2", &a, "att-2", &CancellationToken::new()).await })
        };
        tx_entered.notified().await;
        p2.forget_attachment("att-2");
        tx_release.notify_one();
        assert_eq!(task2.await.unwrap().unwrap().as_deref(), Some("transcribed text"));
        assert_eq!(p2.cache_counts(), (0, 0), "mid-flight forget_attachment must not leave orphaned transcript");

        // Case 3: session-less transcribe(..., Some(id), ...) (e.g. one-shot dictation) + mid-flight forget_attachment
        // during convert_to_wav -> neither wav nor transcript leaks, and in_flight tracking clears.
        let a3 = dir.path().join("mid3.ogg");
        std::fs::write(&a3, b"audio").unwrap();
        let d_conv_entered = Arc::new(tokio::sync::Notify::new());
        let d_conv_release = Arc::new(tokio::sync::Notify::new());
        let p3 = Arc::new(VoicePipeline::new(
            dir.path().to_path_buf(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            Arc::new(GatedEngine { entered: Arc::new(tokio::sync::Notify::new()), release: Arc::new(tokio::sync::Notify::new()), gate_transcribe: false }),
            Arc::new(GatedTools { entered: d_conv_entered.clone(), release: d_conv_release.clone(), gate_convert: true }),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let task3 = {
            let p = Arc::clone(&p3);
            let a = a3.clone();
            tokio::spawn(async move { p.transcribe(&a, Some("dictation-1"), &CancellationToken::new()).await })
        };
        d_conv_entered.notified().await;
        p3.forget_attachment("dictation-1");
        d_conv_release.notify_one();
        assert_eq!(task3.await.unwrap().unwrap().as_deref(), Some("transcribed text"));
        assert_eq!(p3.cache_counts(), (0, 0), "session-less transcribe + mid-flight forget_attachment during convert must not leak");
        assert!(p3.attachments.lock().unwrap().in_flight.is_empty());

        // Case 4: session-less transcribe(..., Some(id), ...) + mid-flight forget_attachment during engine.transcribe
        // -> already-cached wav is dropped and finished transcript is not inserted.
        let a4 = dir.path().join("mid4.ogg");
        std::fs::write(&a4, b"audio").unwrap();
        let d_tx_entered = Arc::new(tokio::sync::Notify::new());
        let d_tx_release = Arc::new(tokio::sync::Notify::new());
        let p4 = Arc::new(VoicePipeline::new(
            dir.path().to_path_buf(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            Arc::new(GatedEngine { entered: d_tx_entered.clone(), release: d_tx_release.clone(), gate_transcribe: true }),
            Arc::new(GatedTools { entered: Arc::new(tokio::sync::Notify::new()), release: Arc::new(tokio::sync::Notify::new()), gate_convert: false }),
            mixdog_rt::testing::tokens().durability_io,
        ));
        let task4 = {
            let p = Arc::clone(&p4);
            let a = a4.clone();
            tokio::spawn(async move { p.transcribe(&a, Some("dictation-2"), &CancellationToken::new()).await })
        };
        d_tx_entered.notified().await;
        p4.forget_attachment("dictation-2");
        d_tx_release.notify_one();
        assert_eq!(task4.await.unwrap().unwrap().as_deref(), Some("transcribed text"));
        assert_eq!(p4.cache_counts(), (0, 0), "session-less transcribe + mid-flight forget_attachment during transcribe must not leak");
        assert!(p4.attachments.lock().unwrap().in_flight.is_empty());

        // Case 5: bind_session + session-less transcribe + mid-flight forget_session -> neither wav nor transcript leaks.
        let a5 = dir.path().join("mid5.ogg");
        std::fs::write(&a5, b"audio").unwrap();
        let b_tx_entered = Arc::new(tokio::sync::Notify::new());
        let b_tx_release = Arc::new(tokio::sync::Notify::new());
        let p5 = Arc::new(VoicePipeline::new(
            dir.path().to_path_buf(),
            manifest(),
            Arc::new(Fixed(json!({}))),
            Arc::new(GatedEngine { entered: b_tx_entered.clone(), release: b_tx_release.clone(), gate_transcribe: true }),
            Arc::new(GatedTools { entered: Arc::new(tokio::sync::Notify::new()), release: Arc::new(tokio::sync::Notify::new()), gate_convert: false }),
            mixdog_rt::testing::tokens().durability_io,
        ));
        p5.bind_session("sess-bound", "att-bound");
        let task5 = {
            let p = Arc::clone(&p5);
            let a = a5.clone();
            tokio::spawn(async move { p.transcribe(&a, Some("att-bound"), &CancellationToken::new()).await })
        };
        b_tx_entered.notified().await;
        p5.forget_session("sess-bound");
        b_tx_release.notify_one();
        assert_eq!(task5.await.unwrap().unwrap().as_deref(), Some("transcribed text"));
        assert_eq!(p5.cache_counts(), (0, 0), "bind_session + transcribe + mid-flight forget_session must not leak");
        assert!(p5.attachments.lock().unwrap().in_flight.is_empty());
    }

    /// Defect caught: pipeline drops the vocabulary prompt, deletes a take for its text alone (hint words, a short
    /// thanks), or fails to collapse repeat loops.
    #[tokio::test]
    async fn pipeline_forwards_prompt_and_cleans_hallucinated_output() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();

        let (p, _, engine) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "TypeScript, Mixdog.".into(), ..Default::default() });
        let out = p.transcribe_with_prompt(&audio, None, Some("TypeScript, Mixdog."), &CancellationToken::new()).await.unwrap();
        assert_eq!(out.as_deref(), Some("TypeScript, Mixdog."));
        assert_eq!(engine.last_prompt.lock().unwrap().as_deref(), Some("TypeScript, Mixdog."));

        // A real short take that passed the engine's segment gate must not be deleted by text alone.
        let (p, _, _) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "감사합니다.".into(), ..Default::default() });
        let out = p.transcribe_with_prompt(&audio, None, None, &CancellationToken::new()).await.unwrap();
        assert_eq!(out.as_deref(), Some("감사합니다."));

        let (p, _, _) =
            pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "빌드 돌려줘. 빌드 돌려줘. 빌드 돌려줘.".into(), ..Default::default() });
        let out = p.transcribe_with_prompt(&audio, None, None, &CancellationToken::new()).await.unwrap();
        assert_eq!(out.as_deref(), Some("빌드 돌려줘."));
    }

    /// Defect caught: a take of no samples at all was sent to Whisper, which answered with a phantom subtitle credit.
    #[tokio::test]
    async fn a_take_without_samples_is_none_and_never_reaches_the_engine() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        let (p, _, engine) = pipeline(
            dir.path(),
            json!({}),
            FakeTools { samples: Some(Vec::new()), ..Default::default() },
            FakeEngine { text: "Субтитры создавал DimaTorzok".into(), ..Default::default() },
        );
        assert_eq!(p.transcribe_with_prompt(&audio, Some("att"), None, &CancellationToken::new()).await.unwrap(), None);
        assert_eq!((engine.ready.load(Ordering::SeqCst), engine.runs.load(Ordering::SeqCst)), (0, 0));
        assert_eq!(p.cache_counts(), (0, 0));
    }

    /// Defect caught: a quick quiet "네" (0.2 s) was dropped by the energy gate as no speech; the server's VAD
    /// judges speech now, and its weight reaches the server contract once installed.
    #[tokio::test]
    async fn a_quick_quiet_word_reaches_the_engine_with_the_vad_weight() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        std::fs::write(dir.path().join("voice/models/vad.bin"), b"silero").unwrap();
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        let mut word = vec![0i16; 12_800];
        word.extend((0..3_200).map(|i| if (i / 40) % 2 == 0 { 82 } else { -82 }));
        word.extend(vec![0i16; 16_000]);
        let (p, _, engine) =
            pipeline(dir.path(), json!({}), FakeTools { samples: Some(word), ..Default::default() }, FakeEngine { text: "네.".into(), ..Default::default() });
        assert_eq!(p.transcribe(&audio, None, &CancellationToken::new()).await.unwrap().as_deref(), Some("네."));
        let contract = engine.last_contract.lock().unwrap().clone().expect("a contract");
        assert_eq!(contract.vad_model, Some(dir.path().join("voice/models/vad.bin")));
    }

    /// Defect caught: a VAD weight of the right size but the wrong bytes (a corrupt download) reached the server,
    /// which then failed every inference instead of running without VAD.
    #[tokio::test]
    async fn a_vad_weight_that_does_not_match_its_digest_is_left_out_of_the_contract() {
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let weight = dir.path().join("voice/models/vad.bin");
        std::fs::write(&weight, b"SILERO").unwrap();
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        let (p, _, engine) = pipeline(dir.path(), json!({}), FakeTools::default(), FakeEngine { text: "ok".into(), ..Default::default() });
        assert_eq!(p.transcribe(&audio, None, &CancellationToken::new()).await.unwrap().as_deref(), Some("ok"));
        assert_eq!(engine.last_contract.lock().unwrap().clone().unwrap().vad_model, None);
        // Once repaired, the next take loads it.
        std::fs::write(&weight, b"silero").unwrap();
        let runtime = p.runtime().await.unwrap();
        assert_eq!(p.verified_vad(&runtime).await, Some(weight.clone()));
        // A weight that changes afterwards at the same length and time is not trusted on a past match.
        let modified = std::fs::metadata(&weight).unwrap().modified().unwrap();
        std::fs::write(&weight, b"SILERO").unwrap();
        std::fs::File::options().write(true).open(&weight).unwrap().set_modified(modified).unwrap();
        assert_eq!(p.verified_vad(&runtime).await, None);
    }

    /// Defect caught: with `voice.language` unset the take went out as `auto` (Windows sets no locale variable),
    /// ignoring the user's Mixdog response language.
    #[tokio::test]
    async fn an_unset_voice_language_sends_the_response_language() {
        struct Profile(Value, &'static str);
        impl VoiceSettingsSource for Profile {
            fn voice_section(&self) -> Value {
                self.0.clone()
            }
            fn profile_language(&self) -> Option<String> {
                Some(self.1.to_owned())
            }
        }
        let dir = tempfile::tempdir().unwrap();
        install(dir.path());
        let audio = dir.path().join("a.ogg");
        std::fs::write(&audio, b"audio").unwrap();
        for (section, expected) in [(json!({}), "ko"), (json!({"language": "auto"}), "auto"), (json!({"language": "en"}), "en")] {
            let engine = Arc::new(FakeEngine { text: "ok".into(), ..Default::default() });
            let p = Arc::new(VoicePipeline::new(
                dir.path().to_owned(),
                manifest(),
                Arc::new(Profile(section, "ko")),
                engine.clone(),
                Arc::new(FakeTools::default()),
                mixdog_rt::testing::tokens().durability_io,
            ));
            p.transcribe(&audio, None, &CancellationToken::new()).await.unwrap();
            assert_eq!(engine.last_language.lock().unwrap().as_deref(), Some(expected));
        }
    }
}
