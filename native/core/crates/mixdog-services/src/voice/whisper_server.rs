//! The one managed whisper-server child.
//!
//! At most one child exists, identified by an exact [`ServerContract`]. `ensure_ready` resolves
//! only when a child matching the current contract is bound to its port (the socket binds after
//! the model has loaded). A contract change, a dead child or a failed request is repaired by
//! tearing the child down and recreating the same contract; there is no fallback to another
//! binary or model. An idle child is released after [`IDLE_TIMEOUT`] so one transcription does
//! not pin the model for the life of the daemon.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use async_trait::async_trait;
use futures::FutureExt;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::KeepaliveSchedule;
use mixdog_ai::transport::ReqwestLink;
use mixdog_ai::transport::TransportKind;
use mixdog_ai::transport::deadlines::VOICE_INFERENCE;
use mixdog_core_api::domain::provider::WireRequest;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};

use mixdog_js::JsRegex;
use mixdog_rt::DurabilityIo;
use tokio_util::sync::CancellationToken;

use super::pipeline::{AudioTools, Liveness, ServerContract, VoiceError, WhisperEngine};
use super::whisper_owner::{
    PidMeta, clear_pid_file, listener_owned, pid_file, port_from_env, raise_priority, read_pid_file, reclaim_stale, select_port, write_pid_file,
};
use crate::lane::io_on_lane;
use crate::local_provider::server_process::{Launcher, LogSink, RunningProcess, SystemLauncher};
use crate::tidy::process::{Processes, RunOptions};

const PREFERRED_PORT: u16 = 8771;
const READY_TIMEOUT: Duration = Duration::from_secs(120);
const READY_POLL: Duration = Duration::from_millis(250);
const PROBE_CONNECT: Duration = Duration::from_secs(1);
const STOP_GRACE: Duration = Duration::from_secs(5);
const LOG_TAIL_BYTES: usize = 4000;
/// How often an open `/inference` on a live child counts as liveness. The server prints nothing while it decodes one
/// 30 s window, however long that takes on the host, so its silence says nothing: the take ends when the child exits,
/// the caller cancels or the answer arrives.
const INFERENCE_ALIVE_PULSE: Duration = Duration::from_secs(1);
/// Maximum silence from `ffmpeg` (no `-progress pipe:2` / stderr output) during conversion.
const FFMPEG_SILENCE_TIMEOUT: Duration = Duration::from_secs(30);
/// Hard cap for a container header probe (`ffprobe`).
const FFPROBE_TIMEOUT: Duration = Duration::from_secs(30);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(600);
const WHISPER_BEAM_SIZE: &str = "5";
const WHISPER_BEST_OF: &str = "5";
const NO_SPEECH_PROB_THRESHOLD: f64 = 0.6;
const AVG_LOGPROB_THRESHOLD: f64 = -1.0;
/// Decoding sent with every request, so a server default changing under a pinned build bump cannot move it:
/// greedy-certain first pass, a retry 0.2 hotter while the output is repetitive (entropy) or unsure (log
/// probability), and a window skipped as silence when both its no-speech probability and log probability say so.
/// The server takes temperature only per request.
const DECODING_FIELDS: [(&str, &str); 5] =
    [("temperature", "0.0"), ("temperature_inc", "0.2"), ("entropy_thold", "2.4"), ("logprob_thold", "-1.0"), ("no_speech_thold", "0.6")];
const PHANTOM_NO_SPEECH_PROB_THRESHOLD: f64 = 0.4;

/// Silero VAD settings, stated so a server default changing under a runtime bump cannot move them: speech
/// probability 0.5, speech shorter than 250 ms dropped, 100 ms of silence splits, 30 ms of padding kept.
const VAD_ARGS: [&str; 8] = ["-vt", "0.5", "-vspd", "250", "-vsd", "100", "-vp", "30"];

/// Vulkan builds of `whisper.cpp@306c88f4` default to `--flash-attn`, which stalls on
/// `NV_coopmat2` (~8.5 s/pass vs ~0.2 s with `-nfa`). Metal and CPU builds stay untouched.
pub(crate) fn is_vulkan_backend(backend: Option<&str>) -> bool {
    backend.is_some_and(|b| b.eq_ignore_ascii_case("vulkan"))
}

pub(crate) fn server_args(contract: &ServerContract, port: u16) -> Vec<String> {
    let mut args = vec![
        "--model".to_owned(),
        contract.model_path.to_string_lossy().into_owned(),
        "--host".to_owned(),
        contract.host.clone(),
        "--port".to_owned(),
        port.to_string(),
        "-t".to_owned(),
        contract.thread_count.to_string(),
        "-bs".to_owned(),
        WHISPER_BEAM_SIZE.to_owned(),
        "-bo".to_owned(),
        WHISPER_BEST_OF.to_owned(),
        "-sns".to_owned(),
        // `verbose_json` runs a second encoder pass for `detected_language_probs`, which `parse_inference` discards.
        "-nlp".to_owned(),
        // Decoding progress on stderr, at each 30 s window: one more sign of work while a long take runs.
        "-pp".to_owned(),
    ];
    if is_vulkan_backend(contract.backend.as_deref()) {
        args.push("-nfa".to_owned());
    }
    if let Some(vad) = &contract.vad_model {
        args.extend(["--vad".to_owned(), "-vm".to_owned(), vad.to_string_lossy().into_owned()]);
        args.extend(VAD_ARGS.iter().map(|arg| (*arg).to_owned()));
    }
    args
}

/// What the lifecycle actor is told, in arrival order. Each command that has an answer carries
/// its own reply channel.
enum Command {
    Start(ServerContract, Liveness, oneshot::Sender<Result<(), VoiceError>>),
    /// The host and port of the ready child, for a request.
    /// The actor registers the request as in flight before it answers, so a release queued right
    /// behind cannot take the child from the caller that is about to use it.
    Handle(oneshot::Sender<Result<Handle, VoiceError>>),
    /// A request that was given a handle is over, however it ended.
    Done,
    Stop(oneshot::Sender<()>),
    /// A failed request: the contract is no longer satisfiable on the child it was served by, named by
    /// its id. A newer child is left alone.
    Teardown(u64, oneshot::Sender<()>),
    /// The idle timer armed at this generation fired.
    IdleRelease(u64),
}

/// Ends the request it was made for when dropped, even if the caller is abandoned (Node's
/// `finally` after `inflight.delete`).
struct InFlight(mpsc::Sender<Command>);

/// Tears the child down when a request is abandoned mid-flight (its caller was cancelled), as a
/// failed request does: a child still working on an abandoned request, or wedged in it, is not
/// reused. Node aborts the in-flight request when the server is torn down (`inflight` controllers).
struct TeardownIfDropped(Option<(mpsc::Sender<Command>, u64)>);

impl TeardownIfDropped {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

/// A ready child for one request. The actor makes the guard, so a reply nobody receives (the
/// caller was dropped while it waited) releases the request's usage when the reply is dropped.
struct Handle {
    host: String,
    port: u16,
    process: Arc<dyn RunningProcess>,
    activity: watch::Receiver<u64>,
    /// The id of the child serving it.
    child: u64,
    _in_flight: InFlight,
}

/// Use counters the actor reads when an idle timer fires.
#[derive(Default)]
struct Usage {
    /// Bumped by every use; an idle timer acts only if it still holds the latest value.
    generation: AtomicU64,
    inflight: AtomicUsize,
}

struct Shared {
    usage: Arc<Usage>,
    /// Where the actor is spawned on first use (a runtime exists by then); it ends when the last
    /// sender is gone.
    commands: OnceLock<mpsc::Sender<Command>>,
    core: StdMutex<Option<Core>>,
}

/// What the actor needs to start a child.
struct Core {
    preferred_port: u16,
    /// `None` never releases an idle child.
    idle_timeout: Option<Duration>,
    launcher: Arc<SystemLauncher>,
    processes: Processes,
}

#[derive(Clone)]
pub struct WhisperServer {
    shared: Arc<Shared>,
    processes: Processes,
}

#[async_trait]
impl WhisperEngine for WhisperServer {
    async fn ensure_ready(&self, contract: &ServerContract) -> Result<(), VoiceError> {
        self.ensure_ready_with_liveness(contract, &Liveness::noop()).await
    }

