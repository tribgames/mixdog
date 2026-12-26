//! State-machine tests for Local Provider runtime updates: GitHub stable-release resolution,
//! unchanged `cudart` reuse, SHA-256 verification, `llama-server --version` smoke check,
//! busy-request refusal, idle server stop, revert, two-runtime retention, and service RPC errors.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::{
    CommandSpec, ExitStatus, OutputStream, ProcessError, ProcessEvent, ProcessExit, ProcessInfo, ProcessManager, PtySize, SpawnRequest, SpawnedProcess,
};
use mixdog_core_api::ids::Method;
use mixdog_core_api::{CallContext, CoreError, CoreRequest, DomainService, Reply};
use mixdog_protocol::ProcessHandle;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::assets::{Body, Fetched, Fetcher, LLAMA_CPP_RELEASES_API_BASE, RuntimeUpdateErrorCode};
use super::catalog::{RuntimeInstallState, RuntimeSlot};
use super::hugging_face::{HfHttp, RangeResponse};
use super::installations::wait as wait_install;
use super::provider::{LocalProvider, Parts, ToolSettings};
use super::server_process::{ExitInfo, Health, Launch, Launcher, LogSink, RunningProcess, StartSpec, Timing};
use super::service::{LocalProviderService, LocalProviderSettings};
use crate::tidy::process::Processes;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

struct BytesBody(Option<Vec<u8>>);

#[async_trait]
impl Body for BytesBody {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.0.take())
    }
}

struct ChunkedGatedBody {
    first: Option<Vec<u8>>,
    rest: Option<Vec<u8>>,
    first_sent: Arc<Notify>,
    release: Arc<Notify>,
}

#[async_trait]
impl Body for ChunkedGatedBody {
    async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
        if let Some(chunk) = self.first.take() {
            return Ok(Some(chunk));
        }
        if let Some(rest) = self.rest.take() {
            self.first_sent.notify_one();
            self.release.notified().await;
            return Ok(Some(rest));
        }
        Ok(None)
    }
}

#[derive(Default)]
struct FakeFetcher {
    routes: Mutex<HashMap<String, (u16, Vec<u8>)>>,
    requests: Mutex<Vec<String>>,
    request_offsets: Mutex<Vec<(String, i64)>>,
    gate: Mutex<Option<(String, Arc<Notify>, Arc<Notify>)>>,
    chunk_gate: Mutex<Option<(String, usize, Arc<Notify>, Arc<Notify>)>>,
}

impl FakeFetcher {
    fn set(&self, url: impl Into<String>, status: u16, body: impl Into<Vec<u8>>) {
        self.routes.lock().unwrap().insert(url.into(), (status, body.into()));
    }

    fn gate_url(&self, url_substring: impl Into<String>) -> (Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.gate.lock().unwrap() = Some((url_substring.into(), entered.clone(), release.clone()));
        (entered, release)
    }

    fn gate_after_first_bytes(&self, url_substring: impl Into<String>, first_bytes: usize) -> (Arc<Notify>, Arc<Notify>) {
        let first_sent = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.chunk_gate.lock().unwrap() = Some((url_substring.into(), first_bytes, first_sent.clone(), release.clone()));
        (first_sent, release)
    }

    fn requested_urls(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    fn requested_offsets(&self) -> Vec<(String, i64)> {
        self.request_offsets.lock().unwrap().clone()
    }

    fn clear_requests(&self) {
        self.requests.lock().unwrap().clear();
        self.request_offsets.lock().unwrap().clear();
    }
}

#[async_trait]
impl Fetcher for FakeFetcher {
    async fn get(&self, url: &str, from: i64) -> Result<Fetched, String> {
        self.requests.lock().unwrap().push(url.to_owned());
        self.request_offsets.lock().unwrap().push((url.to_owned(), from));
        let matched_gate = {
            let mut gate = self.gate.lock().unwrap();
            if gate.as_ref().is_some_and(|(sub, _, _)| url.contains(sub.as_str())) { gate.take() } else { None }
        };
        if let Some((_, entered, release)) = matched_gate {
            entered.notify_one();
            release.notified().await;
        }
        let Some((status, data)) = self.routes.lock().unwrap().get(url).cloned() else {
            return Ok(Fetched { status: 404, content_length: Some(0), https: true, body: Box::new(BytesBody(None)) });
        };
        let slice = if from > 0 && (from as usize) <= data.len() { data[from as usize..].to_vec() } else { data };
        let status = if from > 0 && status == 200 { 206 } else { status };
        let matched_chunk = {
            let mut cg = self.chunk_gate.lock().unwrap();
            if cg.as_ref().is_some_and(|(sub, _, _, _)| url.contains(sub.as_str())) { cg.take() } else { None }
        };
        let body: Box<dyn Body> = if let Some((_, first_len, first_sent, release)) = matched_chunk {
            let split = first_len.min(slice.len());
            Box::new(ChunkedGatedBody { first: Some(slice[..split].to_vec()), rest: Some(slice[split..].to_vec()), first_sent, release })
        } else {
            Box::new(BytesBody(Some(slice.clone())))
        };
        Ok(Fetched { status, content_length: Some(slice.len() as i64), https: url.starts_with("https://"), body })
    }
}

struct NoHf;

#[async_trait]
impl HfHttp for NoHf {
    async fn get_json(&self, _: &str, _: usize) -> Result<Value, String> {
        Err("offline".into())
    }
    async fn get_range(&self, _: &str, _: u64) -> Result<RangeResponse, String> {
        Err("offline".into())
    }
}

struct Replay {
    events: VecDeque<ProcessEvent>,
    entered: Option<Arc<Notify>>,
    release: Option<CancellationToken>,
}

#[async_trait]
impl EventSource<ProcessEvent> for Replay {
    async fn next(&mut self) -> Option<ProcessEvent> {
        if let Some(entered) = self.entered.take() {
            entered.notify_one();
        }
        if let Some(release) = &self.release {
            release.cancelled().await;
        }
        self.events.pop_front()
    }
}

type ExtractGate = (String, Arc<Notify>, Arc<Notify>, CancellationToken);

/// Fake `ProcessManager` that handles archive extraction (writes extracted files from `archive_files`
/// keyed by archive filename into `$MIXDOG_LOCAL_DESTINATION`), `nvidia-smi` hardware probes,
/// and `--version` smoke checks.
struct FakeProcesses {
    /// archive filename -> list of `(relative_path, content)` written on extract
    archive_files: Mutex<HashMap<String, Vec<(String, Vec<u8>)>>>,
    extract_error: Mutex<Option<String>>,
    extract_gate: Mutex<Option<ExtractGate>>,
    kill_notifies: Mutex<HashMap<String, Arc<Notify>>>,
    smoke_code: AtomicI32,
    smoke_output: Mutex<String>,
    smoke_calls: AtomicUsize,
    smoke_notified: Arc<Notify>,
    replies: Mutex<HashMap<String, Replay>>,
}

impl FakeProcesses {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            archive_files: Mutex::default(),
            extract_error: Mutex::default(),
            extract_gate: Mutex::default(),
            kill_notifies: Mutex::default(),
            smoke_code: AtomicI32::new(0),
            smoke_output: Mutex::new("version: 1.1.1 (build 12977)\n".into()),
            smoke_calls: AtomicUsize::new(0),
            smoke_notified: Arc::new(Notify::new()),
            replies: Mutex::default(),
        })
    }

    fn register_archive(&self, archive_name: &str, files: Vec<(&str, &[u8])>) {
        self.archive_files.lock().unwrap().insert(archive_name.to_owned(), files.into_iter().map(|(p, b)| (p.to_owned(), b.to_vec())).collect());
    }

    fn set_extract_error(&self, error: Option<&str>) {
        *self.extract_error.lock().unwrap() = error.map(str::to_owned);
    }

    fn gate_extract(&self, archive_substring: impl Into<String>) -> (Arc<Notify>, Arc<Notify>, CancellationToken) {
        let entered = Arc::new(Notify::new());
        let killed = Arc::new(Notify::new());
        let release = CancellationToken::new();
        *self.extract_gate.lock().unwrap() = Some((archive_substring.into(), entered.clone(), killed.clone(), release.clone()));
        (entered, killed, release)
    }

    fn set_smoke(&self, code: i32, output: &str) {
        self.smoke_code.store(code, Ordering::SeqCst);
        *self.smoke_output.lock().unwrap() = output.to_owned();
    }
}

#[async_trait]
impl ProcessManager for FakeProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let CommandSpec::Argv { program, args } = &request.command else { panic!("argv expected") };
        let env = |key: &str| request.env.set.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
        let mut matched_gate = None;
        let (code, stream, text) = if program == "powershell" {
            if let Some(err) = self.extract_error.lock().unwrap().clone() {
                (1, OutputStream::Stderr, err)
            } else {
                let archive = env("MIXDOG_LOCAL_ARCHIVE").expect("archive env");
                let dest = env("MIXDOG_LOCAL_DESTINATION").expect("dest env");
                let name = Path::new(&archive).file_name().unwrap().to_string_lossy().into_owned();
                matched_gate = {
                    let mut gate = self.extract_gate.lock().unwrap();
                    if gate.as_ref().is_some_and(|(sub, _, _, _)| name.contains(sub.as_str())) { gate.take() } else { None }
                };
                if let Some(files) = self.archive_files.lock().unwrap().get(&name).cloned() {
                    for (rel, bytes) in files {
                        let out = Path::new(&dest).join(rel);
                        if let Some(parent) = out.parent() {
                            fs::create_dir_all(parent).unwrap();
                        }
                        fs::write(&out, bytes).unwrap();
                    }
                    (0, OutputStream::Stderr, String::new())
                } else {
                    (1, OutputStream::Stderr, format!("unexpected archive {name}"))
                }
            }
        } else if program == "nvidia-smi" {
            (0, OutputStream::Stdout, "0, GPU-01234567-89ab-cdef-0123-456789abcdef, NVIDIA GeForce RTX 3090, 24576, 20000\n".into())
        } else if args.iter().any(|a| a == "--version") {
            self.smoke_calls.fetch_add(1, Ordering::SeqCst);
            self.smoke_notified.notify_waiters();
            (self.smoke_code.load(Ordering::SeqCst), OutputStream::Stderr, self.smoke_output.lock().unwrap().clone())
        } else {
            (1, OutputStream::Stderr, format!("unexpected command {program} {args:?}"))
        };
        let mut events = VecDeque::new();
        if !text.is_empty() {
            events.push_back(ProcessEvent::Output { seq: 0, stream, bytes: text.into_bytes() });
        }
        events.push_back(ProcessEvent::Exited { seq: events.len() as u64, exit: ProcessExit { status: ExitStatus::Code(code), killed: None } });
        let (entered, release) = if let Some((_, entered, killed, release)) = matched_gate {
            self.kill_notifies.lock().unwrap().insert(request.handle.0.clone(), killed);
            (Some(entered), Some(release))
        } else {
            (None, None)
        };
        self.replies.lock().unwrap().insert(request.handle.0.clone(), Replay { events, entered, release });
        Ok(SpawnedProcess { handle: request.handle, pid: 42 })
    }
    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.subscribe(handle, from_seq)
    }
    fn subscribe(&self, handle: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let replay = self.replies.lock().unwrap().remove(&handle.0).ok_or(ProcessError::UnknownHandle)?;
        Ok(Box::new(replay))
    }
    async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
        Err(ProcessError::StdinClosed)
    }
    fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }
    fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
        Err(ProcessError::NotPty)
    }
    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        if let Some(killed) = self.kill_notifies.lock().unwrap().remove(&handle.0) {
            killed.notify_one();
        }
        Ok(())
    }
    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }
}

struct FakeRunning {
    stopped: Arc<AtomicBool>,
    stopped_count: Arc<AtomicUsize>,
    stop_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
    exit_tx: tokio::sync::watch::Sender<Option<ExitInfo>>,
    exit_rx: tokio::sync::watch::Receiver<Option<ExitInfo>>,
}

#[async_trait]
impl RunningProcess for FakeRunning {
    async fn wait(&self) -> ExitInfo {
        let mut rx = self.exit_rx.clone();
        loop {
            if let Some(info) = rx.borrow_and_update().clone() {
                return info;
            }
            rx.changed().await.unwrap();
        }
    }
    fn kill(&self) {
        if !self.stopped.swap(true, Ordering::SeqCst) {
            self.stopped_count.fetch_add(1, Ordering::SeqCst);
        }
        if let Some((entered, release)) = self.stop_gate.lock().unwrap().take() {
            let tx = self.exit_tx.clone();
            tokio::spawn(async move {
                entered.notify_one();
                release.notified().await;
                let _ = tx.send(Some(ExitInfo { exit_code: Some(0), signal: None }));
            });
        } else {
            let _ = self.exit_tx.send(Some(ExitInfo { exit_code: Some(0), signal: None }));
        }
    }
}

#[derive(Default)]
struct FakeLauncher {
    stopped_count: Arc<AtomicUsize>,
    stop_gate: Mutex<Option<(Arc<Notify>, Arc<Notify>)>>,
}

impl FakeLauncher {
    fn gate_stop(&self) -> (Arc<Notify>, Arc<Notify>) {
        let entered = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        *self.stop_gate.lock().unwrap() = Some((entered.clone(), release.clone()));
        (entered, release)
    }
}

