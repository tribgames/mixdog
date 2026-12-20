//! The children one transcription starts (ffmpeg, whisper-server, the listener-ownership query), what is posted to the
//! server, the listener query on every platform and the Windows tree-kill command.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::process::ProcessManager;
use mixdog_protocol::ProcessHandle;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::pipeline::tests::Fixed;
use super::pipeline::{ServerContract, VoicePipeline};
use super::runtime::{RuntimeManifest, SERVER_NAME};
use super::whisper_owner::{Os, listener_owned_on, listener_pids_include, tree_kill_command};
use super::whisper_server::{ProcessAudioTools, WhisperServer, server_args};
use super::whisper_test_support::{Scripted, WHISPER_PID};
use crate::tidy::process::Processes;

fn ext() -> &'static str {
    if cfg!(windows) { ".exe" } else { "" }
}

fn install(root: &std::path::Path) -> RuntimeManifest {
    let put = |rel: &str, bytes: &[u8]| {
        let p = root.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    };
    put("voice-runtime/active-version", b"whisper-1.7.0-vulkan");
    put(&format!("voice-runtime/whisper-1.7.0-vulkan/Release/whisper-cli{}", ext()), b"x");
    put(&format!("voice-runtime/whisper-1.7.0-vulkan/Release/{SERVER_NAME}"), b"x");
    put("voice/models/ggml-small.bin", b"model");
    put("voice/models/ggml-silero.bin", b"silero");
    put("ffmpeg-runtime/active-version", b"ffmpeg-6");
    put(&format!("ffmpeg-runtime/ffmpeg-6/ffmpeg{}", ext()), b"x");
    put("in/clip.ogg", b"ogg");
    RuntimeManifest {
        version: "1.7.0".into(),
        variants: vec![("vulkan".into(), format!("Release/whisper-cli{}", ext()))],
        model_key: "standard".into(),
        model_id: "standard".into(),
        model_filename: "ggml-small.bin".into(),
        model_size: 5,
        ffmpeg_executable: Some(format!("ffmpeg{}", ext())),
        vad: Some(super::runtime::tests::silero_pin("ggml-silero.bin")),
    }
}

fn pipeline(dir: &std::path::Path, voice: Value) -> (Arc<VoicePipeline>, Arc<WhisperServer>, Arc<Scripted>) {
    let manager = Scripted::new();
    let processes = Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io);
    let server = Arc::new(WhisperServer::new(0, None, &processes));
    let pipeline = Arc::new(VoicePipeline::new(
        dir.to_owned(),
        install(dir),
        Arc::new(Fixed(voice)),
        server.clone(),
        Arc::new(ProcessAudioTools(processes)),
        mixdog_rt::testing::tokens().durability_io,
    ));
    (pipeline, server, manager)
}

fn calls_of(manager: &Scripted, file: &str) -> Vec<Value> {
    manager.calls.lock().unwrap().iter().filter(|c| c["file"] == file).cloned().collect()
}

