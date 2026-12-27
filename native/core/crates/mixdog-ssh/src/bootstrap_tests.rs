//! Tests of the bootstrap, the server cleanup and the failure views (cases of the desktop's remote-bootstrap,
//! remote-cleanup, connect-failure and remote-connect tests). No process is started: the remote is a scripted spawner
//! that answers each ssh run with the next reply and records the program arguments and the bytes sent on stdin.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use mixdog_app_protocol::v2::connections::SshFailureKind;
use mixdog_fsio::Unlaned;
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite};

use crate::bootstrap::{
    BootstrapOptions, BootstrapPhase, ServerArchive, ServerBinary, ServerIdentity, ServerPayloads, StagedPayloads, bootstrap, parse_remote_discovery,
};
use crate::bundle_source::AssetFetcher;
use crate::cleanup::{CleanupOptions, CleanupProgress, cleanup_server};
use crate::command::{FailureClass, SshError, SshTarget, parse_ssh_target};
use crate::connect_failure::{ConnectError, failure_of};
use crate::context::{
    AttemptContext, ChildExit, ConfigFiles, ModelLogin, Platform, PreparedSpawn, SshChild, SshConfigFiles, SshEnv, SshSpawner, ToolOutput, ToolRunner,
};
use crate::diagnostics::Diagnostics;
use crate::install_wire::{
    RemoteBootstrapError, SERVER_MANIFEST_FILE, ServerBinaryEntry, ServerBundleEntry, ServerManifest, ServerPlatform, manifest_build, sha256_hex,
};

// ---- the fake remote ----

struct Reply {
    stdout: String,
    stderr: String,
    code: i32,
}

/// ssh stand-in: each exec prints the next scripted stdout and exits; the last reply answers every later run.
struct ScriptedSsh {
    replies: Vec<Reply>,
    calls: Mutex<Vec<Vec<String>>>,
    inputs: Arc<Mutex<Vec<Vec<u8>>>>,
}

struct Stdin {
    inputs: Arc<Mutex<Vec<Vec<u8>>>>,
    index: usize,
}