#[async_trait]
impl Launcher for FakeLauncher {
    async fn launch(&self, _: &str, _: &[String], _: &str, _: &[(String, String)], _: LogSink) -> Result<Arc<dyn RunningProcess>, String> {
        let stopped = Arc::new(AtomicBool::new(false));
        let (exit_tx, exit_rx) = tokio::sync::watch::channel(None);
        let gate = self.stop_gate.lock().unwrap().take();
        Ok(Arc::new(FakeRunning { stopped, stopped_count: self.stopped_count.clone(), stop_gate: Mutex::new(gate), exit_tx, exit_rx }))
    }
}

struct ReadyHealth;

#[async_trait]
impl Health for ReadyHealth {
    async fn check(&self, _: u16, _: &str) -> bool {
        true
    }
    /// The port of a server that cuts every connection, so its props stay unknown: Windows tries a closed port for 2 s before
    /// it refuses.
    async fn free_port(&self) -> Result<u16, String> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { while listener.accept().await.is_ok() {} });
        Ok(port)
    }
}

fn wire_release(
    fetcher: &FakeFetcher,
    processes: &FakeProcesses,
    semver: &str,
    build: &str,
    llama_zip: &[u8],
    cudart_zip: &[u8],
    llama_sha_override: Option<&str>,
) {
    let nightly_url = format!("https://github.com/ggml-org/llama.cpp/releases/download/{semver}/nightly-tag.txt");
    let latest_json = json!({
        "tag_name": semver,
        "assets": [{
            "name": "nightly-tag.txt",
            "browser_download_url": nightly_url,
            "size": build.len(),
        }],
    });
    fetcher.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/latest"), 200, latest_json.to_string().into_bytes());
    fetcher.set(nightly_url, 200, format!("{build}\n").into_bytes());

    let llama_name = format!("llama-{build}-bin-win-cuda-12.4-x64.zip");
    let llama_url = format!("https://github.com/ggml-org/llama.cpp/releases/download/{build}/{llama_name}");
    let cudart_name = "cudart-llama-bin-win-cuda-12.4-x64.zip";
    let cudart_url = format!("https://github.com/ggml-org/llama.cpp/releases/download/{build}/{cudart_name}");
    let llama_sha = llama_sha_override.map(str::to_owned).unwrap_or_else(|| sha256_hex(llama_zip));
    let cudart_sha = sha256_hex(cudart_zip);

    let tag_json = json!({
        "tag_name": build,
        "assets": [
            {
                "name": llama_name,
                "browser_download_url": llama_url,
                "size": llama_zip.len(),
                "digest": format!("sha256:{llama_sha}"),
            },
            {
                "name": cudart_name,
                "browser_download_url": cudart_url,
                "size": cudart_zip.len(),
                "digest": format!("sha256:{cudart_sha}"),
            },
        ],
    });
    fetcher.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/tags/{build}"), 200, tag_json.to_string().into_bytes());
    fetcher.set(llama_url, 200, llama_zip.to_vec());
    fetcher.set(cudart_url, 200, cudart_zip.to_vec());

    processes.register_archive(&llama_name, vec![("llama-server.exe", format!("binary-{build}").as_bytes())]);
    processes.register_archive(cudart_name, vec![("cudart64_12.dll", b"cudart-dll-bytes")]);
}

fn build_provider(dir: &Path, platform_key: &str, fetcher: Arc<FakeFetcher>, procs: Arc<FakeProcesses>, launcher: Arc<FakeLauncher>) -> Arc<LocalProvider> {
    build_provider_with_manifest(dir, platform_key, fetcher, procs, launcher, None)
}

fn build_provider_with_manifest(
    dir: &Path,
    platform_key: &str,
    fetcher: Arc<FakeFetcher>,
    procs: Arc<FakeProcesses>,
    launcher: Arc<FakeLauncher>,
    manifest_override: Option<Value>,
) -> Arc<LocalProvider> {
    build_provider_with_options(dir, platform_key, fetcher, procs, launcher, manifest_override, true)
}

fn build_provider_with_options(
    dir: &Path,
    platform_key: &str,
    fetcher: Arc<FakeFetcher>,
    procs: Arc<FakeProcesses>,
    launcher: Arc<FakeLauncher>,
    manifest_override: Option<Value>,
    enabled: bool,
) -> Arc<LocalProvider> {
    let processes = Processes::new(procs, mixdog_rt::testing::tokens().durability_io);
    LocalProvider::new_with_manifest(
        Parts {
            data_dir: dir.to_owned(),
            fetcher,
            processes,
            hf_http: Box::new(NoHf),
            launcher,
            health: Arc::new(ReadyHealth),
            timing: Timing::default(),
            idle_ttl_seconds: Some(0),
            platform_key: Some(platform_key.to_owned()),
            enabled,
        },
        manifest_override,
    )
}

fn synthetic_manifest(pin: &str, release: &str, llama_zip: &[u8], cudart_zip: &[u8]) -> Value {
    let llama_name = format!("llama-{pin}-bin-win-cuda-12.4-x64.zip");
    let cudart_name = "cudart-llama-bin-win-cuda-12.4-x64.zip";
    json!({
        "schema": 1,
        "runtime": {
            "version": pin,
            "release": release,
            "source": "https://github.com/ggml-org/llama.cpp",
            "license": "MIT",
            "platforms": {
                "win32-x64-nvidia": {
                    "backend": "CUDA 12.4",
                    "executable": "llama-server.exe",
                    "downloadBytes": (llama_zip.len() + cudart_zip.len()) as i64,
                    "assets": [
                        {
                            "name": llama_name,
                            "url": format!("https://github.com/ggml-org/llama.cpp/releases/download/{pin}/{llama_name}"),
                            "size": llama_zip.len() as i64,
                            "sha256": sha256_hex(llama_zip),
                        },
                        {
                            "name": cudart_name,
                            "url": format!("https://github.com/ggml-org/llama.cpp/releases/download/{pin}/{cudart_name}"),
                            "size": cudart_zip.len() as i64,
                            "sha256": sha256_hex(cudart_zip),
                        },
                    ]
                }
            }
        },
        "models": [
            {
                "id": "test-model",
                "name": "Test Model",
                "filename": "test.gguf",
                "url": "https://example.invalid/test.gguf",
                "size": 16,
                "sha256": "0000000000000000000000000000000000000000000000000000000000000000",
                "estimatedVramBytes": 1_000_000_000i64,
                "minimumVramBytes": 500_000_000i64,
                "contextWindow": 8192,
                "maxContextWindow": 32768,
                "recommended": true
            }
        ]
    })
}

fn seed_runtime_at(dir: &Path, version: &str) {
    let rt_dir = dir.join("local-provider").join("runtime").join(version);
    fs::create_dir_all(&rt_dir).unwrap();
    let bytes = format!("legacy-{version}");
    fs::write(rt_dir.join("llama-server.exe"), &bytes).unwrap();
    let receipt = json!({
        "version": version,
        "platform": "win32-x64-nvidia",
        "assets": [],
        "executable": "llama-server.exe",
        "executableSha256": sha256_hex(bytes.as_bytes()),
    });
    fs::write(rt_dir.join(".mixdog-runtime-verification.json"), receipt.to_string()).unwrap();
}

fn runtime_version_dirs(provider: &LocalProvider) -> Vec<String> {
    let Ok(entries) = fs::read_dir(provider.catalog.runtime_root()) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    names
}

async fn seed_legacy_runtime(provider: &LocalProvider, version: &str) {
    // Ensure startup completed on the empty tempdir before seeding a runtime for manual-update tests.
    provider.wait_startup_ready().await;
    let dir = provider.catalog.runtime_dir_for(version);
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("llama-server.exe"), format!("legacy-{version}")).unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn check_install_reuses_cudart_stops_idle_server_reverts_and_keeps_at_most_two_runtimes() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let launcher = Arc::new(FakeLauncher::default());
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), launcher.clone());

    // Start with a legacy runtime b10621 installed on disk (no state.json yet).
    seed_legacy_runtime(&provider, "b10621").await;
    let initial = provider.status().await.unwrap();
    assert_eq!(initial["runtime"]["installed"], true);
    assert_eq!(initial["runtime"]["version"], "b10621");
    assert_eq!(initial["runtime"]["canRevert"], false);

    // Start an idle server process on b10621 to prove the switch stops it first.
    let spec = StartSpec {
        key: "b10621|m|4096".into(),
        model_id: "m".into(),
        executable: provider.catalog.runtime_executable("win32-x64-nvidia").unwrap().to_string_lossy().into_owned(),
        cwd: provider.catalog.active_runtime_directory("win32-x64-nvidia").to_string_lossy().into_owned(),
        prepare: Box::new(|_| Box::pin(async { Ok(Launch { gpu: None, env: vec![] }) })),
        on_ready: Box::new(|_, _| Box::pin(async {})),
        args: Box::new(|_, _| vec![]),
    };
    provider.server.ensure(spec, None).await.unwrap();
    assert_eq!(provider.server.status()["running"], true);

    // Release 1: v1.1.1 -> b12977
    let cudart_bytes = b"shared-cudart-zip-v12.4";
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-zip-12977", cudart_bytes, None);

    let check1 = provider.check_runtime_update().await.unwrap();
    assert_eq!(check1["currentVersion"], "b10621");
    assert_eq!(check1["latestVersion"], "b12977");
    assert_eq!(check1["latestRelease"], "v1.1.1");
    assert_eq!(check1["updateAvailable"], true);

    let noop = Arc::new(|_| {});
    let after1 = provider.install_runtime_update_inner(None, false, noop.clone(), CancellationToken::new(), None).await.unwrap();
    assert_eq!(after1["runtime"]["version"], "b12977");
    assert_eq!(after1["runtime"]["previousVersion"], "b10621");
    assert_eq!(after1["runtime"]["canRevert"], true);
    assert_eq!(procs.smoke_calls.load(Ordering::SeqCst), 1);
    assert_eq!(launcher.stopped_count.load(Ordering::SeqCst), 1, "idle server was stopped before switching");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621", "b12977"]);

    // Release 2: v1.2.0 -> b13100 with the EXACT SAME cudart zip.
    fetcher.clear_requests();
    wire_release(&fetcher, &procs, "v1.2.0", "b13100", b"llama-zip-13100", cudart_bytes, None);
    let check2 = provider.check_runtime_update().await.unwrap();
    assert_eq!(check2["latestVersion"], "b13100");
    assert_eq!(check2["reusedAssets"], json!(["cudart-llama-bin-win-cuda-12.4-x64.zip"]));
    assert_eq!(check2["downloadBytes"], b"llama-zip-13100".len() as i64);

    fetcher.clear_requests();
    let after2 = provider.install_runtime_update_inner(None, false, noop.clone(), CancellationToken::new(), None).await.unwrap();
    assert_eq!(after2["runtime"]["version"], "b13100");
    assert_eq!(after2["runtime"]["previousVersion"], "b12977");
    assert_eq!(after2["runtime"]["canRevert"], true);
    // cudart must NOT have been downloaded again!
    let urls = fetcher.requested_urls();
    assert!(!urls.iter().any(|u| u.contains("cudart-llama-bin-win-cuda-12.4-x64.zip")), "cudart must not be re-downloaded: {urls:?}");
    assert!(provider.catalog.runtime_dir_for("b13100").join("cudart64_12.dll").is_file());
    // At most two runtimes kept on disk: b10621 was pruned.
    assert_eq!(runtime_version_dirs(&provider), vec!["b12977", "b13100"]);

    // Revert back to b12977.
    let reverted = provider.revert_runtime().await.unwrap();
    assert_eq!(reverted["revertedFrom"], "b13100");
    assert_eq!(reverted["activeVersion"], "b12977");
    assert_eq!(reverted["previousVersion"], "b13100");
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["version"], "b12977");
    assert_eq!(status["runtime"]["previousVersion"], "b13100");
    assert_eq!(status["runtime"]["canRevert"], true);
    assert_eq!(runtime_version_dirs(&provider), vec!["b12977", "b13100"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn hash_mismatch_fails_with_closed_code_and_leaves_current_runtime_active() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    let wrong_sha = sha256_hex(b"expected-different-bytes");
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"corrupted-zip", b"cudart", Some(&wrong_sha));
    provider.check_runtime_update().await.unwrap();

    let err = provider.install_runtime_update_inner(None, false, Arc::new(|_| {}), CancellationToken::new(), None).await.unwrap_err();
    assert_eq!(err.code, RuntimeUpdateErrorCode::HashMismatch);
    assert_eq!(procs.smoke_calls.load(Ordering::SeqCst), 0, "smoke check must not run on bad hash");
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["version"], "b10621");
    assert_eq!(status["runtime"]["update"]["lastError"]["code"], "hash_mismatch");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn smoke_check_failure_leaves_current_runtime_in_use() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    procs.set_smoke(1, "missing VCRUNTIME140.dll");
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-zip", b"cudart", None);
    provider.check_runtime_update().await.unwrap();

    let err = provider.install_runtime_update_inner(None, false, Arc::new(|_| {}), CancellationToken::new(), None).await.unwrap_err();
    assert_eq!(err.code, RuntimeUpdateErrorCode::SmokeCheckFailed);
    assert!(err.detail.contains("missing VCRUNTIME140.dll"), "{}", err.detail);
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["version"], "b10621");
    assert_eq!(status["runtime"]["update"]["lastError"]["code"], "smoke_check_failed");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_request_refuses_switch_and_revert_without_interrupting_request() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-zip", b"cudart", None);
    provider.check_runtime_update().await.unwrap();

    // Hold an in-flight inference request on the queue.
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let inflight = {
        let (q, entered, release) = (provider.queue.clone(), entered.clone(), release.clone());
        tokio::spawn(async move {
            q.run(None, |cancel| async move {
                entered.notify_one();
                release.notified().await;
                assert!(!cancel.is_cancelled(), "busy switch refusal must not cancel in-flight request");
                "finished"
            })
            .await
            .unwrap()
        })
    };
    entered.notified().await;

    let err = provider.install_runtime_update_inner(None, false, Arc::new(|_| {}), CancellationToken::new(), None).await.unwrap_err();
    assert_eq!(err.code, RuntimeUpdateErrorCode::Busy);
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b10621");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621"]);

    // Let the in-flight request finish cleanly; then install succeeds.
    release.notify_one();
    assert_eq!(inflight.await.unwrap(), "finished");
    provider.install_runtime_update_inner(None, false, Arc::new(|_| {}), CancellationToken::new(), None).await.unwrap();
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b12977");

    // Hold another request in flight and confirm revert is also refused as Busy.
    let entered2 = Arc::new(Notify::new());
    let release2 = Arc::new(Notify::new());
    let inflight2 = {
        let (q, entered2, release2) = (provider.queue.clone(), entered2.clone(), release2.clone());
        tokio::spawn(async move {
            q.run(None, |_| async move {
                entered2.notify_one();
                release2.notified().await;
                "done2"
            })
            .await
            .unwrap()
        })
    };
    entered2.notified().await;
    let revert_err = provider.revert_runtime().await.unwrap_err();
    assert_eq!(revert_err.code, RuntimeUpdateErrorCode::Busy);
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b12977");
    release2.notify_one();
    assert_eq!(inflight2.await.unwrap(), "done2");
}