#[tokio::test]
async fn one_transcription_converts_the_audio_starts_the_server_and_posts_the_wav_with_the_language() {
    let dir = tempfile::tempdir().unwrap();
    let (pipeline, server, manager) =
        pipeline(dir.path(), json!({"enabled": true, "language": "ko", "transcription": {"threadCount": 3, "maxDurationSec": 600}}));
    let text = pipeline
        .transcribe_with_prompt(&dir.path().join("in").join("clip.ogg"), Some("att-1"), Some("Mixdog, TypeScript."), &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(text.as_deref(), Some("hello world"));

    let probe = &calls_of(&manager, "ffprobe")[0];
    assert!(probe["args"].as_array().unwrap().iter().any(|a| a == "format=duration"), "the duration gate probes the container");
    let ffmpeg = &calls_of(&manager, "ffmpeg")[0];
    let args: Vec<String> = ffmpeg["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect();
    let at = |flag: &str| args.iter().position(|a| a == flag).unwrap();
    assert!(args[at("-i") + 1].ends_with("clip.ogg"));
    assert_eq!((args[at("-ar") + 1].as_str(), args[at("-ac") + 1].as_str(), args[at("-threads") + 1].as_str()), ("16000", "1", "3"));
    assert_eq!(args[at("-progress") + 1].as_str(), "pipe:2");
    assert!(args.last().unwrap().ends_with("clip.wav"));

    let started = &calls_of(&manager, "whisper-server")[0];
    let args: Vec<&str> = started["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap()).collect();
    assert_eq!(args[0], "--model");
    assert!(args[1].ends_with("ggml-small.bin"));
    assert_eq!((&args[2..4], args[6], args[7]), (&["--host", "127.0.0.1"][..], "-t", "3"));
    assert_eq!(&args[8..16], &["-bs", "5", "-bo", "5", "-sns", "-nlp", "-pp", "-nfa"]);
    assert_eq!((args[16], args[17]), ("--vad", "-vm"));
    assert!(args[18].ends_with("ggml-silero.bin"), "{args:?}");
    assert_eq!(&args[19..], &["-vt", "0.5", "-vspd", "250", "-vsd", "100", "-vp", "30"]);

    let requests = manager.requests_shared.lock().unwrap().clone();
    // The first request is the warm-up the start runs; the transcription is the second.
    assert_eq!(requests.len(), 2);
    assert_eq!(
        (requests[1]["method"].as_str(), requests[1]["url"].as_str(), requests[1]["multipart"].as_bool()),
        (Some("POST"), Some("/inference"), Some(true))
    );
    let fields: Vec<(&str, Option<&str>)> =
        requests[1]["fields"].as_array().unwrap().iter().map(|f| (f["name"].as_str().unwrap(), f["value"].as_str())).collect();
    assert_eq!(
        fields,
        vec![
            ("file", None),
            ("response_format", Some("verbose_json")),
            ("temperature", Some("0.0")),
            ("temperature_inc", Some("0.2")),
            ("entropy_thold", Some("2.4")),
            ("logprob_thold", Some("-1.0")),
            ("no_speech_thold", Some("0.6")),
            ("language", Some("ko")),
            ("prompt", Some("Mixdog, TypeScript."))
        ]
    );

    // The pid file records the child while it runs and goes with it when it dies on its own.
    let pid_path = dir.path().join("voice-runtime").join("whisper-server.pid.json");
    let recorded: Value = serde_json::from_str(&std::fs::read_to_string(&pid_path).unwrap()).unwrap();
    assert_eq!((recorded["pid"].as_u64(), recorded["host"].as_str()), (Some(u64::from(WHISPER_PID)), Some("127.0.0.1")));
    let handle = ProcessHandle(manager.servers.lock().unwrap().keys().next().unwrap().clone());
    manager.kill(&handle).unwrap();
    for _ in 0..400 {
        if !pid_path.exists() {
            break;
        }
        mixdog_rt::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(!pid_path.exists(), "the exit watcher clears the pid file");
    server.stop().await;
}

/// Defect caught: a `.wav` take (Android native dictation) was converted onto itself, which ffmpeg refuses.
#[tokio::test]
async fn a_wav_take_converts_into_a_distinct_file() {
    let dir = tempfile::tempdir().unwrap();
    let (pipeline, server, manager) = pipeline(dir.path(), json!({"enabled": true, "language": "ko"}));
    let take = dir.path().join("in").join("take.wav");
    std::fs::write(&take, b"RIFF").unwrap();
    let text = pipeline.transcribe(&take, Some("att-wav"), &CancellationToken::new()).await.unwrap();
    assert_eq!(text.as_deref(), Some("hello world"));

    let ffmpeg = &calls_of(&manager, "ffmpeg")[0];
    let args: Vec<String> = ffmpeg["args"].as_array().unwrap().iter().map(|a| a.as_str().unwrap().to_owned()).collect();
    let input = &args[args.iter().position(|a| a == "-i").unwrap() + 1];
    let output = args.last().unwrap();
    assert_eq!(std::path::Path::new(input), take);
    assert_ne!(input, output, "ffmpeg cannot edit a file in place");
    assert!(output.ends_with("take.converted.wav"), "{output}");
    assert_eq!(std::fs::read(&take).unwrap(), b"RIFF", "the take itself is left as it was");
    server.stop().await;
}

/// Defect caught: Vulkan whisper-server runs with flash attention and verbose_json language probabilities enabled,
/// turning short utterances into ~17 s stalls, or `-nfa` leaks onto Metal builds or is guessed from directory names.
#[test]
fn vulkan_runtime_disables_flash_attention_and_skips_language_probs() {
    let contract = |server_cmd: &str, backend: Option<&str>| ServerContract {
        server_cmd: std::path::PathBuf::from(server_cmd),
        model_path: std::path::PathBuf::from("models/ggml-large-v3-turbo-q8_0.bin"),
        thread_count: 5,
        host: "127.0.0.1".into(),
        backend: backend.map(str::to_owned),
        vad_model: None,
    };
    // Manifest backend controls `-nfa`, even when the directory name does not end in `-vulkan`.
    let vulkan = server_args(&contract("voice-runtime/custom-dir/whisper-server.exe", Some("vulkan")), 8771);
    assert_eq!(&vulkan[8..], &["-bs", "5", "-bo", "5", "-sns", "-nlp", "-pp", "-nfa"]);

    // Directory name `whisper-*-vulkan` alone must not toggle `-nfa` when manifest backend is not vulkan.
    let metal = server_args(&contract("voice-runtime/whisper-1.10.2-vulkan/whisper-server", Some("metal")), 8771);
    assert_eq!(&metal[8..], &["-bs", "5", "-bo", "5", "-sns", "-nlp", "-pp"]);
}

/// Defect caught: the server decoded silence and noise whole (phantom subtitle credits) because Silero VAD was never
/// enabled, or VAD flags were passed without an installed weight (the server refuses to start).
#[test]
fn the_server_runs_silero_vad_only_with_an_installed_weight() {
    let contract = |vad: Option<&str>| ServerContract {
        server_cmd: "whisper-server".into(),
        model_path: "m.bin".into(),
        thread_count: 1,
        host: "127.0.0.1".into(),
        backend: Some("metal".into()),
        vad_model: vad.map(Into::into),
    };
    let with = server_args(&contract(Some("voice/models/ggml-silero-v5.1.2.bin")), 8771);
    assert_eq!(&with[15..], &["--vad", "-vm", "voice/models/ggml-silero-v5.1.2.bin", "-vt", "0.5", "-vspd", "250", "-vsd", "100", "-vp", "30"]);
    assert!(!server_args(&contract(None), 8771).iter().any(|arg| arg.starts_with("--vad") || arg.starts_with("-v")));
}

#[tokio::test]
async fn a_second_transcription_of_the_same_attachment_starts_no_child() {
    let dir = tempfile::tempdir().unwrap();
    let (pipeline, server, manager) = pipeline(dir.path(), json!({"enabled": true, "language": "en"}));
    let audio = dir.path().join("in").join("clip.ogg");
    let first = pipeline.transcribe(&audio, Some("att-1"), &CancellationToken::new()).await.unwrap();
    let children = manager.calls.lock().unwrap().len();
    let second = pipeline.transcribe(&audio, Some("att-1"), &CancellationToken::new()).await.unwrap();
    assert_eq!((first, second), (Some("hello world".to_owned()), Some("hello world".to_owned())));
    assert_eq!(manager.calls.lock().unwrap().len(), children);
    assert_eq!(manager.requests_shared.lock().unwrap().len(), 2, "the warm-up and one transcription");
    server.stop().await;
}

/// Defect caught: a saved vocabulary never reaches whisper-server, so a fresh session with no context still sends no hint.
#[tokio::test]
async fn a_saved_vocabulary_reaches_the_inference_prompt_of_a_session_without_context() {
    use std::sync::Mutex;

    use async_trait::async_trait;
    use mixdog_core_api::ids::{ConnectionId, Method, ThreadId};
    use mixdog_core_api::{CallContext, CoreRequest, DomainService, Reply};
    use mixdog_protocol::Origin;

    use super::pipeline::VoiceSettingsSource;
    use super::service::{ProgressHints, VoiceService};
    use super::setup::{Missing, ProgressHint, VoiceEnabledStore, VoiceInstaller, VoiceSetup, VoiceVocabularyStore};

    struct Live(Mutex<Value>);
    impl VoiceSettingsSource for Live {
        fn voice_section(&self) -> Value {
            self.0.lock().unwrap().clone()
        }
    }
    #[async_trait]
    impl VoiceVocabularyStore for Live {
        async fn write_vocabulary(&self, terms: Vec<String>) -> Result<(), String> {
            self.0.lock().unwrap()["vocabulary"] = json!(terms);
            Ok(())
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

    let dir = tempfile::tempdir().unwrap();
    let manager = Scripted::new();
    let processes = Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io);
    let server = Arc::new(WhisperServer::new(0, None, &processes));
    let settings = Arc::new(Live(Mutex::new(json!({"enabled": true, "language": "ko"}))));
    let pipeline = Arc::new(VoicePipeline::new(
        dir.path().to_owned(),
        install(dir.path()),
        settings.clone(),
        server.clone(),
        Arc::new(ProcessAudioTools(processes)),
        mixdog_rt::testing::tokens().durability_io,
    ));
    let setup = Arc::new(VoiceSetup::new(pipeline.clone(), Arc::new(Enabled), Arc::new(NoInstall)));
    let service = VoiceService::new(pipeline, setup, Arc::new(NoHints)).with_vocabulary_store(settings);
    let request = |method: &'static str, params: Value| CoreRequest {
        method: Method(method),
        params,
        op: None,
        ctx: CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new()),
    };

    let Reply::Value(status) = service.call(request("voice/setVoiceVocabulary", json!({"terms": ["Kubernetes", "", "김서연"]}))).await.unwrap() else {
        panic!("a status reply");
    };
    assert_eq!(status["vocabulary"], json!({"terms": ["Kubernetes", "김서연"], "used": ["Kubernetes", "김서연"], "dropped": []}));

    service.call(request("voice/transcribeAudio", json!({"input": {"data": "YWJj", "mimeType": "audio/ogg"}}))).await.unwrap();
    let requests = manager.requests_shared.lock().unwrap().clone();
    let inference = requests.iter().rev().find(|r| r["url"] == "/inference").expect("an /inference request");
    let prompt = inference["fields"].as_array().unwrap().iter().find(|f| f["name"] == "prompt").and_then(|f| f["value"].as_str());
    assert_eq!(prompt, Some("네, 오후 3시까지 PR 2개를 리뷰하고 작업을 이어서 진행할게요. 김서연, Kubernetes."));
    server.stop().await;
}

#[tokio::test]
async fn a_file_over_the_size_gate_is_skipped_before_any_child_starts() {
    let dir = tempfile::tempdir().unwrap();
    let (pipeline, _server, manager) = pipeline(dir.path(), json!({"enabled": true, "transcription": {"maxFileSizeMB": 0.000001}}));
    let text = pipeline.transcribe(&dir.path().join("in").join("clip.ogg"), None, &CancellationToken::new()).await.unwrap();
    assert_eq!(text, None);
    assert!(manager.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_listener_query_asks_and_decides_on_every_platform() {
    let cwd = std::env::temp_dir();
    for (os, owner, query_works, expected) in [
        (Os::Windows, WHISPER_PID, true, true),
        (Os::Windows, 7, true, false),
        (Os::Windows, WHISPER_PID, false, false),
        (Os::Linux, WHISPER_PID, true, true),
        (Os::Linux, 7, true, false),
        (Os::Linux, WHISPER_PID, false, false),
        (Os::Other, WHISPER_PID, true, true),
        (Os::Other, 7, true, false),
        (Os::Other, WHISPER_PID, false, false),
    ] {
        let manager = Scripted::new();
        manager.listener_port.store(18771, Ordering::SeqCst);
        *manager.listener_os.lock().unwrap() = Some(os);
        *manager.listener_pid.lock().unwrap() = query_works.then_some(owner);
        let processes = Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io);
        let owned = listener_owned_on(os, &processes, "127.0.0.1", 18771, WHISPER_PID, &cwd, &CancellationToken::new()).await;
        assert_eq!(owned, expected, "{os:?} owner {owner} query {query_works}");
        let asked = manager.calls.lock().unwrap().clone();
        assert_eq!(asked.len(), 1, "one query");
        let program = asked[0]["file"].as_str().unwrap().to_lowercase();
        let args = asked[0]["args"].to_string();
        match os {
            Os::Windows => assert!(program.ends_with("powershell.exe") && args.contains("Get-NetTCPConnection") && args.contains("-LocalPort {PORT}")),
            Os::Linux => assert!(program == "ss" && args.contains("sport = :{PORT}")),
            Os::Other => assert!(program == "lsof" && args.contains("-iTCP@127.0.0.1:{PORT}") && args.contains("-sTCP:LISTEN")),
        }
    }
    let manager = Scripted::new();
    let processes = Processes::new(manager.clone(), mixdog_rt::testing::tokens().durability_io);
    assert!(!listener_owned_on(Os::Linux, &processes, "127.0.0.1", 18771, 0, &cwd, &CancellationToken::new()).await, "no pid, no query");
    assert!(manager.calls.lock().unwrap().is_empty());
    assert!(
        !listener_owned_on(Os::Windows, &processes, "1.2.3.4'; x", 18771, 5, &cwd, &CancellationToken::new()).await,
        "a host that is not an address is never put in a command"
    );
    assert!(manager.calls.lock().unwrap().is_empty());
}

#[test]
fn listener_pid_lines_match_whole_trimmed_lines_only() {
    assert!(listener_pids_include("12\r\n 345 \r\n", 345));
    assert!(!listener_pids_include("12\r\n3456\r\n", 345));
    assert!(!listener_pids_include("", 345));
}

#[test]
fn the_windows_tree_kill_is_an_encoded_command_naming_the_pid_and_the_alive_instant() {
    use base64::Engine as _;
    let (command, args) = tree_kill_command(4242, 1_700_000_000_000);
    assert!(command.to_lowercase().ends_with("powershell.exe"));
    assert_eq!(args[..3], ["-NoProfile", "-NonInteractive", "-EncodedCommand"]);
    let units: Vec<u16> = base64::engine::general_purpose::STANDARD.decode(&args[3]).unwrap().chunks(2).map(|b| u16::from_le_bytes([b[0], b[1]])).collect();
    let script = String::from_utf16(&units).unwrap();
    assert!(script.contains("-Pids @(4242)") && script.contains("-AliveAt "), "{script}");
}
