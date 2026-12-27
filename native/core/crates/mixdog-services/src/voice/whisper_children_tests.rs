//! The children one transcription starts (ffmpeg, whisper-server, the listener-ownership query), what is posted to the
//! server, the listener query on every platform and the Windows tree-kill command.

use std::sync::Arc;

use mixdog_core_api::domain::process::ProcessManager;
use mixdog_protocol::ProcessHandle;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::pipeline::VoicePipeline;
use super::pipeline::tests::Fixed;
use super::runtime::{RuntimeManifest, SERVER_NAME};
use super::whisper_owner::{listener_pids_include, tree_kill_command};
use super::whisper_server::{ProcessAudioTools, WhisperServer};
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