#[tokio::test(flavor = "multi_thread")]
async fn unsupported_platform_and_download_failure_report_closed_error_codes_through_service() {
    struct StubSettings;
    #[async_trait]
    impl LocalProviderSettings for StubSettings {
        async fn persist_idle_ttl(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        async fn catalog_changed(&self) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let unsupported = build_provider(dir.path(), "linux-x64", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    let service = LocalProviderService::new(unsupported, Arc::new(StubSettings));

    let req = CoreRequest { method: Method("localProvider/checkLocalProviderRuntimeUpdate"), params: json!({}), op: None, ctx: CallContext::internal("test") };
    let err = service.call(req).await.unwrap_err();
    match err {
        CoreError::DomainError { domain, code, message, .. } => {
            assert_eq!(domain.as_ref(), "localProvider");
            assert_eq!(code.as_deref(), Some("no_asset_for_platform"));
            assert!(message.as_deref().is_some_and(|m| !m.is_empty()));
        }
        other => panic!("expected DomainError, got {other:?}"),
    }

    // Supported platform with GitHub 503 -> download_failed.
    let dir2 = tempfile::tempdir().unwrap();
    let fetcher2 = Arc::new(FakeFetcher::default());
    fetcher2.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/latest"), 503, b"unavailable".to_vec());
    let supported = build_provider(dir2.path(), "win32-x64-nvidia", fetcher2, procs.clone(), Arc::new(FakeLauncher::default()));
    let service2 = LocalProviderService::new(supported, Arc::new(StubSettings));

    let req2 = CoreRequest { method: Method("localProvider/checkLocalProviderRuntimeUpdate"), params: json!({}), op: None, ctx: CallContext::internal("test") };
    let err2 = service2.call(req2).await.unwrap_err();
    match err2 {
        CoreError::DomainError { code, message, .. } => {
            assert_eq!(code.as_deref(), Some("download_failed"));
            assert!(message.as_deref().is_some_and(|m| m.contains("503")));
        }
        other => panic!("expected DomainError, got {other:?}"),
    }

    // Revert when no previous runtime exists -> nothing_to_revert.
    let req3 = CoreRequest { method: Method("localProvider/revertLocalProviderRuntime"), params: json!({}), op: None, ctx: CallContext::internal("test") };
    let err3 = service2.call(req3).await.unwrap_err();
    match err3 {
        CoreError::DomainError { code, .. } => assert_eq!(code.as_deref(), Some("nothing_to_revert")),
        other => panic!("expected DomainError, got {other:?}"),
    }

    // Successful check through service returns localProvider status alongside update metadata.
    let fetcher3 = Arc::new(FakeFetcher::default());
    wire_release(&fetcher3, &procs, "v1.1.1", "b12977", b"llama-zip", b"cudart", None);
    let ok_provider = build_provider(dir2.path(), "win32-x64-nvidia", fetcher3, procs, Arc::new(FakeLauncher::default()));
    let service3 = LocalProviderService::new(ok_provider, Arc::new(StubSettings));
    let reply = service3
        .call(CoreRequest { method: Method("localProvider/checkLocalProviderRuntimeUpdate"), params: json!({}), op: None, ctx: CallContext::internal("test") })
        .await
        .unwrap();
    let Reply::Value(val) = reply else { panic!("expected value reply") };
    assert_eq!(val["latestVersion"], "b12977");
    assert_eq!(val["latestRelease"], "v1.1.1");
    assert_eq!(val["localProvider"]["runtime"]["update"]["latestVersion"], "b12977");
}

#[tokio::test(flavor = "multi_thread")]
async fn reenabling_provider_never_switches_away_from_selected_runtime() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let manifest = synthetic_manifest("b12977", "v1.1.1", b"pin-zip", b"cudart-zip");
    // Seed a user who updated PAST the pin (b13500 active, b12977 previous, appliedPin b12977).
    seed_runtime_at(dir.path(), "b12977");
    seed_runtime_at(dir.path(), "b13500");
    let state_path = dir.path().join("local-provider").join("runtime").join("state.json");
    fs::write(
        &state_path,
        serde_json::to_vec_pretty(&RuntimeInstallState {
            schema: 1,
            active: Some(RuntimeSlot { version: "b13500".into(), release: Some("v1.3.0".into()), executable: "llama-server.exe".into() }),
            previous: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
            applied_pin: Some("b12977".into()),
        })
        .unwrap(),
    )
    .unwrap();

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;

    let (_, done) = provider.start_runtime_installation(None);
    let status = wait_install(done).await.unwrap();
    assert_eq!(status["runtime"]["version"], "b13500");
    assert_eq!(status["runtime"]["previousVersion"], "b12977");
    assert!(fetcher.requested_urls().is_empty(), "re-enabling must not download");
    assert_eq!(procs.smoke_calls.load(Ordering::SeqCst), 0, "re-enabling must not re-stage");

    // Now revert below the pin to b12977 -> wait, test reverting below pin (b10621 active, b12977 appliedPin).
    let dir2 = tempfile::tempdir().unwrap();
    seed_runtime_at(dir2.path(), "b10621");
    seed_runtime_at(dir2.path(), "b12977");
    fs::write(
        dir2.path().join("local-provider").join("runtime").join("state.json"),
        serde_json::to_vec_pretty(&RuntimeInstallState {
            schema: 1,
            active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
            previous: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
            applied_pin: Some("b12977".into()),
        })
        .unwrap(),
    )
    .unwrap();
    let fetcher2 = Arc::new(FakeFetcher::default());
    let procs2 = FakeProcesses::new();
    let manifest2 = synthetic_manifest("b12977", "v1.1.1", b"pin-zip", b"cudart-zip");
    let provider2 =
        build_provider_with_manifest(dir2.path(), "win32-x64-nvidia", fetcher2.clone(), procs2.clone(), Arc::new(FakeLauncher::default()), Some(manifest2));
    provider2.wait_startup_ready().await;

    let (_, done2) = provider2.start_runtime_installation(None);
    let status2 = wait_install(done2).await.unwrap();
    assert_eq!(status2["runtime"]["version"], "b10621");
    assert_eq!(status2["runtime"]["previousVersion"], "b12977");
    assert!(fetcher2.requested_urls().is_empty());
    assert_eq!(procs2.smoke_calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn automatic_pin_migration_runs_once_when_idle_and_respects_user_revert_until_pin_changes() {
    let dir = tempfile::tempdir().unwrap();
    // Legacy user with b10621 and NO state.json -> pin not yet applied.
    seed_runtime_at(dir.path(), "b10621");

    let cudart_zip = b"shared-cudart-12.4";
    let zip_12977 = b"pinned-llama-12977";
    let manifest_12977 = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);

    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let provider1 = build_provider_with_manifest(
        dir.path(),
        "win32-x64-nvidia",
        fetcher.clone(),
        procs.clone(),
        Arc::new(FakeLauncher::default()),
        Some(manifest_12977.clone()),
    );

    // Wait until startup pin migration hits the download gate, then hold an in-flight request.
    dl_entered.notified().await;
    let req_entered = Arc::new(Notify::new());
    let req_release = Arc::new(Notify::new());
    let inflight = {
        let (q, entered, release) = (provider1.queue.clone(), req_entered.clone(), req_release.clone());
        tokio::spawn(async move {
            q.run(None, |cancel| async move {
                entered.notify_one();
                release.notified().await;
                assert!(!cancel.is_cancelled(), "pin migration must wait for in-flight request");
                "ok"
            })
            .await
            .unwrap()
        })
    };
    req_entered.notified().await;

    // Release download -> staging and smoke check run while request is in flight, but switch waits for idle.
    let smoke_wait = procs.smoke_notified.notified();
    dl_release.notify_one();
    smoke_wait.await;
    assert_eq!(provider1.status().await.unwrap()["runtime"]["version"], "b10621");

    // Finish the in-flight request -> pin migration switches to b12977 automatically.
    let mut ticks = provider1.subscribe();
    req_release.notify_one();
    assert_eq!(inflight.await.unwrap(), "ok");
    loop {
        let st = provider1.status().await.unwrap();
        if st["runtime"]["version"] == "b12977" && st["runtime"]["appliedPin"] == "b12977" {
            assert_eq!(st["runtime"]["previousVersion"], "b10621");
            assert_eq!(st["runtime"]["canRevert"], true);
            break;
        }
        ticks.changed().await.unwrap();
    }
    assert_eq!(runtime_version_dirs(&provider1), vec!["b10621", "b12977"]);
    // The status shows the switch a step before the migration's job has ended, and a revert waits for that end.
    while provider1.runtime_job_active() {
        tokio::task::yield_now().await;
    }

    // User reverts to b10621 because the new build misbehaved for them.
    let reverted = provider1.revert_runtime().await.unwrap();
    assert_eq!(reverted["activeVersion"], "b10621");
    let state_on_disk: RuntimeInstallState = serde_json::from_slice(&fs::read(provider1.catalog.runtime_state_path()).unwrap()).unwrap();
    assert_eq!(state_on_disk.applied_pin.as_deref(), Some("b12977"));

    // Restart with the SAME manifest pin (b12977): user must NOT be moved back to b12977!
    let fetcher2 = Arc::new(FakeFetcher::default());
    let procs2 = FakeProcesses::new();
    let provider2 =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher2.clone(), procs2.clone(), Arc::new(FakeLauncher::default()), Some(manifest_12977));
    provider2.wait_startup_ready().await;
    assert_eq!(provider2.status().await.unwrap()["runtime"]["version"], "b10621");
    assert!(fetcher2.requested_urls().is_empty(), "restart must not re-migrate reverted user");

    // Re-enable via start_runtime_installation: still stays on b10621!
    let (_, done) = provider2.start_runtime_installation(None);
    assert_eq!(wait_install(done).await.unwrap()["runtime"]["version"], "b10621");
    assert!(fetcher2.requested_urls().is_empty());

    // Restart with a NEW manifest pin (b13500): now pin differs from appliedPin -> migrates once!
    let zip_13500 = b"pinned-llama-13500";
    let manifest_13500 = synthetic_manifest("b13500", "v1.3.0", zip_13500, cudart_zip);
    let fetcher3 = Arc::new(FakeFetcher::default());
    let procs3 = FakeProcesses::new();
    wire_release(&fetcher3, &procs3, "v1.3.0", "b13500", zip_13500, cudart_zip, None);
    let provider3 =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher3.clone(), procs3.clone(), Arc::new(FakeLauncher::default()), Some(manifest_13500));
    let mut ticks3 = provider3.subscribe();
    loop {
        let st = provider3.status().await.unwrap();
        if st["runtime"]["version"] == "b13500" && st["runtime"]["appliedPin"] == "b13500" {
            assert_eq!(st["runtime"]["previousVersion"], "b10621");
            break;
        }
        ticks3.changed().await.unwrap();
    }
    // As above: the old build's folder goes when the migration's job ends, a step after the status shows the switch.
    while provider3.runtime_job_active() {
        tokio::task::yield_now().await;
    }
    assert_eq!(runtime_version_dirs(&provider3), vec!["b10621", "b13500"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn extraction_failure_reports_extract_failed_code_and_leaves_current_runtime_active() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    procs.set_extract_error(Some("Expand-Archive: No space left on device"));
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-zip", b"cudart", None);
    provider.check_runtime_update().await.unwrap();

    let err = provider.install_runtime_update_inner(None, false, Arc::new(|_| {}), CancellationToken::new(), None).await.unwrap_err();
    assert_eq!(err.code, RuntimeUpdateErrorCode::ExtractFailed);
    assert!(err.detail.contains("No space left on device"), "{}", err.detail);
    assert_eq!(procs.smoke_calls.load(Ordering::SeqCst), 0, "smoke check must not run on extract failure");
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["version"], "b10621");
    assert_eq!(status["runtime"]["update"]["lastError"]["code"], "extract_failed");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_after_switch_begins_reports_completed_switch_not_aborted() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let launcher = Arc::new(FakeLauncher::default());
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), launcher.clone());
    seed_legacy_runtime(&provider, "b10621").await;

    // Start an idle server with a gated stop so we can cancel right after begin_commit() latches.
    let (stop_entered, stop_release) = launcher.gate_stop();
    let spec = StartSpec {
        key: "b10621|m|4096".into(),
        model_id: "m".into(),
        executable: provider.catalog.runtime_executable("win32-x64-nvidia").unwrap().to_string_lossy().into_owned(),
        cwd: provider.catalog.active_runtime_directory("win32-x64-nvidia").to_string_lossy().into_owned(),
        prepare: Box::new(|_| Box::pin(async { Ok(Launch { gpu: None, env: vec![] }) })),
        on_ready: Box::new(|_, _| Box::pin(async {})),
        args: Box::new(|_, _| vec![]),
    };
    provider.server.ensure(spec, None).await.unwrap();

    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-zip", b"cudart", None);
    provider.check_runtime_update().await.unwrap();

    let (job, done) = provider.start_runtime_update().unwrap();
    let job_id = job["jobId"].as_str().unwrap().to_owned();

    // Once server.stop() is entered, begin_commit() has already latched for the switch.
    stop_entered.notified().await;
    provider.installs.cancel(&job_id).unwrap();
    stop_release.notify_one();

    let status = wait_install(done).await.expect("cancel after switch commit point must report the switch, not aborted");
    assert_eq!(status["runtime"]["version"], "b12977");
    let final_job = provider.installs.status().into_iter().find(|j| j["jobId"] == job_id).unwrap();
    assert_eq!(final_job["state"], "complete");
}