impl AsyncWrite for Stdin {
    fn poll_write(self: Pin<&mut Self>, _cx: &mut Context<'_>, buf: &[u8]) -> Poll<io::Result<usize>> {
        self.inputs.lock().unwrap()[self.index].extend_from_slice(buf);
        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_shutdown(self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

struct Child {
    stdout: Option<Vec<u8>>,
    stderr: Option<Vec<u8>>,
    stdin: Option<Stdin>,
    code: i32,
}

#[async_trait]
impl SshChild for Child {
    fn take_stdin(&mut self) -> Option<Box<dyn AsyncWrite + Send + Unpin>> {
        self.stdin.take().map(|stdin| Box::new(stdin) as Box<dyn AsyncWrite + Send + Unpin>)
    }

    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Send + Unpin>> {
        self.stdout.take().map(|bytes| Box::new(io::Cursor::new(bytes)) as Box<dyn AsyncRead + Send + Unpin>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Send + Unpin>> {
        self.stderr.take().map(|bytes| Box::new(io::Cursor::new(bytes)) as Box<dyn AsyncRead + Send + Unpin>)
    }

    async fn wait(&mut self) -> io::Result<ChildExit> {
        Ok(ChildExit { code: Some(self.code), signal: None })
    }

    fn kill(&mut self) {}
}

impl SshSpawner for ScriptedSsh {
    fn spawn(&self, prepared: &PreparedSpawn) -> io::Result<Box<dyn SshChild>> {
        let mut calls = self.calls.lock().unwrap();
        let index = calls.len();
        calls.push(prepared.args.clone());
        self.inputs.lock().unwrap().push(Vec::new());
        let reply = &self.replies[index.min(self.replies.len() - 1)];
        Ok(Box::new(Child {
            stdout: Some(reply.stdout.clone().into_bytes()),
            stderr: Some(reply.stderr.clone().into_bytes()),
            stdin: Some(Stdin { inputs: self.inputs.clone(), index }),
            code: reply.code,
        }))
    }
}

struct NoFiles;

impl ConfigFiles for NoFiles {
    fn read_text(&self, _path: &Path) -> Option<String> {
        None
    }

    fn list_names(&self, _directory: &Path) -> Vec<String> {
        Vec::new()
    }

    fn is_file(&self, _path: &Path) -> bool {
        false
    }
}

struct NoConfigs;

impl SshConfigFiles for NoConfigs {
    fn for_args(&self, _args: &[String]) -> Option<PathBuf> {
        None
    }

    fn generic(&self) -> Option<PathBuf> {
        None
    }
}

struct NoTools;

#[async_trait]
impl ToolRunner for NoTools {
    async fn run(&self, command: &Path, _args: &[String], _timeout: Duration) -> io::Result<ToolOutput> {
        Err(io::Error::other(format!("unexpected {}", command.display())))
    }
}

fn world(replies: Vec<Reply>) -> (SshEnv, Arc<ScriptedSsh>) {
    let ssh = Arc::new(ScriptedSsh { replies, calls: Mutex::new(Vec::new()), inputs: Arc::new(Mutex::new(Vec::new())) });
    let env = SshEnv {
        platform: Platform::Linux,
        env: BTreeMap::new(),
        home: PathBuf::from("/home/tester"),
        askpass_helper: None,
        server_cores_dir: None,
        files: Arc::new(NoFiles),
        config_files: Arc::new(NoConfigs),
        tools: Arc::new(NoTools),
        spawner: ssh.clone(),
        diagnostics: Arc::new(Diagnostics::new()),
    };
    (env, ssh)
}

impl ScriptedSsh {
    fn call_count(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    /// The `server-ensure` arguments of the n-th recorded ssh run.
    fn program_args(&self, n: usize) -> Value {
        let calls = self.calls.lock().unwrap();
        let command = calls[n].last().unwrap();
        let encoded = command.split("printf %s ").nth(1).unwrap().split(' ').next().unwrap();
        let script = String::from_utf8(STANDARD.decode(encoded).unwrap()).unwrap();
        let args = script.split("\nARGS='").nth(1).unwrap().split('\'').next().unwrap();
        serde_json::from_slice(&STANDARD.decode(args).unwrap()).unwrap()
    }

    fn input(&self, n: usize) -> Vec<u8> {
        self.inputs.lock().unwrap()[n].clone()
    }
}

/// A staged release of one fake bundle per platform.
struct FakePayloads {
    identity: ServerIdentity,
    bundles: BTreeMap<String, Vec<u8>>,
}

fn payloads(platforms: &[&str]) -> FakePayloads {
    FakePayloads {
        identity: ServerIdentity { version: "1.4.6".to_owned(), build: "0123456789abcdef".to_owned() },
        bundles: platforms.iter().map(|key| ((*key).to_owned(), format!("bundle {key}\n").into_bytes())).collect(),
    }
}

impl FakePayloads {
    fn digests(&self, key: &str) -> (String, String) {
        (crate::install_wire::sha256_hex(format!("mixdogd {key}").as_bytes()), crate::install_wire::sha256_hex(&self.bundles[key]))
    }
}

impl ServerPayloads for FakePayloads {
    fn identity(&self) -> &ServerIdentity {
        &self.identity
    }

    fn binary(&self, platform: ServerPlatform) -> Result<ServerBinary, RemoteBootstrapError> {
        let key = platform.key();
        let archive = self
            .bundles
            .get(&key)
            .ok_or_else(|| RemoteBootstrapError::from_wire("local-payload", format!("This desktop ships no Mixdog server runtime for {key}."), None))?;
        let (sha256, bundle_sha256) = self.digests(&key);
        Ok(ServerBinary { sha256, bundle_sha256, archive: ServerArchive::Held(archive.clone()) })
    }
}

fn discovery_json(change: impl FnOnce(&mut serde_json::Map<String, Value>)) -> String {
    let mut core = json!({
        "version": "1.4.6", "build": "b", "instanceId": "i-1", "processStartTime": "t", "state": "serving",
        "rpc": { "port": 41001 }, "control": { "port": 41002 },
    });
    if let Some(map) = core.as_object_mut() {
        change(map);
    }
    json!({ "pid": 4242, "endpoints": { "session": { "port": 41002, "token": "session-secret-1" } }, "core": core }).to_string()
}

/// A serving core that publishes no ssh listener: one that is too old to have it.
fn serving() -> String {
    discovery_json(|_| {})
}

/// A serving core of this build: the ssh listener beside the ordinary one.
fn current() -> String {
    discovery_json(|core| {
        core.insert("sshRpc".into(), json!({ "port": 41003 }));
    })
}

fn with_platform(body: &str) -> String {
    format!("MIXDOG_PLATFORM Linux x86_64|glibc\n{body}\n")
}

/// A MIXDOG_RESULT reply for a Linux x64 glibc server: a serving, current core unless `overrides` say otherwise.
fn result(overrides: Value) -> Reply {
    let mut value = json!({
        "home": "/home/alice", "uid": 1000, "runtimeRoot": "/tmp/mixdog-1000",
        "versionDir": "/home/alice/.mixdog-remote/versions/1.4.6-0123456789abcdef", "installed": true,
        "daemonJson": current(), "healthy": true, "coreCurrent": true, "started": false,
    });
    for (key, field) in overrides.as_object().into_iter().flatten() {
        value[key] = field.clone();
    }
    Reply { stdout: with_platform(&format!("MIXDOG_RESULT {value}")), stderr: String::new(), code: 0 }
}

fn error_reply(code: &str, message: &str, drain: Option<Value>) -> Reply {
    let drain_line = drain.map(|drain| format!("MIXDOG_DRAIN {drain}\n")).unwrap_or_default();
    Reply { stdout: with_platform(&format!("{drain_line}MIXDOG_ERROR {code} {message}")), stderr: String::new(), code: 3 }
}

/// What a server with an older core, or none, reports to the probe.
fn older() -> Value {
    json!({ "coreCurrent": false, "daemonJson": discovery_json(|core| {
        core.insert("version".into(), json!("1.4.5"));
        core.insert("build".into(), json!("old"));
    }) })
}

fn empty() -> Value {
    json!({ "installed": false, "healthy": false, "coreCurrent": false, "daemonJson": null })
}

fn target(name: &str) -> SshTarget {
    parse_ssh_target(name).unwrap()
}

fn all_platforms() -> FakePayloads {
    payloads(&["linux-x64", "linux-arm64", "darwin-x64", "darwin-arm64"])
}

type Phases = Mutex<Vec<BootstrapPhase>>;

async fn run_bootstrap(
    env: &SshEnv,
    context: &AttemptContext,
    host: &str,
    model_login: Option<ModelLogin>,
    release: &dyn ServerPayloads,
    phases: &Phases,
) -> Result<crate::bootstrap::RemoteReport, ConnectError> {
    let progress = |phase: BootstrapPhase| phases.lock().unwrap().push(phase);
    bootstrap(env, context, &target(host), BootstrapOptions { model_login, grace_ms: None, payloads: release, progress: &progress }).await
}

fn bootstrap_error(result: Result<crate::bootstrap::RemoteReport, ConnectError>) -> RemoteBootstrapError {
    match result {
        Err(ConnectError::Bootstrap(error)) => error,
        other => panic!("expected a bootstrap error, got {other:?}"),
    }
}

// ---- parsing ----

#[test]
fn remote_discovery_reads_the_control_port_the_serving_rpc_port_token_and_identity() {
    let found = parse_remote_discovery(&serving()).unwrap();
    assert_eq!((found.rpc_port, found.control_port), (Some(41001), 41002));
    assert_eq!((found.token.as_str(), found.pid, found.instance_id.as_str()), ("session-secret-1", 4242, "i-1"));
    assert_eq!((found.process_start_time.as_str(), found.state.as_str(), found.version.as_str(), found.build.as_str()), ("t", "serving", "1.4.6", "b"));
    // A draining core keeps its control listener and has no RPC listener.
    let draining = parse_remote_discovery(&discovery_json(|core| {
        core.insert("state".into(), json!("draining"));
        core.remove("rpc");
    }))
    .unwrap();
    assert_eq!((draining.rpc_port, draining.control_port), (None, 41002));
}

#[test]
fn remote_discovery_rejects_incomplete_or_malformed_daemon_json() {
    assert_eq!(parse_remote_discovery("not json"), None);
    assert_eq!(parse_remote_discovery("null"), None);
    let document = |change: &dyn Fn(&mut Value)| {
        let mut value: Value = serde_json::from_str(&serving()).unwrap();
        change(&mut value);
        value.to_string()
    };
    assert_eq!(parse_remote_discovery(&document(&|value| value["pid"] = json!(0))), None);
    assert_eq!(parse_remote_discovery(&document(&|value| value["core"] = Value::Null)), None);
    assert_eq!(parse_remote_discovery(&document(&|value| value["core"]["control"]["port"] = json!(70000))), None);
    assert_eq!(parse_remote_discovery(&document(&|value| value["endpoints"] = json!({ "session": { "port": 1 } }))), None);
    // A 1.4.5 daemon's file has no core block: it is not a 1.4.6 discovery document.
    assert_eq!(parse_remote_discovery(r#"{"pid":9,"endpoints":{"session":{"port":4100,"token":"t"}}}"#), None);
}

// ---- bootstrap ----

#[tokio::test]
async fn an_equal_serving_core_is_attached_to_after_one_probe_uploading_nothing() {
    let (env, ssh) = world(vec![result(json!({}))]);
    let phases = Phases::default();
    let report = run_bootstrap(&env, &AttemptContext::default(), "equal-core", None, &all_platforms(), &phases).await.unwrap();
    let (found, rpc) = report.serving().unwrap();
    assert_eq!((rpc, found.control_port, found.token.as_str()), (41001, 41002, "session-secret-1"));
    assert_eq!(ssh.call_count(), 1);
    let probe = ssh.program_args(0);
    assert_eq!((&probe["mode"], &probe["installId"], &probe["version"]), (&json!("probe"), &json!("1.4.6-0123456789abcdef"), &json!("1.4.6")));
    assert!(probe.get("upload").is_none());
    assert_eq!(*phases.lock().unwrap(), [BootstrapPhase::Check { detail: "linux-x64".to_owned() }]);
}

#[tokio::test]
async fn upload_only_when_missing() {
    // A missing install uploads the bundle of the server platform with its digests.
    let release = all_platforms();
    let (env, ssh) = world(vec![result(empty()), result(json!({ "started": true }))]);
    let phases = Phases::default();
    let report = run_bootstrap(&env, &AttemptContext::default(), "missing-install", None, &release, &phases).await.unwrap();
    assert_eq!(ssh.call_count(), 2);
    let ensure = ssh.program_args(1);
    let (sha256, bundle_sha256) = release.digests("linux-x64");
    assert_eq!(
        (&ensure["mode"], &ensure["upload"], &ensure["sha256"], &ensure["bundleSha256"]),
        (&json!("ensure"), &json!(true), &json!(sha256), &json!(bundle_sha256))
    );
    assert_eq!(ssh.input(1), b"bundle linux-x64\n");
    assert!(ssh.input(0).is_empty());
    assert!(report.started);
    assert_eq!(phases.lock().unwrap()[1], BootstrapPhase::Install);

    // An installed build with an older core runs ensure without the upload and reports the replaced core.
    let (env, ssh) = world(vec![result(older()), result(json!({ "started": true, "replaced": { "pid": 4000, "version": "1.4.5", "graceful": true } }))]);
    let phases = Phases::default();
    let report = run_bootstrap(&env, &AttemptContext::default(), "newer-client", None, &release, &phases).await.unwrap();
    assert!(ssh.program_args(1).get("upload").is_none());
    assert!(ssh.input(1).is_empty());
    assert_eq!(report.replaced.map(|replaced| (replaced.pid, replaced.graceful)), Some((4000, true)));
    assert_eq!(phases.lock().unwrap()[1], BootstrapPhase::Start);

    // A build removed between the probe and the ensure is uploaded by a second ensure.
    let (env, ssh) = world(vec![
        result(older()),
        error_reply("install-missing", "The Mixdog runtime is not installed on the server and must be uploaded.", None),
        result(json!({ "started": true })),
    ]);
    run_bootstrap(&env, &AttemptContext::default(), "removed-between", None, &release, &Phases::default()).await.unwrap();
    assert_eq!(ssh.call_count(), 3);
    assert_eq!(ssh.program_args(2)["upload"], json!(true));
    assert!(!ssh.input(2).is_empty());
}

#[tokio::test]
async fn an_older_desktop_is_refused_by_the_server_and_nothing_is_retried() {
    let words = "This Mixdog (1.4.6) is older than the one on the server (1.5.0). Update Mixdog on this PC.";
    let (env, ssh) = world(vec![result(empty()), error_reply("client-outdated", words, None)]);
    let outcome = run_bootstrap(&env, &AttemptContext::default(), "older-client", None, &all_platforms(), &Phases::default()).await;
    let error = outcome.unwrap_err();
    assert!(error.is_terminal());
    let view = failure_of(&error, &target("older-client"), Platform::Linux);
    assert_eq!((view.kind, view.message.as_str()), (SshFailureKind::Failed { message: words.to_owned() }, words));
    assert_eq!(ssh.call_count(), 2);
}

#[tokio::test]
async fn a_confirmation_sends_exactly_the_token_of_the_listing_the_user_saw_once() {
    let drain = json!({ "drainId": "d1", "confirmToken": "tok-1",
        "running": [{ "kind": "turn", "threadId": "t1", "turnId": "u1", "title": "fix the build" }] });
    let busy = error_reply("daemon-busy-other-version", "The Mixdog core (1.4.5) is running 1 turn on the server.", Some(drain));
    let (env, ssh) =
        world(vec![result(older()), busy, result(older()), result(json!({ "started": true })), result(older()), result(json!({ "started": true }))]);
    let release = all_platforms();
    let plain = AttemptContext::default();
    let confirming = AttemptContext { force_restart: true, ..Default::default() };
    let error = bootstrap_error(run_bootstrap(&env, &plain, "busy-server", None, &release, &Phases::default()).await);
    assert_eq!(error.detail.as_ref().map(|listing| listing.running[0].title.as_str()), Some("fix the build"));
    assert!(error.is_terminal());
    assert!(ssh.program_args(1).get("confirmToken").is_none());
    // The user confirms: the same server gets the token of the listing they saw.
    run_bootstrap(&env, &confirming, "busy-server", None, &release, &Phases::default()).await.unwrap();
    assert_eq!(ssh.program_args(3)["confirmToken"], json!("tok-1"));
    // The confirmation covered that open only.
    run_bootstrap(&env, &confirming, "busy-server", None, &release, &Phases::default()).await.unwrap();
    assert!(ssh.program_args(5).get("confirmToken").is_none());
}

// ---- the release's bundles: this PC's copy, else a download ----

#[tokio::test]
async fn server_logins_travel_as_the_model_login_argument_this_pcs_logins_as_nothing() {
    let (env, ssh) = world(vec![result(json!({}))]);
    run_bootstrap(&env, &AttemptContext::default(), "pc-logins", Some(ModelLogin::Pc), &all_platforms(), &Phases::default()).await.unwrap();
    assert!(ssh.program_args(0).get("modelLogin").is_none());
    let (env, ssh) = world(vec![result(json!({}))]);
    run_bootstrap(&env, &AttemptContext::default(), "server-logins", Some(ModelLogin::Server), &all_platforms(), &Phases::default()).await.unwrap();
    assert_eq!(ssh.program_args(0)["modelLogin"], json!("server"));
    // The probe also asks for the lock timings, so a server on either mode runs the same program.
    assert_eq!(ssh.program_args(0)["lockWaitMs"], json!(240_000));
}

/// The release's asset server: answers every download with `answer` and records what it was asked for.
struct FakeRelease {
    answer: Result<Vec<u8>, String>,
    asked: Mutex<Vec<(String, u64)>>,
}

impl FakeRelease {
    fn answering(answer: Result<Vec<u8>, String>) -> Arc<Self> {
        Arc::new(Self { answer, asked: Mutex::new(Vec::new()) })
    }

    fn asked(&self) -> Vec<(String, u64)> {
        self.asked.lock().unwrap().clone()
    }
}

#[async_trait]
impl AssetFetcher for FakeRelease {
    async fn fetch(&self, url: &str, length: u64) -> Result<Vec<u8>, String> {
        self.asked.lock().unwrap().push((url.to_owned(), length));
        self.answer.clone()
    }
}

const ASSET: &str = "mixdog-server-linux-x64.tgz";

/// An app that carries the manifest of a 1.5.0 release and no bundle, with a data folder of its own.
struct Carried {
    _dir: tempfile::TempDir,
    runtimes: PathBuf,
    install_id: String,
    bundle: Vec<u8>,
}

impl Carried {
    fn cached(&self) -> PathBuf {
        self.runtimes.join(&self.install_id).join(ASSET)
    }

    fn imported(&self) -> PathBuf {
        self.runtimes.join("import").join(ASSET)
    }
}

/// `env`, the machine of another ssh stand-in, made the one of the app `from` is.
fn same_app(from: &SshEnv, env: &mut SshEnv) {
    env.server_cores_dir = from.server_cores_dir.clone();
    env.env = from.env.clone();
}

fn put(path: &Path, bytes: &[u8]) {
    mixdog_fsio::create_dir_all(&Unlaned, path.parent().unwrap()).unwrap();
    mixdog_fsio::write(&Unlaned, path, bytes).unwrap();
}

fn exists(path: &Path) -> bool {
    mixdog_fsio::exists(&Unlaned, path).unwrap()
}

/// Makes `env` the machine of an app that carries the manifest of a 1.5.0 release with a linux-x64 bundle.
fn app_carrying_manifest(env: &mut SshEnv) -> Carried {
    let dir = tempfile::tempdir().unwrap();
    let bundle = b"mixdogd and payload for linux-x64".to_vec();
    let entry = ServerBinaryEntry {
        target: "x86_64-unknown-linux-gnu".to_owned(),
        sha256: sha256_hex(b"mixdogd"),
        size: 7,
        bundle: Some(ServerBundleEntry { asset: ASSET.to_owned(), sha256: sha256_hex(&bundle), size: bundle.len() as u64, content: "c".to_owned() }),
    };
    let binaries = BTreeMap::from([("linux-x64".to_owned(), entry)]);
    let manifest = ServerManifest { version: "1.5.0".to_owned(), build: manifest_build(&binaries), binaries };
    let cores = dir.path().join("server-cores");
    put(&cores.join(SERVER_MANIFEST_FILE), &serde_json::to_vec(&manifest).unwrap());
    let data = dir.path().join("data");
    env.server_cores_dir = Some(cores);
    env.env.insert("MIXDOG_DATA_DIR".to_owned(), data.to_string_lossy().into_owned());
    Carried { _dir: dir, runtimes: data.join("server-runtimes"), install_id: manifest.install_id(), bundle }
}

#[tokio::test]
async fn a_missing_install_downloads_its_platforms_bundle_once_and_the_next_install_uploads_the_kept_copy() {
    let (mut env, ssh) = world(vec![result(empty()), result(json!({ "started": true }))]);
    let carried = app_carrying_manifest(&mut env);
    let earlier = carried.runtimes.join("1.4.6-0123456789abcdef").join(ASSET);
    put(&earlier, b"an earlier build's bundle");
    let brought = carried.runtimes.join("import").join("mixdog-server-darwin-arm64.tgz");
    put(&brought, b"brought by hand");
    let release = FakeRelease::answering(Ok(carried.bundle.clone()));
    let payloads = StagedPayloads::with_fetcher(&Unlaned, &env, release.clone()).unwrap();
    run_bootstrap(&env, &AttemptContext::default(), "fresh-server", None, &payloads, &Phases::default()).await.unwrap();
    assert_eq!(
        release.asked(),
        [("https://github.com/tribgames/mixdog/releases/download/v1.5.0/mixdog-server-linux-x64.tgz".to_owned(), carried.bundle.len() as u64)]
    );
    assert_eq!(ssh.input(1), carried.bundle, "the downloaded bytes go up the ssh connection");
    assert_eq!(mixdog_fsio::read(&Unlaned, carried.cached()).unwrap(), carried.bundle);
    assert!(!exists(earlier.parent().unwrap()), "an earlier build's bundle is not kept once this build's is");
    assert!(exists(&brought), "the import folder is not the cache's to clear");

    let (mut next, next_ssh) = world(vec![result(empty()), result(json!({ "started": true }))]);
    same_app(&env, &mut next);
    let payloads = StagedPayloads::with_fetcher(&Unlaned, &next, release.clone()).unwrap();
    run_bootstrap(&next, &AttemptContext::default(), "second-server", None, &payloads, &Phases::default()).await.unwrap();
    assert_eq!(release.asked().len(), 1, "the kept copy serves the next install");
    assert_eq!(next_ssh.input(1), carried.bundle);
}

#[tokio::test]
async fn a_damaged_kept_copy_is_not_uploaded_and_the_download_replaces_it() {
    let (mut env, ssh) = world(vec![result(empty()), result(json!({ "started": true }))]);
    let carried = app_carrying_manifest(&mut env);
    let mut damaged = carried.bundle.clone();
    damaged[0] ^= 1;
    put(&carried.cached(), &damaged);
    let release = FakeRelease::answering(Ok(carried.bundle.clone()));
    let payloads = StagedPayloads::with_fetcher(&Unlaned, &env, release.clone()).unwrap();
    run_bootstrap(&env, &AttemptContext::default(), "damaged-cache", None, &payloads, &Phases::default()).await.unwrap();
    assert_eq!(release.asked().len(), 1);
    assert_eq!(ssh.input(1), carried.bundle);
    assert_eq!(mixdog_fsio::read(&Unlaned, carried.cached()).unwrap(), carried.bundle);
}

#[tokio::test]
async fn a_bundle_brought_by_hand_is_held_to_the_same_rule_and_moves_into_the_cache() {
    let (mut env, ssh) = world(vec![result(empty()), result(json!({ "started": true }))]);
    let carried = app_carrying_manifest(&mut env);
    put(&carried.imported(), &carried.bundle);
    let release = FakeRelease::answering(Err("offline".to_owned()));
    let payloads = StagedPayloads::with_fetcher(&Unlaned, &env, release.clone()).unwrap();
    run_bootstrap(&env, &AttemptContext::default(), "offline-import", None, &payloads, &Phases::default()).await.unwrap();
    assert!(release.asked().is_empty());
    assert_eq!(ssh.input(1), carried.bundle);
    assert_eq!(mixdog_fsio::read(&Unlaned, carried.cached()).unwrap(), carried.bundle);
    assert!(!exists(&carried.imported()));

    // Another file under the asset's name is refused and named; the person's file stays as it is.
    let (mut env, ssh) = world(vec![result(empty())]);
    let carried = app_carrying_manifest(&mut env);
    put(&carried.imported(), b"another release's bundle");
    let release = FakeRelease::answering(Err("offline".to_owned()));
    let payloads = StagedPayloads::with_fetcher(&Unlaned, &env, release.clone()).unwrap();
    let error = bootstrap_error(run_bootstrap(&env, &AttemptContext::default(), "wrong-import", None, &payloads, &Phases::default()).await);
    let refused = format!("{} is not that file", carried.imported().display());
    assert!(error.message.contains(&refused), "{}", error.message);
    assert_eq!(release.asked().len(), 1);
    assert_eq!(ssh.call_count(), 1);
    assert_eq!(mixdog_fsio::read(&Unlaned, carried.imported()).unwrap(), b"another release's bundle");
}

#[test]
fn terminal_classification_covers_refusals_and_mismatches_not_transient_trouble() {
    let terminal = |code: &str| ConnectError::Bootstrap(RemoteBootstrapError::from_wire(code, code, None)).is_terminal();
    for code in [
        "client-outdated",
        "daemon-model-login",
        "protocol-mismatch",
        "unsupported-platform",
        "daemon-busy-other-version",
        "install-locked",
        "port-unavailable",
        "local-payload",
    ] {
        assert!(terminal(code), "{code}");
    }
    for code in ["protocol", "remote-shell", "daemon-timeout", "daemon-exited", "daemon-unhealthy", "install-failed", "install-missing"] {
        assert!(!terminal(code), "{code}");
    }
    assert!(ConnectError::from(SshError::new("Host key verification failed.", FailureClass::Terminal)).is_terminal());
    assert!(!ConnectError::from(SshError::new("Connection refused", FailureClass::Transient)).is_terminal());
}

// ---- cleanup ----

fn probe_reply(installed: bool) -> Reply {
    result(json!({ "installed": installed }))
}

fn cleanup_reply(cleanup: Value) -> Reply {
    result(json!({ "cleanup": cleanup }))
}

async fn run_cleanup(
    env: &SshEnv,
    host: &str,
    remove_user_data: bool,
    events: &Mutex<Vec<CleanupProgress>>,
) -> Result<crate::cleanup::CleanupReport, ConnectError> {
    let release = all_platforms();
    let progress = |event: CleanupProgress| events.lock().unwrap().push(event);
    cleanup_server(env, &AttemptContext::default(), &target(host), CleanupOptions { remove_user_data, payloads: &release }, &progress).await
}

#[tokio::test]
async fn cleanup_stops_the_core_then_removes_everything_but_user_data() {
    let (env, ssh) = world(vec![
        probe_reply(true),
        cleanup_reply(json!({ "stopped": { "pid": 4242, "stopped": true }, "removed": [], "kept": [] })),
        cleanup_reply(json!({ "stopped": null, "removed": ["versions", "deps", "daemon.log", "state.json"], "kept": ["user-data"] })),
    ]);
    let events = Mutex::new(Vec::new());
    let report = run_cleanup(&env, "devbox", false, &events).await.unwrap();
    let shape = |n: usize| {
        let args = ssh.program_args(n);
        (args["mode"].clone(), args.get("phase").cloned(), args.get("removeUserData").cloned(), args.get("upload").cloned())
    };
    assert_eq!(shape(0), (json!("probe"), None, None, None));
    assert_eq!(shape(1), (json!("cleanup"), Some(json!("stop")), None, None));
    assert_eq!(shape(2), (json!("cleanup"), Some(json!("remove")), None, None));
    let events = events.lock().unwrap();
    assert_eq!(events[0], CleanupProgress::Connect);
    assert_eq!(events[1], CleanupProgress::Stop { detail: crate::said::CLEANUP_STOPPED.said([("pid", 4242)]) });
    assert!(matches!(&events[2], CleanupProgress::Remove { detail } if detail.message.params.get("kept").is_some_and(|kept| kept.contains("user-data"))));
    assert_eq!(events[3], CleanupProgress::Done);
    assert_eq!((report.removed.len(), report.kept.clone()), (4, vec!["user-data".to_owned()]));
    assert_eq!(report.stopped.map(|core| core.pid), Some(4242));
}

#[tokio::test]
async fn the_servers_refusal_stops_the_cleanup() {
    for phase in ["stop", "remove"] {
        let refusal = || error_reply("daemon-unproven", "A process (pid 77) ... nothing was removed.", None);
        let replies = if phase == "stop" {
            vec![probe_reply(true), refusal()]
        } else {
            vec![probe_reply(true), cleanup_reply(json!({ "stopped": null, "removed": [], "kept": [] })), refusal()]
        };
        let (env, ssh) = world(replies);
        let events = Mutex::new(Vec::new());
        let Err(ConnectError::Bootstrap(error)) = run_cleanup(&env, "devbox-refusing", true, &events).await else {
            panic!("the cleanup should have been refused")
        };
        assert!(error.code == "daemon-unproven" && error.message.contains("pid 77"));
        assert_eq!(ssh.call_count(), if phase == "stop" { 2 } else { 3 });
        assert!(!events.lock().unwrap().iter().any(|event| matches!(event, CleanupProgress::Remove { .. } | CleanupProgress::Done)));
    }
}

// ---- failure views ----

const LINUX: Platform = Platform::Linux;

fn ssh_error(message: &str, kind: FailureClass, stderr: &str) -> ConnectError {
    SshError::new(message, kind).with_stderr(stderr, Some(255)).into()
}

fn view(error: &ConnectError) -> SshFailureKind {
    failure_of(error, &target("root@123.45.67.89"), LINUX).kind
}

#[test]
fn a_changed_host_key_blocks_a_plain_network_failure_is_shown_as_it_is() {
    let changed = ssh_error("x", FailureClass::Terminal, "@ WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED! @");
    let shown = failure_of(&changed, &target("root@123.45.67.89"), LINUX);
    assert_eq!(shown.kind, SshFailureKind::HostKeyChanged { previous: None, current: None });
    assert!(shown.settings_required);
    let timeout = ssh_error("ssh root@123.45.67.89 failed:\nConnection timed out", FailureClass::Transient, "Connection timed out");
    let shown = failure_of(&timeout, &target("root@123.45.67.89"), LINUX);
    assert_eq!(shown.kind, SshFailureKind::Failed { message: "ssh root@123.45.67.89 failed:\nConnection timed out".to_owned() });
    assert!(!shown.settings_required);
}

#[test]
fn strict_checking_a_key_never_seen_is_a_plain_failure_a_changed_one_still_blocks() {
    let unknown = ssh_error(
        "x",
        FailureClass::Terminal,
        "No ED25519 host key is known for 123.45.67.89 and you have requested strict checking.\nHost key verification failed.",
    );
    assert!(matches!(view(&unknown), SshFailureKind::Failed { .. }));
    let changed =
        ssh_error("x", FailureClass::Terminal, "Host key for 123.45.67.89 has changed and you have requested strict checking.\nHost key verification failed.");
    assert_eq!(view(&changed), SshFailureKind::HostKeyChanged { previous: None, current: None });
}