    async fn ensure_ready_with_liveness(&self, contract: &ServerContract, liveness: &Liveness) -> Result<(), VoiceError> {
        self.shared.usage.generation.fetch_add(1, Ordering::SeqCst);
        self.shared.ask(|reply| Command::Start(contract.clone(), liveness.clone(), reply)).await
    }

    async fn transcribe(&self, wav: &Path, language: Option<&str>, prompt: Option<&str>) -> Result<String, VoiceError> {
        self.transcribe_with_liveness(wav, language, prompt, &Liveness::noop()).await
    }

    async fn transcribe_with_liveness(&self, wav: &Path, language: Option<&str>, prompt: Option<&str>, liveness: &Liveness) -> Result<String, VoiceError> {
        // Queued behind a start in flight, as a lock on the record was; the actor has counted the
        // request as in flight when this answers.
        let mut handle = self.shared.ask(Command::Handle).await?;
        let child = handle.child;
        let mut abandoned = TeardownIfDropped(Some((self.shared.sender().clone(), child)));
        let result = self.post_inference(&handle.host, handle.port, &handle.process, &mut handle.activity, wav, language, prompt, liveness).await;
        abandoned.disarm();
        drop(handle);
        if result.is_err() {
            // The contract is no longer satisfiable on this child; the next ensure_ready
            // recreates it.
            self.shared.ask(|reply| Command::Teardown(child, reply)).await;
        }
        result
    }
}

impl WhisperServer {
    #[allow(clippy::too_many_arguments)]
    async fn post_inference(
        &self,
        host: &str,
        port: u16,
        process: &Arc<dyn RunningProcess>,
        activity: &mut watch::Receiver<u64>,
        wav: &Path,
        language: Option<&str>,
        prompt: Option<&str>,
        liveness: &Liveness,
    ) -> Result<String, VoiceError> {
        let path = wav.to_owned();
        let data = io_on_lane(self.processes.durability(), move || read_wav(&path)).await.map_err(|e| VoiceError::transcription_failed(e.to_string()))?;
        let name = wav.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Mark any pre-request startup logs as already seen so only activity during this inference resets silence.
        activity.borrow_and_update();
        let mut alive = mixdog_rt::time::interval(INFERENCE_ALIVE_PULSE);
        let mut post = std::pin::pin!(post_wav(host, port, &name, &data, language, prompt, liveness));
        let mut wait = std::pin::pin!(process.wait());
        let mut activity_open = true;
        loop {
            tokio::select! {
                result = &mut post => return result,
                exit = &mut wait => {
                    let status = exit.exit_code.map_or_else(|| "signal".to_owned(), |c| format!("exit {c}"));
                    return Err(VoiceError::transcription_failed(format!("whisper-server exited during /inference ({status})")));
                }
                changed = activity.changed(), if activity_open => match changed {
                    Ok(()) => liveness.pulse(),
                    Err(_) => activity_open = false,
                },
                _ = alive.tick() => liveness.pulse(),
            }
        }
    }
}

async fn post_wav(
    host: &str,
    port: u16,
    name: &str,
    data: &[u8],
    language: Option<&str>,
    prompt: Option<&str>,
    liveness: &Liveness,
) -> Result<String, VoiceError> {
    let boundary = format!("----mixdog{}", uuid::Uuid::new_v4().simple());
    let body = multipart_body(&boundary, name, data, language, prompt);
    let link = ReqwestLink::new(&KeepaliveSchedule::SPEC, false).map_err(|e| VoiceError::transcription_failed(e.to_string()))?;
    let request = WireRequest {
        transport: TransportKind::Http1,
        method: "POST".to_owned(),
        url: format!("http://{host}:{port}/inference"),
        headers: vec![("content-type".to_owned(), format!("multipart/form-data; boundary={boundary}"))],
        body,
    };
    let mut response = link.send(request, VOICE_INFERENCE).await.map_err(|e| VoiceError::transcription_failed(e.into_message()))?;
    // Not `read_all`: its dispatcher ceiling is a timer, and this exchange is bounded by real liveness.
    let mut text = Vec::new();
    while let Some(chunk) = response.body.next().await {
        let chunk = chunk.map_err(|fault| VoiceError::transcription_failed(format!("{fault:?}")))?;
        if !chunk.is_empty() {
            liveness.pulse();
        }
        text.extend_from_slice(&chunk);
    }
    parse_inference(response.status, &String::from_utf8_lossy(&text), prompt)
}

/// One second of 16 kHz mono 16-bit silence.
fn silent_wav() -> Vec<u8> {
    const SAMPLES: u32 = 16_000;
    let data_len = SAMPLES * 2;
    let mut wav = Vec::with_capacity(44 + data_len as usize);
    wav.extend(b"RIFF");
    wav.extend((36 + data_len).to_le_bytes());
    wav.extend(b"WAVEfmt ");
    wav.extend(16u32.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(1u16.to_le_bytes());
    wav.extend(16_000u32.to_le_bytes());
    wav.extend(32_000u32.to_le_bytes());
    wav.extend(2u16.to_le_bytes());
    wav.extend(16u16.to_le_bytes());
    wav.extend(b"data");
    wav.extend(data_len.to_le_bytes());
    wav.resize(44 + data_len as usize, 0);
    wav
}

/// Runs one inference on the fresh child so the GPU backend builds its pipelines before the first
/// real request. Advisory: a failed inference is logged and the child stays. A stop arriving
/// meanwhile, or the last server handle going away, ends the warm-up; other commands wait for
/// the next turn, a teardown included: it belongs to a request of an earlier child or to one
/// caller of several, and must not end a start the others wait on.
async fn warm_up(
    running: &mut Option<Running>,
    commands: &mut mpsc::Receiver<Command>,
    pending: &mut VecDeque<Command>,
    deadline: tokio::time::Instant,
) -> Result<(), VoiceError> {
    let Some(r) = running.as_ref() else { return Ok(()) };
    let (host, port) = (r.contract.host.clone(), r.port);
    let wav = silent_wav();
    let noop = Liveness::noop();
    let mut post = Box::pin(post_wav(&host, port, "warmup.wav", &wav, None, None, &noop));
    loop {
        tokio::select! {
            result = &mut post => {
                if let Err(error) = result {
                    tracing::warn!("mixdog voice: whisper-server warm-up failed: {}", error.detail);
                }
                return Ok(());
            }
            () = mixdog_rt::time::sleep_until(deadline) => {
                tracing::warn!("mixdog voice: whisper-server warm-up did not finish within the ready budget");
                return Ok(());
            }
            command = commands.recv() => {
                let reply = match command {
                    Some(Command::Stop(reply)) => Some(reply),
                    Some(other) => {
                        pending.push_back(other);
                        continue;
                    }
                    None => None,
                };
                drop(post);
                teardown(running).await;
                if let Some(reply) = reply {
                    let _ = reply.send(());
                }
                return Err(VoiceError::transcription_failed("whisper-server stopped during warm-up"));
            }
        }
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn read_wav(path: &Path) -> std::io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// `file`, `response_format=verbose_json`, the decoding fields, optional `language`, and optional `prompt`.
pub(crate) fn multipart_body(boundary: &str, filename: &str, wav: &[u8], language: Option<&str>, prompt: Option<&str>) -> Vec<u8> {
    let mut body = Vec::with_capacity(wav.len() + 512 + prompt.map_or(0, str::len));
    // `file` carries the wav as `audio/wav` under its file name; the others are plain text.
    let mut field = |name: &str, value: &str, file: Option<&[u8]>| match file {
        Some(bytes) => {
            body.extend(
                format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{value}\"\r\nContent-Type: audio/wav\r\n\r\n").bytes(),
            );
            body.extend_from_slice(bytes);
            body.extend(b"\r\n");
        }
        None => body.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n").bytes()),
    };
    field("file", filename, Some(wav));
    field("response_format", "verbose_json", None);
    for (name, value) in DECODING_FIELDS {
        field(name, value, None);
    }
    if let Some(language) = language {
        field("language", language, None);
    }
    if let Some(prompt) = prompt.map(str::trim).filter(|p| !p.is_empty()) {
        field("prompt", prompt, None);
    }
    body.extend(format!("--{boundary}--\r\n").bytes());
    body
}

/// Drops a segment when Whisper marks it both non-speech and low-confidence, or
/// when Whisper marks elevated non-speech probability alongside a known phantom
/// phrase or exact prompt echo. Real spoken short takes (low `no_speech_prob`)
/// and unknown JSON shapes are never dropped.
fn is_hallucinated_segment(segment: &serde_json::Value, prompt: Option<&str>) -> bool {
    let Some(no_speech) = segment.get("no_speech_prob").and_then(serde_json::Value::as_f64) else {
        return false;
    };
    let avg_logprob = segment.get("avg_logprob").and_then(serde_json::Value::as_f64);
    if avg_logprob.is_some_and(|lp| no_speech > NO_SPEECH_PROB_THRESHOLD && lp < AVG_LOGPROB_THRESHOLD) {
        return true;
    }
    if no_speech > PHANTOM_NO_SPEECH_PROB_THRESHOLD
        && let Some(text) = segment.get("text").and_then(serde_json::Value::as_str)
        && super::cleanup::is_phantom_or_prompt_echo(text, prompt)
    {
        return true;
    }
    false
}

pub(crate) fn parse_inference(status: u16, body: &str, prompt: Option<&str>) -> Result<String, VoiceError> {
    if !(200..300).contains(&status) {
        let head = mixdog_js::slice_utf16(body, 500);
        return Err(VoiceError::transcription_failed(format!("whisper-server /inference HTTP {status}: {head}")));
    }
    let json: serde_json::Value =
        serde_json::from_str(body).map_err(|e| VoiceError::transcription_failed(format!("whisper-server /inference returned invalid JSON: {e}")))?;
    if let Some(segments) = json.get("segments").and_then(serde_json::Value::as_array) {
        let kept: Vec<&str> = segments
            .iter()
            .filter(|seg| !is_hallucinated_segment(seg, prompt))
            .filter_map(|seg| seg.get("text").and_then(serde_json::Value::as_str))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .collect();
        return Ok(kept.join(" "));
    }
    match json.get("text").and_then(|t| t.as_str()) {
        Some(text) => Ok(text.to_owned()),
        None => {
            let head = mixdog_js::slice_utf16(&json.to_string(), 300);
            Err(VoiceError::transcription_failed(format!("whisper-server /inference returned no text field: {head}")))
        }
    }
}

/// The port of the first `listening at http://host:port` line the server printed.
fn printed_port(log: &str) -> Option<u64> {
    static LINE: OnceLock<JsRegex> = OnceLock::new();
    let line = LINE.get_or_init(|| JsRegex::new_static("listening at https?:\\/\\/[^\\s:/]+:(\\d+)", "i"));
    line.captures(log).and_then(|c| c.get(1)).and_then(|digits| digits.parse().ok())
}

/// `text.slice(-limit)` by UTF-16 units.
fn utf16_tail(text: &str, limit: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    String::from_utf16_lossy(&units[units.len().saturating_sub(limit)..])
}

fn append_tail(log: &mut String, text: &str) {
    log.push_str(text);
    if log.len() > LOG_TAIL_BYTES {
        let mut cut = log.len() - LOG_TAIL_BYTES;
        while !log.is_char_boundary(cut) {
            cut += 1;
        }
        log.drain(..cut);
    }
}

/// ffmpeg and ffprobe as children of the shared process manager.
pub struct ProcessAudioTools(pub Processes);

impl ProcessAudioTools {
    #[allow(clippy::too_many_arguments)]
    async fn convert_to_wav_inner(
        &self,
        ffmpeg: &Path,
        audio: &Path,
        wav: &Path,
        sample_rate: u32,
        channels: u32,
        threads: usize,
        cancel: &CancellationToken,
        silence_timeout: Duration,
        liveness: &Liveness,
    ) -> Result<(), VoiceError> {
        let args: Vec<String> = [
            "-i",
            &audio.to_string_lossy(),
            "-ar",
            &sample_rate.to_string(),
            "-ac",
            &channels.to_string(),
            "-threads",
            &threads.to_string(),
            "-progress",
            "pipe:2",
            "-y",
            &wav.to_string_lossy(),
        ]
        .map(str::to_owned)
        .to_vec();
        let mut options = RunOptions::new(wav.parent().unwrap_or(Path::new(".")));
        options.timeout = Duration::ZERO;
        options.idle_timeout = silence_timeout;
        let pulse = liveness.clone();
        options.on_output = Some(Arc::new(move || pulse.pulse()));
        options.cancel = Some(cancel);
        let result = self.0.run(&ffmpeg.to_string_lossy(), &args, options).await;
        if result.code == 0 {
            Ok(())
        } else if cancel.is_cancelled() {
            Err(VoiceError::cancelled("ffmpeg conversion cancelled"))
        } else if result.timed_out {
            Err(VoiceError::timed_out(format!("{} stalled with no progress output ({})", ffmpeg.display(), result.error)))
        } else if !result.error.is_empty() {
            Err(VoiceError::conversion_failed(format!("{} {}", ffmpeg.display(), result.error)))
        } else {
            Err(VoiceError::conversion_failed(format!("{} exit {}", ffmpeg.display(), if result.code < 0 { "signal".into() } else { result.code.to_string() })))
        }
    }
}

#[async_trait]
impl AudioTools for ProcessAudioTools {
    async fn convert_to_wav(
        &self,
        ffmpeg: &Path,
        audio: &Path,
        wav: &Path,
        spec: super::pipeline::WavSpec,
        cancel: &CancellationToken,
    ) -> Result<(), VoiceError> {
        self.convert_to_wav_inner(ffmpeg, audio, wav, spec.sample_rate, spec.channels, spec.threads, cancel, FFMPEG_SILENCE_TIMEOUT, &Liveness::noop()).await
    }

    async fn convert_to_wav_with_liveness(
        &self,
        ffmpeg: &Path,
        audio: &Path,
        wav: &Path,
        spec: super::pipeline::WavSpec,
        cancel: &CancellationToken,
        liveness: &Liveness,
    ) -> Result<(), VoiceError> {
        self.convert_to_wav_inner(ffmpeg, audio, wav, spec.sample_rate, spec.channels, spec.threads, cancel, FFMPEG_SILENCE_TIMEOUT, liveness).await
    }

    async fn probe_duration_sec(&self, audio: &Path, cancel: &CancellationToken) -> Option<f64> {
        let args: Vec<String> = ["-v", "error", "-show_entries", "format=duration", "-of", "default=noprint_wrappers=1:nokey=1", &audio.to_string_lossy()]
            .map(str::to_owned)
            .to_vec();
        let mut options = RunOptions::new(audio.parent().unwrap_or(Path::new(".")));
        options.timeout = FFPROBE_TIMEOUT;
        options.cancel = Some(cancel);
        let output = self.0.run("ffprobe", &args, options).await;
        if output.code != 0 {
            return None;
        }
        Some(mixdog_js::string_to_number(&output.stdout)).filter(|d| d.is_finite() && *d != 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use super::super::pipeline::VoiceErrorCode;
    use crate::voice::whisper_test_support::Scripted;

    /// Defect caught: prompt hint or verbose_json omitted from /inference multipart request, or carry_initial_prompt leaked back in.
    #[test]
    fn multipart_carries_format_language_prompt_and_file() {
        let body = multipart_body("B", "a.wav", b"RIFF", Some("ko"), Some("TypeScript, Mixdog."));
        let text = String::from_utf8(body).unwrap();
        assert!(text.contains("name=\"response_format\"\r\n\r\nverbose_json\r\n"));
        for (name, value) in
            [("temperature", "0.0"), ("temperature_inc", "0.2"), ("entropy_thold", "2.4"), ("logprob_thold", "-1.0"), ("no_speech_thold", "0.6")]
        {
            assert!(text.contains(&format!("name=\"{name}\"\r\n\r\n{value}\r\n")), "{name} missing");
        }
        assert!(text.contains("name=\"language\"\r\n\r\nko\r\n"));
        assert!(text.ends_with("name=\"prompt\"\r\n\r\nTypeScript, Mixdog.\r\n--B--\r\n"));
        assert!(!text.contains("carry_initial_prompt"));
        assert!(text.starts_with("--B\r\nContent-Disposition: form-data; name=\"file\"; filename=\"a.wav\"\r\nContent-Type: audio/wav\r\n\r\nRIFF\r\n--B\r\n"));
        let bare = String::from_utf8(multipart_body("B", "a.wav", b"", None, Some("   "))).unwrap();
        assert!(!bare.contains("language"));
        assert!(!bare.contains("name=\"prompt\""));
        assert!(!bare.contains("carry_initial_prompt"));
    }

    /// Defect caught: high-no_speech hallucinations slip through verbose_json, or real spoken short takes ("감사합니다", "Thanks") are dropped.
    #[test]
    fn inference_response_gates_hallucinated_segments_and_falls_back_to_text() {
        assert_eq!(parse_inference(200, r#"{"text":" hi"}"#, None).unwrap(), " hi");
        let http_err = parse_inference(500, "boom", None).unwrap_err();
        assert_eq!(http_err.code, VoiceErrorCode::TranscriptionFailed);
        assert!(http_err.detail.contains("HTTP 500: boom"));
        let missing_text = parse_inference(200, "{}", None).unwrap_err();
        assert_eq!(missing_text.code, VoiceErrorCode::TranscriptionFailed);
        assert!(missing_text.detail.contains("no text field"));

        let verbose = serde_json::json!({
            "text": "Thank you. 빌드 돌려줘. quiet speech.",
            "segments": [
                {"text": " Thank you.", "no_speech_prob": 0.85, "avg_logprob": -1.4},
                {"text": " 빌드 돌려줘.", "no_speech_prob": 0.12, "avg_logprob": -0.35},
                // High no_speech_prob alone (confident logprob) or low logprob alone (speech) must survive for non-phantom speech.
                {"text": " quiet speech.", "no_speech_prob": 0.75, "avg_logprob": -0.4},
                {"text": " accent word.", "no_speech_prob": 0.25, "avg_logprob": -1.3}
            ]
        })
        .to_string();
        assert_eq!(parse_inference(200, &verbose, None).unwrap(), "빌드 돌려줘. quiet speech. accent word.");

        // Known phantom phrase with elevated no_speech_prob is dropped even when avg_logprob is moderate.
        let silent_phantom = serde_json::json!({
            "text": "감사합니다.",
            "segments": [{"text": "감사합니다.", "no_speech_prob": 0.72, "avg_logprob": -0.45}]
        })
        .to_string();
        assert_eq!(parse_inference(200, &silent_phantom, None).unwrap(), "");

        // The same short utterance spoken clearly (low no_speech_prob) must survive.
        let spoken_thanks = serde_json::json!({
            "text": "감사합니다.",
            "segments": [{"text": "감사합니다.", "no_speech_prob": 0.08, "avg_logprob": -0.25}]
        })
        .to_string();
        assert_eq!(parse_inference(200, &spoken_thanks, None).unwrap(), "감사합니다.");

        // Single-term prompt echoed on non-speech audio is dropped; spoken clearly, it survives.
        let silent_echo = serde_json::json!({
            "text": "mixdog-voice.",
            "segments": [{"text": "mixdog-voice.", "no_speech_prob": 0.70, "avg_logprob": -0.50}]
        })
        .to_string();
        assert_eq!(parse_inference(200, &silent_echo, Some("mixdog-voice.")).unwrap(), "");

        let spoken_term = serde_json::json!({
            "text": "mixdog-voice.",
            "segments": [{"text": "mixdog-voice.", "no_speech_prob": 0.08, "avg_logprob": -0.25}]
        })
        .to_string();
        assert_eq!(parse_inference(200, &spoken_term, Some("mixdog-voice.")).unwrap(), "mixdog-voice.");

        // Several hint words: dropped on non-speech audio, kept when spoken.
        let hint = Some("개선, 정확도, mixdog-voice.");
        let take = |no_speech: f64| {
            serde_json::json!({"text": "정확도 개선", "segments": [{"text": "정확도 개선", "no_speech_prob": no_speech, "avg_logprob": -0.3}]}).to_string()
        };
        assert_eq!(parse_inference(200, &take(0.7), hint).unwrap(), "");
        assert_eq!(parse_inference(200, &take(0.08), hint).unwrap(), "정확도 개선");
    }

    /// Defect caught: a take that only reads back the user's vocabulary on non-speech audio is typed as if spoken.
    #[test]
    fn a_vocabulary_read_back_on_silence_is_dropped_and_kept_when_spoken() {
        let vocabulary = vec!["김서연".to_owned(), "Kubernetes".to_owned()];
        let hint = super::super::prompt::build_prompt_hint(&super::super::prompt::PromptContext::default(), &vocabulary, None);
        let take = |no_speech: f64| {
            serde_json::json!({"text": "김서연, Kubernetes.", "segments": [{"text": "김서연, Kubernetes.", "no_speech_prob": no_speech, "avg_logprob": -0.3}]})
                .to_string()
        };
        assert_eq!(parse_inference(200, &take(0.7), hint.as_deref()).unwrap(), "");
        assert_eq!(parse_inference(200, &take(0.08), hint.as_deref()).unwrap(), "김서연, Kubernetes.");
    }

    #[test]
    fn the_printed_port_and_log_tail_read_like_node() {
        assert_eq!(printed_port("x\nwhisper server Listening AT http://127.0.0.1:8771\n"), Some(8771));
        assert_eq!(printed_port("no line"), None);
        assert_eq!(utf16_tail("abcdef", 3), "def");
        assert_eq!(utf16_tail("ab", 9), "ab");
    }

    /// Start, stop, teardown, handle requests and idle releases fired at once all get an answer in
    /// order, none deadlocks, and the record ends empty and usable.
    #[tokio::test]
    async fn racing_start_stop_idle_release_and_requests_all_resolve() {
        let dir = tempfile::tempdir().unwrap();
        let contract = ServerContract {
            server_cmd: dir.path().join("no-such-whisper-server"),
            model_path: dir.path().join("m.bin"),
            thread_count: 1,
            host: "127.0.0.1".into(),
            backend: None,
            vad_model: None,
        };
        let server = WhisperServer::new(0, Some(Duration::from_millis(1)), &Processes::for_tests());
        let outcome = mixdog_rt::time::timeout(Duration::from_secs(60), async {
            for _ in 0..20 {
                let (starts, stops, handles, teardowns) = tokio::join!(
                    async { futures::future::join_all((0..3).map(|_| server.ensure_ready(&contract))).await },
                    async { futures::future::join_all((0..3).map(|_| server.stop())).await },
                    async { futures::future::join_all((0..3).map(|_| server.shared.ask(Command::Handle))).await },
                    async { futures::future::join_all((0..3u64).map(|child| server.shared.ask(move |reply| Command::Teardown(child, reply)))).await },
                );
                // The binary does not exist, so every start fails, never hangs.
                assert!(starts.iter().all(|r| r.as_ref().unwrap_err().detail.contains("failed to start")));
                assert_eq!((stops.len(), teardowns.len()), (3, 3));
                assert!(handles.iter().all(|r| r.as_ref().err().is_some_and(|e| e.detail.contains("not READY"))));
                server.shared.sender().send(Command::IdleRelease(0)).await.unwrap();
            }
            server.stop().await;
        })
        .await;
        assert!(outcome.is_ok(), "the actor stopped answering");
    }

    /// A server whose children are the twin tests' scripted whisper-server (it binds the port,
    /// answers the listener query) and the contract that starts it.
    fn scripted_server(idle: Option<Duration>) -> (tempfile::TempDir, Arc<Scripted>, WhisperServer, ServerContract) {
        let dir = tempfile::tempdir().unwrap();
        let manager = Scripted::new();
        let processes = Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io);
        let server = WhisperServer::new(0, idle, &processes);
        let ext = if cfg!(windows) { ".exe" } else { "" };
        let contract = ServerContract {
            server_cmd: dir.path().join(format!("whisper-server{ext}")),
            model_path: dir.path().join("m.bin"),
            thread_count: 1,
            host: "127.0.0.1".into(),
            backend: None,
            vad_model: None,
        };
        (dir, manager, server, contract)
    }
    /// A release queued right behind a handle request, armed before it, must not take the child
    /// from the request's caller.
    #[tokio::test]
    async fn a_release_queued_behind_a_handle_leaves_the_child_to_its_caller() {
        let (_dir, manager, server, contract) = scripted_server(Some(Duration::from_secs(3600)));
        server.ensure_ready(&contract).await.unwrap();
        let armed = server.shared.usage.generation.load(Ordering::SeqCst);
        let (reply, answer) = oneshot::channel();
        let commands = server.shared.sender();
        commands.send(Command::Handle(reply)).await.unwrap();
        commands.send(Command::IdleRelease(armed)).await.unwrap();
        answer.await.unwrap().unwrap();
        assert!(server.shared.ask(Command::Handle).await.is_ok(), "the child was released under its caller");
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        server.stop().await;
    }
    /// `transcribe` dropped while it waits for the handle reply: the actor has already counted the
    /// request, and the unreceived reply must give the count back so the idle release still runs.
    #[tokio::test(start_paused = true)]
    async fn a_transcribe_cancelled_before_its_handle_reply_does_not_pin_the_child() {
        use crate::paused_loopback::on_the_wire;

        let (dir, manager, server, contract) = scripted_server(Some(Duration::from_millis(200)));
        on_the_wire("the whisper-server start", server.ensure_ready(&contract)).await.unwrap();
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        let wav = dir.path().join("a.wav");
        // One poll queues `Handle` behind the idle command in the mailbox; the future is then
        // dropped, so the reply has no receiver.
        let commands = server.shared.sender();
        let (reply, answer) = oneshot::channel();
        commands.send(Command::Handle(reply)).await.unwrap();
        drop(answer);
        let mut abandoned = Box::pin(server.transcribe(&wav, None, None));
        let _ = futures::poll!(abandoned.as_mut());
        drop(abandoned);
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            if manager.servers.lock().unwrap().is_empty() {
                return;
            }
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the cancelled request kept the child pinned");
    }
    /// The idle timer belongs to the actor: a start whose caller gave up still ends in a release.
    #[tokio::test(start_paused = true)]
    async fn an_abandoned_start_still_arms_the_idle_release() {
        use crate::paused_loopback::on_the_wire;

        let (_dir, manager, server, contract) = scripted_server(Some(Duration::from_millis(200)));
        // Polled once, so the command is queued, then dropped.
        assert!(mixdog_rt::time::timeout(Duration::ZERO, server.ensure_ready(&contract)).await.is_err());
        on_the_wire("the abandoned start's warm-up", manager.inference_served.notified()).await;
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        let started = tokio::time::Instant::now();
        while started.elapsed() < Duration::from_secs(30) {
            if manager.servers.lock().unwrap().is_empty() {
                return;
            }
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
        panic!("the abandoned start's child was never released");
    }

    /// Ready is reported only once the warm-up inference has reached the server.
    #[tokio::test]
    async fn ready_is_reported_only_after_one_warm_up_inference() {
        let (_dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        manager.hang_inference.store(true, Ordering::SeqCst);
        let start = tokio::spawn({
            let (server, contract) = (server.clone(), contract.clone());
            async move { server.ensure_ready(&contract).await }
        });
        manager.inference_seen.notified().await;
        assert!(!start.is_finished(), "ready was reported before the warm-up inference finished");
        assert_eq!(manager.requests_shared.lock().unwrap().len(), 1);
        manager.release_inference.notify_one();
        start.await.unwrap().unwrap();
        server.stop().await;
    }

    /// A transcription sent while the warm-up runs waits for that start and is served by it.
    #[tokio::test]
    async fn a_transcription_during_warm_up_is_served_by_the_same_start() {
        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        manager.hang_inference.store(true, Ordering::SeqCst);
        let start = tokio::spawn({
            let (server, contract) = (server.clone(), contract.clone());
            async move { server.ensure_ready(&contract).await }
        });
        manager.inference_seen.notified().await;
        let mut request = Box::pin({
            let server = server.clone();
            async move { server.transcribe(&wav, None, None).await }
        });
        // Polled once, the request has queued its command behind the start.
        assert!(futures::poll!(request.as_mut()).is_pending());
        let request = tokio::spawn(request);
        manager.release_inference.notify_one();
        start.await.unwrap().unwrap();
        assert_eq!(request.await.unwrap().unwrap(), " hello world ");
        let starts = manager.calls.lock().unwrap().iter().filter(|c| c["file"].as_str().is_some_and(|f| f.contains("whisper-server"))).count();
        assert_eq!(starts, 1);
        assert_eq!(manager.requests_shared.lock().unwrap().len(), 2);
        server.stop().await;
    }

    /// A transcription that is cancelled while it waits for the warm-up leaves the start, and the
    /// other transcription waiting on it, alone.
    #[tokio::test]
    async fn a_transcription_cancelled_during_warm_up_does_not_end_the_start_for_the_others() {
        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        manager.hang_inference.store(true, Ordering::SeqCst);
        let start = tokio::spawn({
            let (server, contract) = (server.clone(), contract.clone());
            async move { server.ensure_ready(&contract).await }
        });
        manager.inference_seen.notified().await;
        let request = |wav: PathBuf| {
            let server = server.clone();
            Box::pin(async move { server.transcribe(&wav, None, None).await })
        };
        let (mut leaving, mut staying) = (request(wav.clone()), request(wav));
        // Polled once, each request has queued its command behind the start.
        assert!(futures::poll!(leaving.as_mut()).is_pending() && futures::poll!(staying.as_mut()).is_pending());
        drop(leaving);
        let staying = tokio::spawn(staying);
        manager.release_inference.notify_one();
        start.await.unwrap().unwrap();
        assert_eq!(staying.await.unwrap().unwrap(), " hello world ");
        assert_eq!(manager.servers.lock().unwrap().len(), 1, "the start's child was torn down by the caller that left");
        server.stop().await;
    }

    /// Defect caught: a VAD weight landing mid-take changed the contract, and the next start killed the child
    /// still serving that take.
    #[tokio::test]
    async fn a_contract_change_waits_for_the_take_in_flight() {
        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        server.ensure_ready(&contract).await.unwrap();
        manager.hang_inference.store(true, Ordering::SeqCst);
        let take = tokio::spawn({
            let server = server.clone();
            async move { server.transcribe(&wav, None, None).await }
        });
        manager.inference_seen.notified().await;
        let with_vad = ServerContract { vad_model: Some(dir.path().join("vad.bin")), ..contract.clone() };
        // A replacement's warm-up must not hang: the take's request is already held.
        manager.hang_inference.store(false, Ordering::SeqCst);
        server.ensure_ready(&with_vad).await.unwrap();
        let starts = || manager.calls.lock().unwrap().iter().filter(|c| c["file"].as_str().is_some_and(|f| f.contains("whisper-server"))).count();
        assert_eq!((starts(), manager.servers.lock().unwrap().len()), (1, 1), "the busy child was replaced");
        manager.release_inference.notify_one();
        assert_eq!(take.await.unwrap().unwrap(), " hello world ");
        server.ensure_ready(&with_vad).await.unwrap();
        assert_eq!(starts(), 2, "the idle child keeps the old contract");
        server.stop().await;
    }

    /// Defect caught: the teardown of a request whose child was since replaced tore down the replacement.
    #[tokio::test]
    async fn a_stale_teardown_leaves_the_newer_child_alone() {
        let (_dir, manager, server, contract) = scripted_server(None);
        server.ensure_ready(&contract).await.unwrap();
        let stale = server.shared.ask(Command::Handle).await.unwrap().child;
        server.stop().await;
        server.ensure_ready(&contract).await.unwrap();
        server.shared.ask(|reply| Command::Teardown(stale, reply)).await;
        assert!(server.shared.ask(Command::Handle).await.is_ok(), "the stale teardown ended the newer child");
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        let current = server.shared.ask(Command::Handle).await.unwrap().child;
        server.shared.ask(|reply| Command::Teardown(current, reply)).await;
        assert!(manager.servers.lock().unwrap().is_empty(), "the serving child's own teardown still ends it");
    }

    /// A stop arriving during the warm-up ends it and the child.
    #[tokio::test]
    async fn a_stop_during_warm_up_ends_it_cleanly() {
        let (_dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        manager.hang_inference.store(true, Ordering::SeqCst);
        let start = tokio::spawn({
            let (server, contract) = (server.clone(), contract.clone());
            async move { server.ensure_ready(&contract).await }
        });
        manager.inference_seen.notified().await;
        server.stop().await;
        assert!(start.await.unwrap().is_err());
        assert!(manager.servers.lock().unwrap().is_empty());
    }

    /// A warm-up inference that fails leaves the server ready and usable.
    #[tokio::test]
    async fn a_failing_warm_up_inference_still_ends_ready() {
        let (dir, manager, server, contract) = scripted_server(None);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        manager.fail_inference.store(true, Ordering::SeqCst);
        server.ensure_ready(&contract).await.unwrap();
        assert_eq!(manager.requests_shared.lock().unwrap().len(), 1);
        manager.fail_inference.store(false, Ordering::SeqCst);
        assert_eq!(server.transcribe(&wav, None, None).await.unwrap(), " hello world ");
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        server.stop().await;
    }

    #[test]
    fn the_warm_up_audio_is_a_silent_16khz_mono_wav() {
        let wav = silent_wav();
        assert_eq!((&wav[..4], &wav[8..12]), (&b"RIFF"[..], &b"WAVE"[..]));
        assert_eq!(u32::from_le_bytes(wav[24..28].try_into().unwrap()), 16_000);
        assert_eq!(u16::from_le_bytes(wav[22..24].try_into().unwrap()), 1);
        assert!(wav[44..].iter().all(|b| *b == 0));
    }

    /// A warm-up inference the child never answers ends at the ready deadline: the start reports
    /// ready, the idle release is armed, and the child is served once it answers. The clock stands
    /// still while a loopback exchange is on the wire, and moves by itself once the warm-up waits
    /// only for its answer: the first timer the start has then is the one that ends it.
    #[tokio::test(start_paused = true)]
    async fn a_warm_up_the_child_never_answers_ends_at_the_ready_deadline() {
        use crate::paused_loopback::on_the_wire;

        let (dir, manager, server, contract) = scripted_server(Some(Duration::from_secs(10)));
        let server = Arc::new(server);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        manager.hang_inference.store(true, Ordering::SeqCst);
        let started = tokio::time::Instant::now();
        let start = tokio::spawn({
            let (server, contract) = (server.clone(), contract.clone());
            async move { server.ensure_ready(&contract).await }
        });
        on_the_wire("the warm-up inference reaching the child", manager.inference_seen.notified()).await;
        start.await.unwrap().unwrap();
        assert!(started.elapsed() >= READY_TIMEOUT, "ready came before the deadline");
        manager.release_inference.notify_one();
        assert_eq!(on_the_wire("the transcription", server.transcribe(&wav, None, None)).await.unwrap(), " hello world ");
        let waited = tokio::time::Instant::now();
        while waited.elapsed() < Duration::from_secs(60) {
            if manager.servers.lock().unwrap().is_empty() {
                return;
            }
            mixdog_rt::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the idle release was never armed after the failed warm-up");
    }

    /// A transcribe dropped while the child is still working on it (its last waiter left) kills the
    /// child, so a wedged one does not stay behind for the next request.
    #[tokio::test]
    async fn a_transcribe_dropped_mid_request_kills_the_child() {
        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        server.ensure_ready(&contract).await.unwrap();
        manager.hang_inference.store(true, Ordering::SeqCst);
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        let wav = dir.path().join("a.wav");
        std::fs::write(&wav, b"RIFF").unwrap();
        let request = tokio::spawn({
            let server = server.clone();
            async move { server.transcribe(&wav, None, None).await }
        });
        manager.inference_seen.notified().await;
        request.abort();
        let _ = request.await;
        manager.killed.notified().await;
        assert!(manager.servers.lock().unwrap().is_empty(), "the child outlived its abandoned request");
    }

    /// Defect caught: a whisper-server child dying mid-`/inference` leaves the request hanging instead of failing
    /// immediately on process exit and tearing down the dead server so the next request starts a fresh one.
    #[tokio::test]
    async fn server_exit_mid_inference_fails_immediately_and_restarts_cleanly() {
        use mixdog_core_api::domain::process::ProcessManager;
        use mixdog_protocol::ProcessHandle;

        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        server.ensure_ready(&contract).await.unwrap();
        assert_eq!(manager.servers.lock().unwrap().len(), 1);
        let wav = dir.path().join("clip.wav");
        std::fs::write(&wav, silent_wav()).unwrap();

        manager.hang_inference.store(true, Ordering::SeqCst);
        let req = tokio::spawn({
            let server = server.clone();
            let wav = wav.clone();
            async move { server.transcribe(&wav, None, None).await }
        });
        manager.inference_seen.notified().await;
        let handle = ProcessHandle(manager.servers.lock().unwrap().keys().next().unwrap().clone());
        manager.kill(&handle).unwrap();

        let err = req.await.unwrap().unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::TranscriptionFailed);
        assert!(manager.servers.lock().unwrap().is_empty(), "exited server must be torn down");

        // A fresh server starts cleanly on the next transcription.
        manager.hang_inference.store(false, Ordering::SeqCst);
        server.ensure_ready(&contract).await.unwrap();
        assert_eq!(server.transcribe(&wav, None, None).await.unwrap(), " hello world ");
        server.stop().await;
    }

    /// Defect caught: a server that prints nothing while it decodes a window was ended as hung on a slow host.
    #[tokio::test(start_paused = true)]
    async fn a_silent_live_server_keeps_its_take_and_pulses_liveness() {
        use crate::paused_loopback::on_the_wire;

        let (dir, manager, server, contract) = scripted_server(None);
        let server = Arc::new(server);
        on_the_wire("starting whisper-server", server.ensure_ready(&contract)).await.unwrap();
        let wav = dir.path().join("clip.wav");
        std::fs::write(&wav, silent_wav()).unwrap();

        manager.hang_inference.store(true, Ordering::SeqCst);
        let (live, mut pulses) = Liveness::new();
        let req = tokio::spawn({
            let server = server.clone();
            let wav = wav.clone();
            async move { server.transcribe_with_liveness(&wav, None, None, &live).await }
        });
        on_the_wire("inference reaching server", manager.inference_seen.notified()).await;
        tokio::time::advance(Duration::from_secs(90)).await;
        pulses.changed().await.unwrap();
        assert!(!req.is_finished(), "a live server's silence does not end the take");

        manager.release_inference.notify_one();
        assert_eq!(on_the_wire("completing inference", req).await.unwrap().unwrap(), " hello world ");
        server.stop().await;
    }

    /// Defect caught: a silent alive `ffmpeg` hung conversion forever, whereas active `-progress pipe:2` output
    /// must reset the silence watchdog and pulse liveness without an artificial duration cap.
    #[tokio::test(start_paused = true)]
    async fn silent_ffmpeg_times_out_and_stderr_progress_extends_liveness() {
        use mixdog_core_api::domain::process::{ExitStatus, OutputStream, ProcessEvent, ProcessExit};

        // 1. Silent hung ffmpeg times out with TimedOut and is killed.
        let dir = tempfile::tempdir().unwrap();
        let manager = Scripted::new();
        manager.hang_ffmpeg.store(true, Ordering::SeqCst);
        let tools = ProcessAudioTools(Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io));
        let audio = dir.path().join("in.webm");
        let wav = dir.path().join("in.wav");
        std::fs::write(&audio, b"webm").unwrap();
        let (silent_live, silent_rx) = Liveness::new();
        let cancel = CancellationToken::new();
        let err = tools
            .convert_to_wav_with_liveness(
                Path::new("ffmpeg"),
                &audio,
                &wav,
                crate::voice::pipeline::WavSpec { sample_rate: 16_000, channels: 1, threads: 1 },
                &cancel,
                &silent_live,
            )
            .await
            .unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::TimedOut);
        assert_eq!(*silent_rx.borrow(), 0, "silent ffmpeg must emit no liveness pulses");
        assert!(manager.servers.lock().unwrap().is_empty(), "timed-out ffmpeg child must be killed");

        // 2. Active ffmpeg emitting progress output survives past FFMPEG_SILENCE_TIMEOUT and pulses liveness.
        let (active_live, mut active_rx) = Liveness::new();
        let task = tokio::spawn({
            let manager = manager.clone();
            let audio = audio.clone();
            let wav = wav.clone();
            let cancel = cancel.clone();
            async move {
                let tools = ProcessAudioTools(Processes::new(manager, mixdog_rt::testing::tokens().durability_io));
                tools
                    .convert_to_wav_with_liveness(
                        Path::new("ffmpeg"),
                        &audio,
                        &wav,
                        crate::voice::pipeline::WavSpec { sample_rate: 16_000, channels: 1, threads: 1 },
                        &cancel,
                        &active_live,
                    )
                    .await
            }
        });
        while manager.servers.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        tokio::time::advance(FFMPEG_SILENCE_TIMEOUT / 2).await;
        tokio::task::yield_now().await;
        {
            let servers = manager.servers.lock().unwrap();
            let (tx, _) = servers.values().next().unwrap();
            let _ = tx.send(ProcessEvent::Output { seq: 1, stream: OutputStream::Stderr, bytes: b"out_time_us=500000\nprogress=continue\n".to_vec() });
        }
        active_rx.changed().await.unwrap();
        assert!(*active_rx.borrow() >= 1, "ffmpeg output must pulse liveness");

        tokio::time::advance((FFMPEG_SILENCE_TIMEOUT * 2) / 3).await;
        tokio::task::yield_now().await;
        assert!(!task.is_finished(), "ffmpeg progress output must reset its silence watchdog");

        {
            let mut servers = manager.servers.lock().unwrap();
            let key = servers.keys().next().unwrap().clone();
            let (tx, handle) = servers.remove(&key).unwrap();
            handle.abort();
            let _ = tx.send(ProcessEvent::Exited { seq: 2, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
        task.await.unwrap().unwrap();
    }

    /// Defect caught: ffmpeg runs with an arbitrary duration-multiple timeout instead of unbounded liveness + cancellation.
    #[tokio::test]
    async fn ffmpeg_conversion_has_no_duration_timeout_and_stops_on_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let manager = Scripted::new();
        manager.hang_ffmpeg.store(true, Ordering::SeqCst);
        let tools = ProcessAudioTools(Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io));
        let audio = dir.path().join("in.webm");
        let wav = dir.path().join("in.wav");
        std::fs::write(&audio, b"webm").unwrap();
        let cancel = CancellationToken::new();
        let task = tokio::spawn({
            let cancel = cancel.clone();
            let audio = audio.clone();
            let wav = wav.clone();
            async move {
                tools
                    .convert_to_wav(
                        Path::new("ffmpeg"),
                        &audio,
                        &wav,
                        crate::voice::pipeline::WavSpec { sample_rate: 16_000, channels: 1, threads: 1 },
                        &cancel,
                    )
                    .await
            }
        });
        while manager.time_limits.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        assert_eq!(manager.time_limits.lock().unwrap().as_slice(), &[("ffmpeg".to_owned(), None)]);
        cancel.cancel();
        let err = task.await.unwrap().unwrap_err();
        assert_eq!(err.code, VoiceErrorCode::Cancelled);
        assert!(manager.servers.lock().unwrap().is_empty(), "cancelled ffmpeg child must be killed");
    }
}

struct Running {
    /// Distinct for each child the actor starts, so a request's teardown reaches only its own child.
    id: u64,
    process: Arc<dyn RunningProcess>,
    contract: ServerContract,
    port: u16,
    log: Arc<StdMutex<String>>,
    activity: watch::Sender<u64>,
    lane: DurabilityIo,
    /// Where the pid file of this child lives.
    pid_file: PathBuf,
    /// Set by teardown: the child's exit is then no longer this record's business, so the exit
    /// watcher must not touch a pid file a replacement may own.
    detached: Arc<AtomicBool>,
}
impl Running {
    /// Whether the child has exited, without waiting.
    fn exited(&self) -> bool {
        self.process.wait().now_or_never().is_some()
    }
}
impl Drop for TeardownIfDropped {
    fn drop(&mut self) {
        let Some((commands, child)) = self.0.take() else { return };
        let (reply, _) = oneshot::channel();
        if let Err(mpsc::error::TrySendError::Full(teardown)) = commands.try_send(Command::Teardown(child, reply)) {
            tokio::spawn(async move {
                let _ = commands.send(teardown).await;
            });
        }
    }
}
impl Drop for InFlight {
    fn drop(&mut self) {
        if let Err(mpsc::error::TrySendError::Full(done)) = self.0.try_send(Command::Done) {
            let commands = self.0.clone();
            tokio::spawn(async move {
                let _ = commands.send(done).await;
            });
        }
    }
}
impl Shared {
    fn sender(&self) -> &mpsc::Sender<Command> {
        self.commands.get_or_init(|| {
            let (tx, rx) = mpsc::channel(16);
            let core = self.core.lock().unwrap().take().expect("the actor core is taken once");
            tokio::spawn(run_actor(core, self.usage.clone(), tx.downgrade(), rx));
            tx
        })
    }

    /// Sends a command and waits for its answer; the actor outlives every caller.
    async fn ask<T>(&self, command: impl FnOnce(oneshot::Sender<T>) -> Command) -> T {
        let (reply, answer) = oneshot::channel();
        self.sender().send(command(reply)).await.expect("the whisper actor runs while a sender exists");
        answer.await.expect("the whisper actor answers every command")
    }
}
impl Core {
    /// Node's `armIdleTimer`: any earlier timer is void (the generation moves on), and a new one
    /// runs only for a resting child with nothing in flight. The timer holds the actor's weak
    /// sender, so it never keeps the actor alive.
    fn arm_idle_release(&self, usage: &Usage, commands: &mpsc::WeakSender<Command>, resting: bool) {
        let Some(after) = self.idle_timeout else { return };
        let armed = usage.generation.fetch_add(1, Ordering::SeqCst) + 1;
        if !resting || usage.inflight.load(Ordering::SeqCst) > 0 {
            return;
        }
        let commands = commands.clone();
        tokio::spawn(async move {
            mixdog_rt::time::sleep(after).await;
            if let Some(commands) = commands.upgrade() {
                let _ = commands.send(Command::IdleRelease(armed)).await;
            }
        });
    }
}
/// The one task that owns the `Running` record. Commands run one at a time in the order they
/// arrived, so a start in flight holds back a stop or a release exactly as a lock would, without
/// any lock held across an await.
async fn run_actor(core: Core, usage: Arc<Usage>, weak: mpsc::WeakSender<Command>, mut commands: mpsc::Receiver<Command>) {
    let mut running: Option<Running> = None;
    let mut pending: VecDeque<Command> = VecDeque::new();
    let mut started: u64 = 0;
    loop {
        let command = match pending.pop_front() {
            Some(command) => command,
            None => match commands.recv().await {
                Some(command) => command,
                None => break,
            },
        };
        match command {
            Command::Start(contract, liveness, reply) => {
                // A child serving a request keeps serving under its old contract: the switch (a VAD weight that
                // arrived, say) waits for the next start that finds it idle.
                let busy = usage.inflight.load(Ordering::SeqCst) > 0;
                let alive = running.as_mut().is_some_and(|r| (r.contract == contract || busy) && !r.exited());
                let result = if alive {
                    Ok(())
                } else {
                    teardown(&mut running).await;
                    let deadline = tokio::time::Instant::now() + READY_TIMEOUT;
                    match core.start(&contract, &liveness, deadline).await {
                        Ok(mut child) => {
                            started += 1;
                            child.id = started;
                            running = Some(child);
                            warm_up(&mut running, &mut commands, &mut pending, deadline).await
                        }
                        Err(error) => Err(error),
                    }
                };
                // Armed here, not by the caller: a start nobody waits for any more still must not
                // pin the model (Node's startup `finally`).
                if result.is_ok() {
                    core.arm_idle_release(&usage, &weak, running.is_some());
                }
                let _ = reply.send(result);
            }
            Command::Handle(reply) => {
                let handle = match (running.as_ref(), weak.upgrade()) {
                    (Some(r), Some(commands)) => {
                        usage.generation.fetch_add(1, Ordering::SeqCst);
                        usage.inflight.fetch_add(1, Ordering::SeqCst);
                        Ok(Handle {
                            host: r.contract.host.clone(),
                            port: r.port,
                            process: r.process.clone(),
                            activity: r.activity.subscribe(),
                            child: r.id,
                            _in_flight: InFlight(commands),
                        })
                    }
                    _ => Err(VoiceError::transcription_failed("transcribe: whisper-server not READY (state=STOPPED)")),
                };
                let _ = reply.send(handle);
            }
            Command::Done => {
                usage.inflight.fetch_sub(1, Ordering::SeqCst);
                core.arm_idle_release(&usage, &weak, running.is_some());
            }
            Command::Stop(reply) => {
                teardown(&mut running).await;
                let _ = reply.send(());
            }
            Command::Teardown(child, reply) => {
                if running.as_ref().is_some_and(|r| r.id == child) {
                    teardown(&mut running).await;
                }
                let _ = reply.send(());
            }
            Command::IdleRelease(armed) => {
                if usage.generation.load(Ordering::SeqCst) == armed && usage.inflight.load(Ordering::SeqCst) == 0 {
                    teardown(&mut running).await;
                }
            }
        }
    }
    teardown(&mut running).await;
}
impl WhisperServer {
    /// The default port and idle release, `MIXDOG_WHISPER_SERVER_PORT` and
    /// `MIXDOG_WHISPER_IDLE_TIMEOUT_MS` (0 disables the release) overriding them; the child runs
    /// under the shared process manager.
    pub fn with_defaults(processes: &Processes) -> Self {
        let port = std::env::var("MIXDOG_WHISPER_SERVER_PORT").ok().and_then(|raw| port_from_env(&raw)).unwrap_or(PREFERRED_PORT);
        let idle = match std::env::var("MIXDOG_WHISPER_IDLE_TIMEOUT_MS").map(|raw| mixdog_js::string_to_number(&raw)) {
            Ok(ms) if ms.is_finite() && ms >= 0.0 => Some(Duration::from_millis(ms as u64)).filter(|d| !d.is_zero()),
            _ => Some(IDLE_TIMEOUT),
        };
        Self::new(port, idle, processes)
    }

    /// `idle_timeout: None` never releases an idle child.
    pub fn new(preferred_port: u16, idle_timeout: Option<Duration>, processes: &Processes) -> Self {
        let core = Core { preferred_port, idle_timeout, launcher: Arc::new(SystemLauncher::new(processes)), processes: processes.clone() };
        Self { shared: Arc::new(Shared { usage: Arc::default(), commands: OnceLock::new(), core: StdMutex::new(Some(core)) }), processes: processes.clone() }
    }

    pub async fn stop(&self) {
        self.shared.ask(Command::Stop).await;
    }
}
impl Core {
    /// `deadline` is the one ready budget: the port answering and the warm-up inference share it.
    async fn start(&self, contract: &ServerContract, liveness: &Liveness, deadline: tokio::time::Instant) -> Result<Running, VoiceError> {
        let lane = self.processes.durability();
        let pid_path = pid_file(&contract.server_cmd);
        let cwd = contract.server_cmd.parent().unwrap_or(Path::new(".")).to_owned();
        self.reclaim_recorded_child(contract, &pid_path, &cwd).await?;
        let port = select_port(&contract.host, self.preferred_port).map_err(VoiceError::transcription_failed)?;
        let args = server_args(contract, port);
        let log = Arc::new(StdMutex::new(String::new()));
        let (activity, _) = watch::channel(0u64);
        let startup_live = Arc::new(AtomicBool::new(true));
        let sink: LogSink = {
            let log = log.clone();
            let activity = activity.clone();
            let startup_live = startup_live.clone();
            let liveness = liveness.clone();
            Arc::new(move |text: &str| {
                append_tail(&mut log.lock().unwrap(), text);
                if !text.is_empty() {
                    activity.send_modify(|n| *n = n.wrapping_add(1));
                    if startup_live.load(Ordering::Relaxed) {
                        liveness.pulse();
                    }
                }
            })
        };
        let process = self
            .launcher
            .launch(&contract.server_cmd.to_string_lossy(), &args, &cwd.to_string_lossy(), &[], sink)
            .await
            .map_err(|e| VoiceError::transcription_failed(format!("whisper-server failed to start: {e}")))?;
        let pid = process.pid();
        let detached = Arc::new(AtomicBool::new(false));
        let running = Running {
            id: 0,
            process: process.clone(),
            contract: contract.clone(),
            port,
            log,
            activity,
            lane,
            pid_file: pid_path.clone(),
            detached: detached.clone(),
        };
        // A child that dies on its own takes its pid file with it (Node's `exit` handler).
        tokio::spawn({
            let pid_path = pid_path.clone();
            async move {
                process.wait().await;
                if !detached.load(Ordering::SeqCst) {
                    clear_pid_file(lane, pid_path).await;
                }
            }
        });
        if let Some(pid) = pid {
            raise_priority(pid);
            let meta = PidMeta {
                pid,
                server_cmd: &contract.server_cmd,
                model_path: &contract.model_path,
                thread_count: contract.thread_count,
                host: &contract.host,
                port,
                started_at_ms: crate::media::store::now_ms(),
            };
            write_pid_file(lane, pid_path, &meta).await;
        }
        let ready = self.await_ready(running, contract, port, pid, &cwd, deadline).await;
        startup_live.store(false, Ordering::Relaxed);
        ready
    }

    async fn reclaim_recorded_child(&self, contract: &ServerContract, pid_path: &Path, cwd: &Path) -> Result<(), VoiceError> {
        let lane = self.processes.durability();
        // Reclaim only a child the pid file proves is ours; a foreign listener is never touched.
        // A pid file that cannot be read stops the start: a stale child would be orphaned when
        // the new pid file replaces its record.
        let recorded = read_pid_file(lane, pid_path.to_owned())
            .await
            .map_err(|e| VoiceError::transcription_failed(format!("the whisper-server pid file could not be read: {e}")))?;
        if let Some(meta) = recorded
            && reclaim_stale(&self.processes, &meta, &contract.model_path.to_string_lossy(), self.preferred_port, cwd).await
        {
            clear_pid_file(lane, pid_path.to_owned()).await;
        }
        Ok(())
    }

    async fn await_ready(
        &self,
        running: Running,
        contract: &ServerContract,
        port: u16,
        pid: Option<u32>,
        cwd: &Path,
        deadline: tokio::time::Instant,
    ) -> Result<Running, VoiceError> {
        // The ownership queries end with the readiness budget.
        let readiness = CancellationToken::new();
        let _end = readiness.clone().drop_guard();
        tokio::spawn({
            let readiness = readiness.clone();
            async move {
                tokio::select! {
                    () = mixdog_rt::time::sleep(READY_TIMEOUT) => readiness.cancel(),
                    () = readiness.cancelled() => {}
                }
            }
        });
        let addr = format!("{}:{port}", contract.host);
        while tokio::time::Instant::now() < deadline {
            if running.exited() {
                let tail = utf16_tail(&running.log.lock().unwrap(), 1000);
                teardown_running(running).await;
                return Err(VoiceError::transcription_failed(format!("whisper-server died during startup:\n{tail}")));
            }
            // The printed bound port must be the one selected.
            let printed = printed_port(&running.log.lock().unwrap());
            if let Some(printed) = printed.filter(|p| *p != u64::from(port)) {
                teardown_running(running).await;
                return Err(VoiceError::transcription_failed(format!("whisper-server bound port {printed} but contract requires {port}")));
            }
            let bound = matches!(mixdog_rt::time::timeout(PROBE_CONNECT, TcpStream::connect(&addr)).await, Ok(Ok(_)));
            if bound
                && pid.is_some_and(|pid| pid > 0)
                && listener_owned(&self.processes, &contract.host, port, pid.unwrap_or(0), cwd, &readiness).await
                && !running.exited()
            {
                return Ok(running);
            }
            mixdog_rt::time::sleep(READY_POLL).await;
        }
        teardown_running(running).await;
        Err(VoiceError::timed_out(format!("whisper-server did not become ready within {}ms", READY_TIMEOUT.as_millis())))
    }
}
/// Stops the recorded child, if any.
async fn teardown(slot: &mut Option<Running>) {
    if let Some(running) = slot.take() {
        teardown_running(running).await;
    }
}
async fn teardown_running(running: Running) {
    running.detached.store(true, Ordering::SeqCst);
    clear_pid_file(running.lane, running.pid_file.clone()).await;
    running.process.kill();
    let _ = mixdog_rt::time::timeout(STOP_GRACE, running.process.wait()).await;
}