#[tokio::test(flavor = "multi_thread")]
async fn startup_recovers_interrupted_replace_and_cleans_leftover_staging_archives_and_orphans() {
    let dir = tempfile::tempdir().unwrap();
    let rt_root = dir.path().join("local-provider").join("runtime");
    fs::create_dir_all(&rt_root).unwrap();

    // Simulate power loss right after renaming runtime/b12977 -> runtime/.replacing-b12977-9999-1,
    // leaving .staging-*, .state.json.tmp.*, .downloads update archive, and an orphaned 3rd runtime.
    let replacing = rt_root.join(".replacing-b12977-9999-1");
    fs::create_dir_all(&replacing).unwrap();
    fs::write(replacing.join("llama-server.exe"), b"good-b12977-binary").unwrap();

    let staging = rt_root.join(".staging-9999-1");
    fs::create_dir_all(&staging).unwrap();
    fs::write(staging.join("partial.bin"), b"orphaned-staging-bytes").unwrap();

    let downloads = rt_root.join(".downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("llama-b12977-bin-win-cuda-12.4-x64.zip"), b"orphaned-archive").unwrap();

    fs::write(rt_root.join(".state.json.tmp.9999.0"), b"{truncated").unwrap();
    seed_runtime_at(dir.path(), "b10621");
    seed_runtime_at(dir.path(), "b10400"); // 3rd orphaned version not in state.json

    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_root.join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let provider = build_provider(dir.path(), "win32-x64-nvidia", Arc::new(FakeFetcher::default()), FakeProcesses::new(), Arc::new(FakeLauncher::default()));
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["installed"], true);
    assert_eq!(status["runtime"]["version"], "b12977");
    assert_eq!(status["runtime"]["previousVersion"], "b10621");
    assert_eq!(fs::read(rt_root.join("b12977").join("llama-server.exe")).unwrap(), b"good-b12977-binary");
    assert!(!replacing.exists(), ".replacing-* must be restored and gone");
    assert!(!staging.exists(), ".staging-* must be removed");
    assert!(!downloads.exists(), ".downloads update archive must be removed");
    assert!(!rt_root.join(".state.json.tmp.9999.0").exists(), "temp state file must be removed");
    assert_eq!(runtime_version_dirs(&provider), vec!["b10621", "b12977"]);

    // Durable write produces valid state.json with no leftover temp files.
    provider.catalog.write_runtime_state_blocking(&state).unwrap();
    let entries: Vec<String> = fs::read_dir(&rt_root).unwrap().flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
    assert!(!entries.iter().any(|n| n.contains(".tmp.")), "no temp files after durable write: {entries:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn install_update_while_pinned_install_is_running_is_refused_as_busy() {
    struct StubSettings;
    #[async_trait]
    impl LocalProviderSettings for StubSettings {
        async fn persist_idle_ttl(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        async fn catalog_changed(&self) {}
    }

    let dir = tempfile::tempdir().unwrap();
    let zip_12977 = b"pinned-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    let service = LocalProviderService::new(provider.clone(), Arc::new(StubSettings));

    // Start pinned runtime install (no runtime installed yet) and hold it mid-download.
    let (_pinned_job, mut pinned_done) = provider.start_runtime_installation(None);
    tokio::select! {
        () = dl_entered.notified() => {}
        _ = pinned_done.changed() => {
            panic!("pinned install ended before download gate: {:?}", pinned_done.borrow().as_ref());
        }
    }

    // Direct call and RPC call to installLocalProviderRuntimeUpdate must refuse as busy, not join.
    let direct_err = provider.start_runtime_update().unwrap_err();
    assert_eq!(direct_err.code, RuntimeUpdateErrorCode::Busy);

    let rpc_err = service
        .call(CoreRequest {
            method: Method("localProvider/installLocalProviderRuntimeUpdate"),
            params: json!({}),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .unwrap_err();
    match rpc_err {
        CoreError::DomainError { domain, code, .. } => {
            assert_eq!(domain.as_ref(), "localProvider");
            assert_eq!(code.as_deref(), Some("busy"));
        }
        other => panic!("expected DomainError busy, got {other:?}"),
    }

    // Release the pinned install so it finishes cleanly.
    dl_release.notify_one();
    let final_status = wait_install(pinned_done).await.unwrap();
    assert_eq!(final_status["runtime"]["version"], "b12977");
    assert_eq!(final_status["runtime"]["appliedPin"], "b12977");
}

struct RecordingToolSettings {
    epoch: u64,
    activated: Mutex<Vec<u64>>,
}

impl RecordingToolSettings {
    fn new(epoch: u64) -> Arc<Self> {
        Arc::new(Self { epoch, activated: Mutex::default() })
    }

    fn activated_epochs(&self) -> Vec<u64> {
        self.activated.lock().unwrap().clone()
    }
}

#[async_trait]
impl ToolSettings for RecordingToolSettings {
    async fn tool_module_settings(&self) -> Value {
        json!({})
    }

    fn runtime_activation_epoch(&self) -> u64 {
        self.epoch
    }

    async fn runtime_installed(&self, epoch: u64) -> Result<(), String> {
        self.activated.lock().unwrap().push(epoch);
        Ok(())
    }
}

/// An owner whose activation waits to be released, holding the runtime job open after its switch.
#[derive(Default)]
struct GatedToolSettings {
    entered: Notify,
    release: Notify,
}

#[async_trait]
impl ToolSettings for GatedToolSettings {
    async fn tool_module_settings(&self) -> Value {
        json!({})
    }

    fn runtime_activation_epoch(&self) -> u64 {
        1
    }

    async fn runtime_installed(&self, _: u64) -> Result<(), String> {
        self.entered.notify_one();
        self.release.notified().await;
        Ok(())
    }
}

/// A switch that clears the last failure says so with a tick of its own: the switch's earlier ticks come before the
/// update state changes, and the job's end can be far off. The test holds the update state while the switch reaches
/// it, then reads the ticks once the job waits on its owner's activation.
#[allow(clippy::await_holding_lock, reason = "the held update state is where the switch must wait")]
#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_switch_ticks_after_it_settles_the_update_state() {
    let dir = tempfile::tempdir().unwrap();
    let (zip_12977, cudart_zip) = (b"pinned-llama-12977", b"cudart-12.4");
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let llama_url = "https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip";
    fetcher.set(llama_url, 500, b"unavailable".to_vec());
    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;

    let (_, failed) = provider.start_runtime_installation(None);
    assert!(wait_install(failed).await.is_err());
    assert!(!provider.status().await.unwrap()["runtime"]["update"]["lastError"].is_null());

    fetcher.set(llama_url, 200, zip_12977.to_vec());
    let owner = Arc::new(GatedToolSettings::default());
    let owner_trait: Arc<dyn ToolSettings> = owner.clone();
    provider.attach_tool_settings(Arc::downgrade(&owner_trait));
    let state_path = provider.catalog.runtime_state_path();
    let committed = || {
        fs::read(&state_path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<RuntimeInstallState>(&bytes).ok())
            .is_some_and(|state| state.active.is_some_and(|active| active.version == "b12977"))
    };
    let mut ticks = provider.subscribe();
    let held = provider.hold_runtime_update_state();
    let (_, done) = provider.start_runtime_installation(Some(1));
    while !committed() {
        ticks.changed().await.unwrap();
    }
    ticks.borrow_and_update();
    drop(held);
    owner.entered.notified().await;
    assert!(ticks.has_changed().unwrap(), "the cleared failure reached the status without a tick");
    assert!(provider.status().await.unwrap()["runtime"]["update"]["lastError"].is_null());

    owner.release.notify_one();
    assert_eq!(wait_install(done).await.unwrap()["runtime"]["version"], "b12977");
}

/// With no update check cached there is no verdict to report: a switch that succeeds after a failed one settles
/// "idle", as a revert does, never the "failed" of the attempt it replaced with no error to explain it.
#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_switch_without_a_cached_candidate_settles_idle_after_a_failure() {
    let dir = tempfile::tempdir().unwrap();
    let (zip_12977, cudart_zip) = (b"pinned-llama-12977", b"cudart-12.4");
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let llama_url = "https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip";
    fetcher.set(llama_url, 500, b"unavailable".to_vec());
    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;

    let (_, failed) = provider.start_runtime_installation(None);
    assert!(wait_install(failed).await.is_err());
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "failed");

    fetcher.set(llama_url, 200, zip_12977.to_vec());
    let (_, done) = provider.start_runtime_installation(None);
    assert_eq!(wait_install(done).await.unwrap()["runtime"]["version"], "b12977");
    let update = provider.status().await.unwrap()["runtime"]["update"].clone();
    assert!(update["lastError"].is_null());
    assert_eq!(update["state"], "idle");
}

/// A disk too full to start is told by its code and free bytes on the job, beside the sentence for an older app.
#[tokio::test(flavor = "multi_thread")]
async fn a_runtime_refused_by_a_full_disk_says_so_on_its_job_by_code() {
    use mixdog_fsio::space::{GIB, Space, testing::set_space};
    let dir = tempfile::tempdir().unwrap();
    let (zip, cudart_zip) = (b"pinned-llama-12977", b"cudart-12.4");
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip, cudart_zip);
    let (fetcher, procs) = (Arc::new(FakeFetcher::default()), FakeProcesses::new());
    let provider = build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher, procs, Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;
    set_space(dir.path(), Some(Space { free: 2 * GIB, total: 1000 * GIB }));

    let (_, refused) = provider.start_runtime_installation(None);
    assert!(wait_install(refused).await.unwrap_err().message.contains("The disk is almost full (2.0 GB free)."));
    let status = provider.status().await.unwrap();
    let job = status["installations"].as_array().unwrap().iter().find(|job| job["phase"] == "runtime").unwrap();
    assert_eq!((&job["errorCode"], &job["freeBytes"]), (&json!("LOCAL_PROVIDER_DISK_CRITICAL"), &json!(2 * GIB)));
}

/// A model install the caller waits on answers the full disk by its code and free bytes, as its job row does.
#[tokio::test(flavor = "multi_thread")]
async fn a_waited_model_install_refused_by_a_full_disk_answers_its_code_and_free_bytes() {
    use mixdog_fsio::space::{GIB, Space, testing::set_space};
    struct StubSettings;
    #[async_trait]
    impl LocalProviderSettings for StubSettings {
        async fn persist_idle_ttl(&self, _: u64) -> Result<(), String> {
            Ok(())
        }
        async fn catalog_changed(&self) {}
    }
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b12977");
    let manifest = synthetic_manifest("b12977", "v1.1.1", b"pinned-llama-12977", b"cudart-12.4");
    let (fetcher, procs) = (Arc::new(FakeFetcher::default()), FakeProcesses::new());
    let provider = build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher, procs, Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;
    set_space(dir.path(), Some(Space { free: 2 * GIB, total: 1000 * GIB }));

    let service = LocalProviderService::new(provider, Arc::new(StubSettings));
    let request = CoreRequest {
        method: Method("localProvider/installLocalProviderModel"),
        params: json!({ "modelId": "test-model" }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    let error = service.call(request).await.unwrap_err();
    let CoreError::DomainError { code, detail, message, .. } = error else { panic!("{error:?}") };
    assert_eq!(code.as_deref(), Some("LOCAL_PROVIDER_DISK_CRITICAL"), "{message:?}");
    assert_eq!(detail.as_deref(), Some(&mixdog_protocol::DomainErrorDetail::DiskCritical { free_bytes: 2 * GIB }));
}

/// Finding 1: cancelling an update or dropping an in-flight check restores the state before it.
#[tokio::test(flavor = "multi_thread")]
async fn cancel_update_and_dropped_check_restore_prior_update_state() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    // 1a. Dropped check from "idle" returns to "idle".
    let (check_entered, _check_release) = fetcher.gate_url("/releases/latest");
    let check_provider = provider.clone();
    let check_task = tokio::spawn(async move { check_provider.check_runtime_update().await });
    check_entered.notified().await;
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "checking");
    check_task.abort();
    let _ = check_task.await;
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "idle");

    // 1b. Check succeeds -> "available", then start update, cancel mid-download -> returns to "available".
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-12977-bytes", b"cudart-12.4", None);
    provider.check_runtime_update().await.unwrap();
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "available");

    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");
    let (job, mut done) = provider.start_runtime_update().unwrap();
    let job_id = job["jobId"].as_str().unwrap().to_owned();
    tokio::select! {
        () = dl_entered.notified() => {}
        _ = done.changed() => panic!("update ended before download gate: {:?}", done.borrow().as_ref()),
    }
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "updating");

    provider.installs.cancel(&job_id).unwrap();
    dl_release.notify_one();
    assert_eq!(wait_install(done).await.unwrap_err().message, "aborted");

    let after_cancel = provider.status().await.unwrap();
    assert_eq!(after_cancel["runtime"]["update"]["state"], "available");
    assert!(after_cancel["runtime"]["update"]["lastError"].is_null());

    // 1c. Dropped check from "available" returns to "available".
    let (check_entered2, _check_release2) = fetcher.gate_url("/releases/latest");
    let check_provider2 = provider.clone();
    let check_task2 = tokio::spawn(async move { check_provider2.check_runtime_update().await });
    check_entered2.notified().await;
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "checking");
    check_task2.abort();
    let _ = check_task2.await;
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "available");
}

/// Finding 2: a check running concurrently with an update install does not overwrite `updating`.
#[tokio::test(flavor = "multi_thread")]
async fn check_during_running_update_does_not_overwrite_updating_state() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let provider = build_provider(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()));
    seed_legacy_runtime(&provider, "b10621").await;

    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-12977-bytes", b"cudart-12.4", None);
    provider.check_runtime_update().await.unwrap();

    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");
    let (_job, mut done) = provider.start_runtime_update().unwrap();
    tokio::select! {
        () = dl_entered.notified() => {}
        _ = done.changed() => panic!("update ended before download gate: {:?}", done.borrow().as_ref()),
    }
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "updating");

    // Successful check during install must keep state at "updating".
    let check_ok = provider.check_runtime_update().await.unwrap();
    assert_eq!(check_ok["latestVersion"], "b12977");
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "updating");

    // Failing check during install must also keep state at "updating" with no lastError clobber.
    fetcher.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/latest"), 500, b"boom".to_vec());
    assert!(provider.check_runtime_update().await.is_err());
    let mid_status = provider.status().await.unwrap();
    assert_eq!(mid_status["runtime"]["update"]["state"], "updating");
    assert!(mid_status["runtime"]["update"]["lastError"].is_null());

    // Releasing the install finishes cleanly and moves to "up_to_date".
    dl_release.notify_one();
    let done_status = wait_install(done).await.unwrap();
    assert_eq!(done_status["runtime"]["version"], "b12977");
    assert_eq!(done_status["runtime"]["update"]["state"], "up_to_date");
}

/// Finding 3: enabling with a working runtime selected must not attach to, wait on, or fail with
/// an unrelated running user update, and must still run `runtime_installed` activation.
#[tokio::test(flavor = "multi_thread")]
async fn enabling_during_running_user_update_activates_without_waiting_or_failing() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let manifest = synthetic_manifest("b10621", "v1.0.0", b"pin-10621", b"cudart");
    seed_runtime_at(dir.path(), "b10621");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b10621".into()),
    };
    fs::write(dir.path().join("local-provider").join("runtime").join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;

    let settings_owner = RecordingToolSettings::new(42);
    let owner_trait: Arc<dyn ToolSettings> = settings_owner.clone();
    provider.attach_tool_settings(Arc::downgrade(&owner_trait));

    // Wire a user update whose download will later fail with hash mismatch (bad content).
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"expected-good-zip", b"cudart", None);
    provider.check_runtime_update().await.unwrap();
    fetcher.set("https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip", 200, b"corrupted-zip".to_vec());
    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let (_update_job, mut update_done) = provider.start_runtime_update().unwrap();
    tokio::select! {
        () = dl_entered.notified() => {}
        _ = update_done.changed() => panic!("update ended before download gate: {:?}", update_done.borrow().as_ref()),
    }

    // Enable the provider while user_update is still blocked at the download gate.
    let (_enable_job, enable_done) = provider.start_runtime_installation(Some(42));
    let enable_status = wait_install(enable_done).await.expect("enable must succeed with working runtime selected");
    assert_eq!(enable_status["runtime"]["version"], "b10621");
    assert_eq!(settings_owner.activated_epochs(), vec![42]);

    // Even when the unrelated user_update later fails, enable already activated cleanly.
    dl_release.notify_one();
    assert!(wait_install(update_done).await.is_err());
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b10621");
}

/// Finding 4: the job id returned during a pin migration is the real tracked job id and can be cancelled.
#[tokio::test(flavor = "multi_thread")]
async fn job_id_returned_during_pin_migration_is_tracked_and_cancellable() {
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b10621");
    let zip_12977 = b"pinned-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    dl_entered.notified().await;

    let settings_owner = RecordingToolSettings::new(7);
    let owner_trait: Arc<dyn ToolSettings> = settings_owner.clone();
    provider.attach_tool_settings(Arc::downgrade(&owner_trait));

    let (job, enable_done) = provider.start_runtime_installation(Some(7));
    assert_eq!(job["kind"], "pin_migration");
    let job_id = job["jobId"].as_str().expect("tracked jobId").to_owned();

    // Enable completes immediately with existing b10621 and activates epoch 7.
    let enable_status = wait_install(enable_done).await.unwrap();
    assert_eq!(enable_status["runtime"]["version"], "b10621");
    assert_eq!(settings_owner.activated_epochs(), vec![7]);

    // Cancelling by the returned jobId must find and cancel the pin_migration job (not NotFound).
    let cancelled = provider.installs.cancel(&job_id).expect("jobId must be tracked");
    assert_eq!(cancelled["state"], "cancelling");
    dl_release.notify_one();

    let mut ticks = provider.subscribe();
    while !provider.installs.status().iter().any(|j| j["jobId"] == job_id && j["state"] == "paused") {
        ticks.changed().await.expect("pin migration settles to paused");
    }
}

/// Finding 5: `LocalInstallation` exposes `kind` (`pinned_install` | `pin_migration` | `user_update`)
/// and `startLocalProviderInstallation("runtime")` resumes a paused `user_update` both in-process
/// and after restart instead of completing immediately as a no-op pinned install.
#[tokio::test(flavor = "multi_thread")]
async fn paused_user_update_exposes_kind_and_resumes_same_job_across_pause_and_restart() {
    const FIRST_BATCH: usize = 1024 * 1024;
    let dir = tempfile::tempdir().unwrap();
    let mut zip_12977 = vec![b'a'; FIRST_BATCH];
    zip_12977.extend_from_slice(b"-tail-12977");
    let mut zip_13000 = vec![b'b'; FIRST_BATCH];
    zip_13000.extend_from_slice(b"-tail-13000");
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b10621", "v1.0.0", b"pin-10621", cudart_zip);
    seed_runtime_at(dir.path(), "b10621");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b10621".into()),
    };
    fs::write(dir.path().join("local-provider").join("runtime").join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    // Part A: pause mid-download after a real WRITE_BATCH (1 MiB) flush to `.part`, confirm
    // kind == "user_update", and resume via start_installation("runtime", None).
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", &zip_12977, cudart_zip, None);
    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest.clone()));
    provider.wait_startup_ready().await;
    provider.check_runtime_update().await.unwrap();

    let (chunk_sent, chunk_release) = fetcher.gate_after_first_bytes("llama-b12977-bin-win-cuda-12.4-x64.zip", FIRST_BATCH);
    let (job, mut done) = provider.start_runtime_update().unwrap();
    assert_eq!(job["kind"], "user_update");
    let job_id = job["jobId"].as_str().unwrap().to_owned();
    tokio::select! {
        () = chunk_sent.notified() => {}
        _ = done.changed() => panic!("update ended before chunk gate: {:?}", done.borrow().as_ref()),
    }
    provider.installs.cancel(&job_id).unwrap();
    chunk_release.notify_one();
    assert_eq!(wait_install(done).await.unwrap_err().message, "aborted");

    let paused_status = provider.status().await.unwrap();
    let paused_row = paused_status["installations"].as_array().unwrap().iter().find(|i| i["phase"] == "runtime").unwrap();
    assert_eq!(paused_row["state"], "paused");
    assert_eq!(paused_row["kind"], "user_update");

    fetcher.clear_requests();
    let (resumed_job, resumed_done) = provider.start_installation("runtime", None).await.unwrap();
    assert_eq!(resumed_job["kind"], "user_update");
    let after_resume = wait_install(resumed_done).await.unwrap();
    assert_eq!(after_resume["runtime"]["version"], "b12977");
    assert!(
        fetcher.requested_offsets().iter().any(|(u, from)| u.contains("llama-b12977") && *from == FIRST_BATCH as i64),
        "expected Range resume from byte {FIRST_BATCH}, got {:?}",
        fetcher.requested_offsets()
    );

    // Part B: pause a second update to b13000 after a real WRITE_BATCH flush, simulate restart
    // (fresh provider), confirm paused kind & receivedBytes on disk, and resume.
    wire_release(&fetcher, &procs, "v1.2.0", "b13000", &zip_13000, cudart_zip, None);
    provider.check_runtime_update().await.unwrap();
    let (chunk_sent2, chunk_release2) = fetcher.gate_after_first_bytes("llama-b13000-bin-win-cuda-12.4-x64.zip", FIRST_BATCH);
    let (job2, mut done2) = provider.start_runtime_update().unwrap();
    let job2_id = job2["jobId"].as_str().unwrap().to_owned();
    tokio::select! {
        () = chunk_sent2.notified() => {}
        _ = done2.changed() => panic!("update2 ended before chunk gate: {:?}", done2.borrow().as_ref()),
    }
    provider.installs.cancel(&job2_id).unwrap();
    chunk_release2.notify_one();
    assert_eq!(wait_install(done2).await.unwrap_err().message, "aborted");
    drop(provider);

    let fetcher2 = Arc::new(FakeFetcher::default());
    let procs2 = FakeProcesses::new();
    wire_release(&fetcher2, &procs2, "v1.2.0", "b13000", &zip_13000, cudart_zip, None);
    let provider2 =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher2.clone(), procs2.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider2.wait_startup_ready().await;

    let restarted_status = provider2.status().await.unwrap();
    let disk_paused =
        restarted_status["installations"].as_array().unwrap().iter().find(|i| i["phase"] == "runtime").expect("paused update must survive restart");
    assert_eq!(disk_paused["state"], "paused");
    assert_eq!(disk_paused["kind"], "user_update");
    assert_eq!(disk_paused["receivedBytes"], FIRST_BATCH as i64);

    let (resumed2, resumed2_done) = provider2.start_installation("runtime", None).await.unwrap();
    assert_eq!(resumed2["kind"], "user_update");
    let after_restart_resume = wait_install(resumed2_done).await.unwrap();
    assert_eq!(after_restart_resume["runtime"]["version"], "b13000");
    assert!(
        fetcher2.requested_offsets().iter().any(|(u, from)| u.contains("llama-b13000") && *from == FIRST_BATCH as i64),
        "expected Range resume from byte {FIRST_BATCH} after restart, got {:?}",
        fetcher2.requested_offsets()
    );
}

/// Finding 6: no background pin migration runs while disabled, and startup recovery keeps a partial
/// download of the wanted archive while deleting stale archives.
#[tokio::test(flavor = "multi_thread")]
async fn disabled_provider_skips_pin_migration_and_restart_preserves_wanted_partial_download() {
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b10621");
    let zip_12977 = b"0123456789abcdef-pin-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);

    let downloads = dir.path().join("local-provider").join("runtime").join(".downloads");
    fs::create_dir_all(&downloads).unwrap();
    let wanted_part = downloads.join("llama-b12977-bin-win-cuda-12.4-x64.zip.part");
    let stale_part = downloads.join("llama-b09000-bin-win-cuda-12.4-x64.zip.part");
    fs::write(&wanted_part, &zip_12977[..6]).unwrap();
    fs::write(&stale_part, b"stale-partial-bytes").unwrap();

    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);

    let provider =
        build_provider_with_options(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest), false);
    provider.wait_startup_ready().await;

    assert!(fetcher.requested_urls().is_empty(), "disabled provider must not start background pin migration");
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b10621");
    assert_eq!(fs::read(&wanted_part).unwrap(), &zip_12977[..6], "wanted partial archive must survive startup recovery");
    assert!(!stale_part.exists(), "stale partial archive must be removed");

    // Enabling the provider later triggers the one-time pin migration and resumes from byte 6.
    provider.set_enabled(true);
    let mut ticks = provider.subscribe();
    // The applied pin is the migration's last write: while its folders are swapped, a status read
    // finds no installed runtime and names the manifest's version.
    while provider.status().await.unwrap()["runtime"]["appliedPin"] != "b12977" {
        ticks.changed().await.expect("enabling provider completes deferred pin migration");
    }

    assert_eq!(provider.status().await.unwrap()["runtime"]["appliedPin"], "b12977");
    assert!(
        fetcher.requested_offsets().iter().any(|(u, from)| u.contains("llama-b12977") && *from == 6),
        "expected pin migration to resume from byte 6, got {:?}",
        fetcher.requested_offsets()
    );
}

/// Finding 7: update availability compares version order so a newer pin is never offered a downgrade.
#[tokio::test(flavor = "multi_thread")]
async fn check_runtime_update_uses_version_order_and_never_offers_downgrade() {
    let dir = tempfile::tempdir().unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let manifest = synthetic_manifest("b13500", "v1.3.0", b"pin-13500", b"cudart");
    seed_runtime_at(dir.path(), "b13500");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b13500".into(), release: Some("v1.3.0".into()), executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b13500".into()),
    };
    fs::write(dir.path().join("local-provider").join("runtime").join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    provider.wait_startup_ready().await;

    // Older release b12977 must NOT be offered as an update over active b13500.
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"llama-12977", b"cudart", None);
    let older = provider.check_runtime_update().await.unwrap();
    assert_eq!(older["updateAvailable"], false);
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["update"]["available"], false);
    assert_eq!(status["runtime"]["update"]["state"], "up_to_date");

    // Numeric ordering: b999 must not beat b13500 even though "b999" > "b13500" lexicographically.
    wire_release(&fetcher, &procs, "v0.9.9", "b999", b"llama-999", b"cudart", None);
    let numeric_older = provider.check_runtime_update().await.unwrap();
    assert_eq!(numeric_older["updateAvailable"], false);
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "up_to_date");

    // Strictly newer release b14000 IS offered as an update.
    wire_release(&fetcher, &procs, "v1.4.0", "b14000", b"llama-14000", b"cudart", None);
    let newer = provider.check_runtime_update().await.unwrap();
    assert_eq!(newer["updateAvailable"], true);
    let status_newer = provider.status().await.unwrap();
    assert_eq!(status_newer["runtime"]["update"]["available"], true);
    assert_eq!(status_newer["runtime"]["update"]["state"], "available");
}

/// Finding 8: a `busy` (or `nothing_to_revert`) refusal returns to the caller without mutating runtime update state.
#[tokio::test(flavor = "multi_thread")]
async fn busy_refusal_leaves_runtime_update_state_unchanged() {
    let dir = tempfile::tempdir().unwrap();
    let zip_12977 = b"pinned-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (dl_entered, dl_release) = fetcher.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    let (_pinned_job, mut pinned_done) = provider.start_runtime_installation(None);
    tokio::select! {
        () = dl_entered.notified() => {}
        _ = pinned_done.changed() => panic!("pinned install ended before gate: {:?}", pinned_done.borrow().as_ref()),
    }

    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "idle");

    let busy_err = provider.start_runtime_update().unwrap_err();
    assert_eq!(busy_err.code, RuntimeUpdateErrorCode::Busy);
    let during_busy = provider.status().await.unwrap();
    assert_eq!(during_busy["runtime"]["update"]["state"], "idle", "busy refusal must not set state to failed");
    assert!(during_busy["runtime"]["update"]["lastError"].is_null());

    let revert_busy = provider.revert_runtime().await.unwrap_err();
    assert_eq!(revert_busy.code, RuntimeUpdateErrorCode::Busy);
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "idle");
    assert!(provider.status().await.unwrap()["runtime"]["update"]["lastError"].is_null());

    dl_release.notify_one();
    wait_install(pinned_done).await.unwrap();

    // nothing_to_revert refusal also leaves runtime.update.state unchanged.
    let no_prev = provider.revert_runtime().await.unwrap_err();
    assert_eq!(no_prev.code, RuntimeUpdateErrorCode::NothingToRevert);
    assert_eq!(provider.status().await.unwrap()["runtime"]["update"]["state"], "idle");
    assert!(provider.status().await.unwrap()["runtime"]["update"]["lastError"].is_null());
}

/// Recheck item 2: disabling and re-enabling while a cancelled pin migration is still settling
/// must wait for the cancelled job to finish and start a fresh migration instead of joining the
/// cancelled job and leaving migration paused.
#[tokio::test(flavor = "multi_thread")]
async fn reenabling_during_cancelling_pin_migration_waits_and_runs_migration() {
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b10621");
    let zip_12977 = b"pinned-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (extract_entered, extract_killed, extract_release) = procs.gate_extract("llama-b12977-bin-win-cuda-12.4-x64.zip");

    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest));
    tokio::time::timeout(std::time::Duration::from_secs(30), extract_entered.notified()).await.expect("initial pin migration reached extraction");

    let first_job_id = provider
        .installs
        .status()
        .into_iter()
        .find(|j| j["phase"] == "runtime" && j["kind"] == "pin_migration" && j["state"] == "running")
        .expect("initial pin migration running")["jobId"]
        .as_str()
        .unwrap()
        .to_owned();

    // Disable cancels the running migration; `Processes::run` kills the extraction child and waits
    // for its exit event, keeping the job in `cancelling` until the child exits.
    provider.set_enabled(false);
    tokio::time::timeout(std::time::Duration::from_secs(30), extract_killed.notified())
        .await
        .expect("cancelling pin migration must kill in-flight extraction process");
    assert!(
        provider.installs.status().iter().any(|j| j["jobId"] == first_job_id && j["state"] == "cancelling"),
        "expected first migration job to stay cancelling until extraction child exits"
    );

    // Re-enable while the first migration is still cancelling: `maybe_start_pin_migration` must
    // wait on the cancelling job rather than immediately joining it.
    let mut ticks = provider.subscribe();
    provider.set_enabled(true);
    let mut direct = Box::pin(provider.maybe_start_pin_migration());
    tokio::select! {
        biased;
        res = &mut direct => panic!("re-enable must not join cancelling migration before it settles, got {:?}", res.is_some()),
        () = tokio::task::yield_now() => {}
    }
    assert!(
        provider.installs.status().iter().any(|j| j["jobId"] == first_job_id && j["state"] == "cancelling"),
        "first migration job must still be cancelling before extraction child exits"
    );

    // Letting the killed extraction child exit settles the first job as paused, after which a
    // fresh pin migration runs to completion.
    extract_release.cancel();
    let final_status = match direct.await {
        Some(new_done) => wait_install(new_done).await.expect("fresh pin migration must succeed"),
        None => {
            // `set_enabled(true)`'s spawned task may have already completed the fresh migration
            // and written `appliedPin` before `direct` re-read runtime state.
            while provider.runtime_job_active() {
                ticks.changed().await.expect("background pin migration must settle");
            }
            provider.status().await.unwrap()
        }
    };
    assert_eq!(final_status["runtime"]["version"], "b12977");
    assert_eq!(final_status["runtime"]["appliedPin"], "b12977");
    let final_job =
        provider.installs.status().into_iter().find(|j| j["phase"] == "runtime" && j["kind"] == "pin_migration").expect("completed pin migration row");
    assert_eq!(final_job["state"], "complete");
    assert_ne!(final_job["jobId"].as_str().unwrap(), first_job_id, "must run a new migration job rather than joining the cancelled one");
}

/// Recheck item 3: disabling the provider between `maybe_start_pin_migration`'s preparation and
/// job registration must not allow a pin migration to start while disabled.
#[tokio::test(flavor = "multi_thread")]
async fn disabling_provider_before_pin_migration_registers_prevents_starting_migration() {
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b10621");
    let zip_12977 = b"pinned-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", zip_12977, cudart_zip, None);

    let provider =
        build_provider_with_options(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest), false);
    provider.wait_startup_ready().await;

    let (reg_entered, reg_release, reg_finished) = provider.gate_pin_migration_register();
    provider.set_enabled(true);
    reg_entered.notified().await;

    // Disable right before the atomic enabled-check + job registration step.
    provider.set_enabled(false);
    reg_release.notify_one();
    reg_finished.notified().await;

    assert!(provider.installs.status().is_empty(), "disabled provider must not register a pin migration job");
    assert!(fetcher.requested_urls().is_empty(), "disabled provider must not start any download");
    assert_eq!(provider.status().await.unwrap()["runtime"]["version"], "b10621");
}

/// Recheck item 4: a terminal failure (e.g. SHA-256 mismatch) clears `pending.json` so Retry
/// does not repeat the failed candidate and restart does not show a phantom paused update.
#[tokio::test(flavor = "multi_thread")]
async fn failed_runtime_update_clears_pending_download_so_retry_does_not_repeat_stale_candidate() {
    let dir = tempfile::tempdir().unwrap();
    let good_12977 = b"good-llama-12977";
    let bad_12977 = b"bad!-llama-12977";
    let cudart_zip = b"cudart-12.4";
    let manifest = synthetic_manifest("b10621", "v1.0.0", b"pin-10621", cudart_zip);
    seed_runtime_at(dir.path(), "b10621");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b10621".into()),
    };
    fs::write(dir.path().join("local-provider").join("runtime").join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", good_12977, cudart_zip, None);
    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), Arc::new(FakeLauncher::default()), Some(manifest.clone()));
    provider.wait_startup_ready().await;
    provider.check_runtime_update().await.unwrap();

    // Serve corrupted bytes (same size, wrong SHA-256) so staging fails terminally with hash_mismatch.
    fetcher.set("https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip", 200, bad_12977.to_vec());
    let (_job, done) = provider.start_runtime_update().unwrap();
    assert!(wait_install(done).await.is_err());

    let failed_status = provider.status().await.unwrap();
    assert_eq!(failed_status["runtime"]["update"]["state"], "failed");
    assert_eq!(failed_status["runtime"]["update"]["lastError"]["code"], "hash_mismatch");
    assert_eq!(failed_status["runtime"]["update"]["lastError"]["operation"], "update");
    assert!(!provider.catalog.runtime_pending_download_path().exists(), "pending.json must be cleared after terminal failure");
    assert!(provider.catalog.read_pending_runtime_download_blocking().is_none());

    // Calling start_installation("runtime", None) must not re-run the failed b12977 pending candidate.
    fetcher.clear_requests();
    let (_retry_job, retry_done) = provider.start_installation("runtime", None).await.unwrap();
    wait_install(retry_done).await.unwrap();
    assert!(
        !fetcher.requested_urls().iter().any(|u| u.contains("llama-b12977")),
        "Retry via start_installation must not repeat cleared failed candidate, got {:?}",
        fetcher.requested_urls()
    );
    drop(provider);

    // Fresh restart must also report no phantom paused runtime update.
    let provider2 = build_provider_with_manifest(
        dir.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(manifest),
    );
    provider2.wait_startup_ready().await;
    assert!(
        !provider2.status().await.unwrap()["installations"].as_array().unwrap().iter().any(|i| i["phase"] == "runtime"),
        "restart after terminal failure must not resurrect a paused runtime job"
    );
}

/// Recheck item 5: startup recovery must never prune any runtime version directory when
/// `state.json` is unreadable/corrupt or when any slot named in `state.json` has an unreadable
/// executable (which `read_runtime_state_blocking` drops).
#[tokio::test(flavor = "multi_thread")]
async fn startup_recovery_never_prunes_runtime_dirs_when_state_or_slot_is_unreadable() {
    let manifest = synthetic_manifest("b12977", "v1.1.1", b"pin-12977", b"cudart");

    // Case A: valid state.json names active b12977 and previous b10621, but b10621's executable
    // cannot be read (0 bytes -> slot_present false -> dropped by read_runtime_state_blocking).
    let dir_a = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_a.path(), "b12977");
    seed_runtime_at(dir_a.path(), "b10621");
    seed_runtime_at(dir_a.path(), "b10400");
    let rt_a = dir_a.path().join("local-provider").join("runtime");
    fs::write(rt_a.join("b10621").join("llama-server.exe"), b"").unwrap();
    fs::write(rt_a.join("b10621").join("sentinel.txt"), b"keep").unwrap();
    let state_a = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_a.join("state.json"), serde_json::to_vec_pretty(&state_a).unwrap()).unwrap();
    let provider_a = build_provider_with_options(
        dir_a.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(manifest.clone()),
        false,
    );
    provider_a.wait_startup_ready().await;
    assert!(rt_a.join("b10621").join("sentinel.txt").is_file(), "unreadable previous slot dir must not be pruned");
    assert_eq!(runtime_version_dirs(&provider_a), vec!["b10400", "b10621", "b12977"]);

    // Case B: valid state.json names active b12977 whose executable is unreadable, so
    // read_runtime_state_blocking falls back to b10621; recovery must not delete b12977.
    let dir_b = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_b.path(), "b12977");
    seed_runtime_at(dir_b.path(), "b10621");
    let rt_b = dir_b.path().join("local-provider").join("runtime");
    fs::write(rt_b.join("b12977").join("llama-server.exe"), b"").unwrap();
    fs::write(rt_b.join("b12977").join("sentinel.txt"), b"keep").unwrap();
    let state_b = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_b.join("state.json"), serde_json::to_vec_pretty(&state_b).unwrap()).unwrap();
    let provider_b = build_provider_with_options(
        dir_b.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(manifest.clone()),
        false,
    );
    provider_b.wait_startup_ready().await;
    assert!(rt_b.join("b12977").join("sentinel.txt").is_file(), "unreadable active slot dir must not be pruned after fallback");
    assert_eq!(runtime_version_dirs(&provider_b), vec!["b10621", "b12977"]);

    // Case C: state.json itself is corrupt/unreadable JSON; recovery must not prune any version dir.
    let dir_c = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_c.path(), "b12977");
    seed_runtime_at(dir_c.path(), "b10621");
    seed_runtime_at(dir_c.path(), "b10400");
    let rt_c = dir_c.path().join("local-provider").join("runtime");
    fs::write(rt_c.join("state.json"), b"{corrupt-state-json").unwrap();
    let provider_c = build_provider_with_options(
        dir_c.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(manifest),
        false,
    );
    provider_c.wait_startup_ready().await;
    assert_eq!(runtime_version_dirs(&provider_c), vec!["b10400", "b10621", "b12977"]);
}

/// Every settled `runtime.update.lastError` reports the closed `operation`
/// (`check | update | pin_migration | revert`) so a client that did not initiate the action can
/// distinguish `download_failed` across check, update, pin migration, and revert state writes.
#[tokio::test(flavor = "multi_thread")]
async fn settled_runtime_update_errors_report_closed_operation_for_check_update_migration_and_revert() {
    let cudart_zip = b"cudart-12.4";

    // 1. Failed check -> code: download_failed, operation: check.
    let dir = tempfile::tempdir().unwrap();
    let manifest = synthetic_manifest("b10621", "v1.0.0", b"pin-10621", cudart_zip);
    seed_runtime_at(dir.path(), "b10621");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b10621".into()),
    };
    fs::write(dir.path().join("local-provider").join("runtime").join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    let launcher = Arc::new(FakeLauncher::default());
    fetcher.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/latest"), 500, b"upstream down".to_vec());
    let provider = build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher.clone(), procs.clone(), launcher.clone(), Some(manifest.clone()));
    provider.wait_startup_ready().await;

    assert!(provider.check_runtime_update().await.is_err());
    let check_err = provider.status().await.unwrap()["runtime"]["update"]["lastError"].clone();
    assert_eq!(check_err["code"], "download_failed");
    assert_eq!(check_err["operation"], "check");

    // 2. Failed update download -> code: download_failed, operation: update.
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", b"good-12977", cudart_zip, None);
    provider.check_runtime_update().await.unwrap();
    fetcher.set("https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip", 502, b"bad gateway".to_vec());
    let (_job, done) = provider.start_runtime_update().unwrap();
    assert!(wait_install(done).await.is_err());
    let update_err = provider.status().await.unwrap()["runtime"]["update"]["lastError"].clone();
    assert_eq!(update_err["code"], "download_failed");
    assert_eq!(update_err["operation"], "update");

    // 3. Failed pin migration -> code: download_failed, operation: pin_migration.
    let dir_mig = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_mig.path(), "b10621");
    let manifest_mig = synthetic_manifest("b12977", "v1.1.1", b"pinned-12977", cudart_zip);
    let fetcher_mig = Arc::new(FakeFetcher::default());
    let procs_mig = FakeProcesses::new();
    fetcher_mig.set("https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip", 503, b"unavailable".to_vec());
    let provider_mig = build_provider_with_options(
        dir_mig.path(),
        "win32-x64-nvidia",
        fetcher_mig.clone(),
        procs_mig.clone(),
        Arc::new(FakeLauncher::default()),
        Some(manifest_mig),
        false,
    );
    provider_mig.wait_startup_ready().await;
    provider_mig.set_enabled(true);
    let mut ticks = provider_mig.subscribe();
    while provider_mig.status().await.unwrap()["runtime"]["update"]["state"] != "failed" {
        ticks.changed().await.expect("pin migration settles failed");
    }
    let mig_err = provider_mig.status().await.unwrap()["runtime"]["update"]["lastError"].clone();
    assert_eq!(mig_err["code"], "download_failed");
    assert_eq!(mig_err["operation"], "pin_migration");

    // 4. Failed state write during revert -> code: download_failed, operation: revert.
    let dir_rev = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_rev.path(), "b12977");
    seed_runtime_at(dir_rev.path(), "b10621");
    let rt_rev = dir_rev.path().join("local-provider").join("runtime");
    let rev_state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_rev.join("state.json"), serde_json::to_vec_pretty(&rev_state).unwrap()).unwrap();
    let rev_launcher = Arc::new(FakeLauncher::default());
    let provider_rev = build_provider_with_options(
        dir_rev.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        rev_launcher.clone(),
        Some(synthetic_manifest("b12977", "v1.1.1", b"pinned-12977", cudart_zip)),
        false,
    );
    provider_rev.wait_startup_ready().await;
    let (stop_entered, stop_release) = rev_launcher.gate_stop();
    let spec = StartSpec {
        key: "b12977|m|4096".into(),
        model_id: "m".into(),
        executable: provider_rev.catalog.runtime_executable("win32-x64-nvidia").unwrap().to_string_lossy().into_owned(),
        cwd: provider_rev.catalog.active_runtime_directory("win32-x64-nvidia").to_string_lossy().into_owned(),
        prepare: Box::new(|_| Box::pin(async { Ok(Launch { gpu: None, env: vec![] }) })),
        on_ready: Box::new(|_, _| Box::pin(async {})),
        args: Box::new(|_, _| vec![]),
    };
    provider_rev.server.ensure(spec, None).await.unwrap();

    let rev_task = tokio::spawn({
        let p = provider_rev.clone();
        async move { p.revert_runtime().await }
    });
    stop_entered.notified().await;
    // Replace state.json with a non-empty directory so the subsequent atomic rename fails.
    fs::remove_file(rt_rev.join("state.json")).unwrap();
    fs::create_dir_all(rt_rev.join("state.json").join("blocker")).unwrap();
    stop_release.notify_one();

    let rev_res = rev_task.await.unwrap();
    assert_eq!(rev_res.unwrap_err().code, RuntimeUpdateErrorCode::DownloadFailed);
    let rev_err = provider_rev.status().await.unwrap()["runtime"]["update"]["lastError"].clone();
    assert_eq!(rev_err["code"], "download_failed");
    assert_eq!(rev_err["operation"], "revert");

    // 5. Failed first runtime install -> code: download_failed, operation: install.
    let dir_inst = tempfile::tempdir().unwrap();
    let fetcher_inst = Arc::new(FakeFetcher::default());
    let procs_inst = FakeProcesses::new();
    fetcher_inst.set("https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip", 503, b"unavailable".to_vec());
    let provider_inst = build_provider_with_options(
        dir_inst.path(),
        "win32-x64-nvidia",
        fetcher_inst,
        procs_inst,
        Arc::new(FakeLauncher::default()),
        Some(synthetic_manifest("b12977", "v1.1.1", b"pinned-12977", cudart_zip)),
        false,
    );
    provider_inst.wait_startup_ready().await;
    let (_inst_job, inst_done) = provider_inst.start_runtime_installation(None);
    assert!(wait_install(inst_done).await.is_err());
    let inst_err = provider_inst.status().await.unwrap()["runtime"]["update"]["lastError"].clone();
    assert_eq!(inst_err["code"], "download_failed");
    assert_eq!(inst_err["operation"], "install");
}

/// Final review item 1: resuming a paused `pin_migration` while disabled — or when `set_enabled(false)`
/// races registration — must never download or switch runtimes.
#[tokio::test(flavor = "multi_thread")]
async fn resuming_paused_pin_migration_while_disabled_does_not_download_or_switch() {
    let cudart_zip = b"cudart-12.4";
    let zip_12977 = b"0123456789abcdef-pin-12977";
    let manifest = synthetic_manifest("b12977", "v1.1.1", zip_12977, cudart_zip);

    // Part A: paused pin_migration on disk while provider is already disabled.
    let dir_a = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_a.path(), "b10621");
    let downloads_a = dir_a.path().join("local-provider").join("runtime").join(".downloads");
    fs::create_dir_all(&downloads_a).unwrap();
    fs::write(downloads_a.join("llama-b12977-bin-win-cuda-12.4-x64.zip.part"), &zip_12977[..6]).unwrap();
    let pending_a = super::catalog::PendingRuntimeDownload {
        kind: "pin_migration".into(),
        candidate: super::catalog::RuntimeReleaseCandidate {
            version: "b12977".into(),
            release: Some("v1.1.1".into()),
            platform_key: "win32-x64-nvidia".into(),
            executable: "llama-server.exe".into(),
            backend: "CUDA 12.4".into(),
            assets: vec![super::catalog::RuntimeAssetSpec {
                name: "llama-b12977-bin-win-cuda-12.4-x64.zip".into(),
                url: "https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip".into(),
                size: zip_12977.len() as i64,
                sha256: sha256_hex(zip_12977),
            }],
            total_bytes: zip_12977.len() as i64,
            download_bytes: zip_12977.len() as i64,
            reused_assets: Vec::new(),
        },
    };
    fs::write(downloads_a.join("pending.json"), serde_json::to_vec_pretty(&pending_a).unwrap()).unwrap();

    let fetcher_a = Arc::new(FakeFetcher::default());
    let procs_a = FakeProcesses::new();
    wire_release(&fetcher_a, &procs_a, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let provider_a = build_provider_with_options(
        dir_a.path(),
        "win32-x64-nvidia",
        fetcher_a.clone(),
        procs_a,
        Arc::new(FakeLauncher::default()),
        Some(manifest.clone()),
        false,
    );
    provider_a.wait_startup_ready().await;

    let (_job_a, done_a) = provider_a.start_installation("runtime", None).await.unwrap();
    let status_a = wait_install(done_a).await.unwrap();
    assert_eq!(status_a["runtime"]["version"], "b10621");
    assert!(fetcher_a.requested_urls().is_empty(), "disabled resume must not download pin migration");

    // Part B: set_enabled(false) racing resume_pin_migration right before job registration.
    let dir_b = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_b.path(), "b10621");
    let fetcher_b = Arc::new(FakeFetcher::default());
    let procs_b = FakeProcesses::new();
    wire_release(&fetcher_b, &procs_b, "v1.1.1", "b12977", zip_12977, cudart_zip, None);
    let (dl_entered, dl_release) = fetcher_b.gate_url("llama-b12977-bin-win-cuda-12.4-x64.zip");
    let provider_b =
        build_provider_with_manifest(dir_b.path(), "win32-x64-nvidia", fetcher_b.clone(), procs_b, Arc::new(FakeLauncher::default()), Some(manifest));
    dl_entered.notified().await;
    let first_id = provider_b.installs.status().into_iter().find(|j| j["phase"] == "runtime" && j["kind"] == "pin_migration").unwrap()["jobId"]
        .as_str()
        .unwrap()
        .to_owned();
    // Pause via cancel while provider remains enabled.
    provider_b.installs.cancel(&first_id).unwrap();
    dl_release.notify_one();
    let mut ticks = provider_b.subscribe();
    while !provider_b.installs.status().iter().any(|j| j["jobId"] == first_id && j["state"] == "paused") {
        ticks.changed().await.expect("pin migration paused");
    }

    fetcher_b.clear_requests();
    let (reg_entered, reg_release, reg_finished) = provider_b.gate_pin_migration_register();
    let resume_task = tokio::spawn({
        let p = provider_b.clone();
        async move { p.start_installation("runtime", None).await }
    });
    reg_entered.notified().await;
    provider_b.set_enabled(false);
    reg_release.notify_one();
    reg_finished.notified().await;
    let (_job_b, done_b) = resume_task.await.unwrap().unwrap();
    let status_b = wait_install(done_b).await.unwrap();
    assert_eq!(status_b["runtime"]["version"], "b10621");
    assert!(fetcher_b.requested_urls().is_empty(), "raced disable must prevent resumed pin migration from downloading");
}

/// Final review item 2: failing before staging (e.g. offline check during `start_runtime_update`)
/// must not wipe another paused job's `pending.json` or cause recovery to delete its `.part` file.
#[tokio::test(flavor = "multi_thread")]
async fn offline_update_check_failure_preserves_existing_paused_pending_download() {
    let dir = tempfile::tempdir().unwrap();
    let cudart_zip = b"cudart-12.4";
    let zip_12977 = b"0123456789abcdef-12977";
    let manifest = synthetic_manifest("b10621", "v1.0.0", b"pin-10621", cudart_zip);
    seed_runtime_at(dir.path(), "b10621");
    let rt_root = dir.path().join("local-provider").join("runtime");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b10621".into()),
    };
    fs::write(rt_root.join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    // Seed an existing paused user_update with pending.json and a 6-byte .part file on disk.
    let downloads = rt_root.join(".downloads");
    fs::create_dir_all(&downloads).unwrap();
    let part_path = downloads.join("llama-b12977-bin-win-cuda-12.4-x64.zip.part");
    fs::write(&part_path, &zip_12977[..6]).unwrap();
    let pending = super::catalog::PendingRuntimeDownload {
        kind: "user_update".into(),
        candidate: super::catalog::RuntimeReleaseCandidate {
            version: "b12977".into(),
            release: Some("v1.1.1".into()),
            platform_key: "win32-x64-nvidia".into(),
            executable: "llama-server.exe".into(),
            backend: "CUDA 12.4".into(),
            assets: vec![super::catalog::RuntimeAssetSpec {
                name: "llama-b12977-bin-win-cuda-12.4-x64.zip".into(),
                url: "https://github.com/ggml-org/llama.cpp/releases/download/b12977/llama-b12977-bin-win-cuda-12.4-x64.zip".into(),
                size: zip_12977.len() as i64,
                sha256: sha256_hex(zip_12977),
            }],
            total_bytes: zip_12977.len() as i64,
            download_bytes: zip_12977.len() as i64,
            reused_assets: Vec::new(),
        },
    };
    fs::write(downloads.join("pending.json"), serde_json::to_vec_pretty(&pending).unwrap()).unwrap();

    // Fresh provider has no cached candidate; /releases/latest returns 500 (offline).
    let fetcher = Arc::new(FakeFetcher::default());
    fetcher.set(format!("{LLAMA_CPP_RELEASES_API_BASE}/releases/latest"), 500, b"offline".to_vec());
    let provider =
        build_provider_with_manifest(dir.path(), "win32-x64-nvidia", fetcher, FakeProcesses::new(), Arc::new(FakeLauncher::default()), Some(manifest.clone()));
    provider.wait_startup_ready().await;

    let before = provider.status().await.unwrap();
    let paused_before = before["installations"].as_array().unwrap().iter().find(|i| i["phase"] == "runtime").expect("paused update visible");
    assert_eq!(paused_before["state"], "paused");
    assert_eq!(paused_before["kind"], "user_update");
    assert_eq!(paused_before["receivedBytes"], 6);

    // Pressing Install while offline fails in check_stable_runtime_release_from before staging.
    let (_job, done) = provider.start_runtime_update().unwrap();
    assert!(wait_install(done).await.is_err());

    assert!(provider.catalog.runtime_pending_download_path().is_file(), "offline check failure must not wipe existing pending.json");
    assert_eq!(provider.catalog.read_pending_runtime_download_blocking().expect("pending.json intact").candidate.version, "b12977");
    drop(provider);

    // Restart recovery must keep both pending.json and the .part file and still surface the paused row.
    let provider2 = build_provider_with_manifest(
        dir.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(manifest),
    );
    provider2.wait_startup_ready().await;
    assert_eq!(fs::read(&part_path).unwrap(), &zip_12977[..6], "partial download must survive restart");
    let after_restart = provider2.status().await.unwrap();
    let paused_after = after_restart["installations"].as_array().unwrap().iter().find(|i| i["phase"] == "runtime").expect("paused row must survive restart");
    assert_eq!(paused_after["state"], "paused");
    assert_eq!(paused_after["kind"], "user_update");
    assert_eq!(paused_after["receivedBytes"], 6);
}

/// Final review item 4: `commit_staged_runtime_on_disk` must not prune existing runtime folders
/// when the prior `state.json` names an unreadable slot (dropped by `read_runtime_state_blocking`).
#[tokio::test(flavor = "multi_thread")]
async fn commit_staged_runtime_never_prunes_dirs_when_prior_state_has_unreadable_slot() {
    let cudart_zip = b"cudart-12.4";
    let zip_13000 = b"good-llama-13000";
    let manifest = synthetic_manifest("b12977", "v1.1.1", b"pin-12977", cudart_zip);

    // Case A: prior state names active b12977 (readable) and previous b10621 (unreadable 0-byte exe).
    let dir_a = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_a.path(), "b12977");
    seed_runtime_at(dir_a.path(), "b10621");
    let rt_a = dir_a.path().join("local-provider").join("runtime");
    fs::write(rt_a.join("b10621").join("llama-server.exe"), b"").unwrap();
    fs::write(rt_a.join("b10621").join("sentinel.txt"), b"keep").unwrap();
    let state_a = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_a.join("state.json"), serde_json::to_vec_pretty(&state_a).unwrap()).unwrap();

    let fetcher_a = Arc::new(FakeFetcher::default());
    let procs_a = FakeProcesses::new();
    wire_release(&fetcher_a, &procs_a, "v1.2.0", "b13000", zip_13000, cudart_zip, None);
    let provider_a =
        build_provider_with_options(dir_a.path(), "win32-x64-nvidia", fetcher_a, procs_a, Arc::new(FakeLauncher::default()), Some(manifest.clone()), false);
    provider_a.wait_startup_ready().await;
    provider_a.check_runtime_update().await.unwrap();
    let (_job_a, done_a) = provider_a.start_runtime_update().unwrap();
    assert_eq!(wait_install(done_a).await.unwrap()["runtime"]["version"], "b13000");
    assert!(rt_a.join("b10621").join("sentinel.txt").is_file(), "commit must not prune unreadable previous slot dir");
    assert_eq!(runtime_version_dirs(&provider_a), vec!["b10621", "b12977", "b13000"]);

    // Case B: prior state names active b12977 (unreadable 0-byte exe), fallback sees b10621;
    // committing b13000 must not prune b12977.
    let dir_b = tempfile::tempdir().unwrap();
    seed_runtime_at(dir_b.path(), "b12977");
    seed_runtime_at(dir_b.path(), "b10621");
    let rt_b = dir_b.path().join("local-provider").join("runtime");
    fs::write(rt_b.join("b12977").join("llama-server.exe"), b"").unwrap();
    fs::write(rt_b.join("b12977").join("sentinel.txt"), b"keep").unwrap();
    let state_b = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: None,
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_b.join("state.json"), serde_json::to_vec_pretty(&state_b).unwrap()).unwrap();

    let fetcher_b = Arc::new(FakeFetcher::default());
    let procs_b = FakeProcesses::new();
    wire_release(&fetcher_b, &procs_b, "v1.2.0", "b13000", zip_13000, cudart_zip, None);
    let provider_b =
        build_provider_with_options(dir_b.path(), "win32-x64-nvidia", fetcher_b, procs_b, Arc::new(FakeLauncher::default()), Some(manifest), false);
    provider_b.wait_startup_ready().await;
    provider_b.check_runtime_update().await.unwrap();
    let (_job_b, done_b) = provider_b.start_runtime_update().unwrap();
    assert_eq!(wait_install(done_b).await.unwrap()["runtime"]["version"], "b13000");
    assert!(rt_b.join("b12977").join("sentinel.txt").is_file(), "commit must not prune unreadable active slot dir");
    assert_eq!(runtime_version_dirs(&provider_b), vec!["b10621", "b12977", "b13000"]);
}

/// Defect caught: legacy receipt-less runtimes were refused on launch/revert, a refused runtime
/// still appeared installed/healthy in status, `ensure_server` re-hashed on every request, and
/// Install returned early without repairing a tampered active runtime.
#[tokio::test(flavor = "multi_thread")]
async fn receipt_verification_allows_legacy_refuses_tampered_and_install_repairs() {
    let dir = tempfile::tempdir().unwrap();
    seed_runtime_at(dir.path(), "b12977");
    seed_runtime_at(dir.path(), "b10621");
    let rt_root = dir.path().join("local-provider").join("runtime");
    let state = RuntimeInstallState {
        schema: 1,
        active: Some(RuntimeSlot { version: "b12977".into(), release: Some("v1.1.1".into()), executable: "llama-server.exe".into() }),
        previous: Some(RuntimeSlot { version: "b10621".into(), release: None, executable: "llama-server.exe".into() }),
        applied_pin: Some("b12977".into()),
    };
    fs::write(rt_root.join("state.json"), serde_json::to_vec_pretty(&state).unwrap()).unwrap();

    let llama_zip = b"pinned-12977";
    let cudart_zip = b"cudart";
    let fetcher = Arc::new(FakeFetcher::default());
    let procs = FakeProcesses::new();
    wire_release(&fetcher, &procs, "v1.1.1", "b12977", llama_zip, cudart_zip, None);

    let launcher = Arc::new(FakeLauncher::default());
    let provider = build_provider_with_options(
        dir.path(),
        "win32-x64-nvidia",
        fetcher.clone(),
        procs,
        launcher.clone(),
        Some(synthetic_manifest("b12977", "v1.1.1", llama_zip, cudart_zip)),
        false,
    );
    provider.wait_startup_ready().await;

    // Install the test model so ensure_server reaches runtime verification.
    let model_path = dir.path().join("local-provider").join("models").join("test.gguf");
    fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    fs::write(&model_path, [1u8; 16]).unwrap();

    // 1. Tamper with the previous runtime executable (receipt present) -> revert refuses with HashMismatch.
    fs::write(rt_root.join("b10621").join("llama-server.exe"), b"tampered-previous").unwrap();
    let revert_err = provider.revert_runtime().await.unwrap_err();
    assert_eq!(revert_err.code, RuntimeUpdateErrorCode::HashMismatch);
    let status = provider.status().await.unwrap();
    assert_eq!(status["runtime"]["version"], "b12977", "active runtime must stay unchanged on failed revert");
    assert_eq!(status["runtime"]["update"]["lastError"]["code"], "hash_mismatch");
    assert_eq!(status["runtime"]["update"]["lastError"]["operation"], "revert");

    // 2. Legacy v1.4.x runtime without a receipt -> revert and launch both succeed.
    fs::remove_file(rt_root.join("b10621").join(".mixdog-runtime-verification.json")).unwrap();
    let reverted = provider.revert_runtime().await.unwrap();
    assert_eq!(reverted["activeVersion"], "b10621");
    let launched = provider.ensure_server("test-model", None).await.unwrap();
    assert!(launched["baseURL"].as_str().is_some());
    assert_eq!(provider.server.status()["running"], true);

    // 3. Per-process check: a second ensure_server call while the server is already running reuses
    //    the running process without re-verifying/re-hashing on every model request.
    fs::write(rt_root.join("b10621").join(".mixdog-runtime-verification.json"), r#"{"executableSha256":"0000000000000000000000000000000000000000000000000000000000000000","version":"b10621","executable":"llama-server.exe","platform":"win32-x64-nvidia"}"#).unwrap();
    let reused = provider.ensure_server("test-model", None).await.unwrap();
    assert_eq!(reused["baseURL"], launched["baseURL"]);

    // Stop server and revert back to b12977 so b12977 is active again.
    provider.server.stop().await.unwrap();
    let reverted_back = provider.revert_runtime().await.unwrap();
    assert_eq!(reverted_back["activeVersion"], "b12977");

    // 4. Tamper with the active runtime executable -> ensure_server refuses to launch and status
    //    must not report the refused runtime as installed/healthy.
    fs::write(rt_root.join("b12977").join("llama-server.exe"), b"tampered-active").unwrap();
    let launch_err = provider.ensure_server("test-model", None).await.unwrap_err().to_string();
    assert!(launch_err.contains("failed verification"), "unexpected launch error: {launch_err}");
    assert_eq!(provider.server.status()["running"], false);
    let refused_status = provider.status().await.unwrap();
    assert_eq!(refused_status["runtime"]["installed"], false, "refused runtime must not show as installed/healthy");
    assert!(refused_status["lastError"].as_str().is_some_and(|e| e.contains("failed verification")));

    // 5. Install repairs the tampered active runtime even though an active slot already exists.
    fetcher.clear_requests();
    let (_job, done) = provider.start_installation("runtime", None).await.unwrap();
    let repaired = wait_install(done).await.unwrap();
    assert_eq!(repaired["runtime"]["installed"], true);
    assert_eq!(repaired["runtime"]["version"], "b12977");
    assert!(!fetcher.requested_urls().is_empty(), "repair must download the damaged runtime instead of returning early");
    let post_status = provider.status().await.unwrap();
    assert_eq!(post_status["runtime"]["installed"], true);
    assert!(post_status["lastError"].is_null(), "repair must clear prior refusal error");

    // After repair, ensure_server launches cleanly.
    let after_repair = provider.ensure_server("test-model", None).await.unwrap();
    assert!(after_repair["baseURL"].as_str().is_some());
    assert_eq!(provider.server.status()["running"], true);
    provider.server.stop().await.unwrap();
}

/// Defect caught: missing runtime `downloadBytes` defaulted to 1 byte in resumable_installations, reporting 99%.
#[tokio::test(flavor = "multi_thread")]
async fn resumable_installations_omits_percent_when_runtime_total_bytes_missing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = build_provider_with_options(
        dir.path(),
        "win32-x64-nvidia",
        Arc::new(FakeFetcher::default()),
        FakeProcesses::new(),
        Arc::new(FakeLauncher::default()),
        Some(synthetic_manifest("b12977", "v1.1.1", b"pinned-12977", b"cudart")),
        false,
    );
    provider.wait_startup_ready().await;

    let downloads = provider.catalog.runtime_root().join(".downloads");
    fs::create_dir_all(&downloads).unwrap();
    fs::write(downloads.join("llama-b12977-bin-win-cuda-12.4-x64.zip.part"), b"part").unwrap();

    let status = json!({
        "runtime": { "installed": false },
        "models": [],
    });
    let entries = super::assets::resumable_installations(&provider.catalog, "win32-x64-nvidia", &status, Vec::new()).await.unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["phase"], "runtime");
    assert_eq!(entries[0]["receivedBytes"], 4);
    assert!(entries[0]["totalBytes"].is_null(), "missing downloadBytes must not become 1: {:?}", entries[0]);
    assert!(entries[0]["percent"].is_null(), "missing totalBytes must not report 99%: {:?}", entries[0]);
}
