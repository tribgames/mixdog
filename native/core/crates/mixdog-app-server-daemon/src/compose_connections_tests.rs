//! The adapters of the connections composition: what they answer over fakes (no process is started and no window is opened).

use std::sync::atomic::{AtomicBool, Ordering};

use mixdog_app_protocol::v2::connections::HostClaimResources;
use mixdog_core_api::mock::MockHostChannel;
use mixdog_core_domains::notify::engine::ToastStyle;
use mixdog_ssh::context::{ChildExit, SshChild};
use mixdog_ssh::install_wire::{ServerArch, ServerOs};
use tokio::io::AsyncWrite;

use super::*;

/// A file system with the listed files.
struct Files(Vec<PathBuf>);

impl ConfigFiles for Files {
    fn read_text(&self, _path: &Path) -> Option<String> {
        None
    }

    fn list_names(&self, _directory: &Path) -> Vec<String> {
        Vec::new()
    }

    fn is_file(&self, path: &Path) -> bool {
        self.0.iter().any(|file| file == path)
    }
}

struct FakeChild {
    stdout: Option<Vec<u8>>,
    stderr: Option<Vec<u8>>,
    code: Option<i32>,
    killed: Arc<AtomicBool>,
}

#[async_trait]
impl SshChild for FakeChild {
    fn take_stdin(&mut self) -> Option<Box<dyn AsyncWrite + Send + Unpin>> {
        Some(Box::new(tokio::io::sink()))
    }

    fn take_stdout(&mut self) -> Option<Box<dyn AsyncRead + Send + Unpin>> {
        self.stdout.take().map(|bytes| Box::new(std::io::Cursor::new(bytes)) as Box<dyn AsyncRead + Send + Unpin>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn AsyncRead + Send + Unpin>> {
        self.stderr.take().map(|bytes| Box::new(std::io::Cursor::new(bytes)) as Box<dyn AsyncRead + Send + Unpin>)
    }

    async fn wait(&mut self) -> io::Result<ChildExit> {
        Ok(ChildExit { code: self.code, signal: None })
    }

    fn kill(&mut self) {
        self.killed.store(true, Ordering::SeqCst);
    }
}

/// Starts nothing: answers with a scripted child and remembers what it was asked to run.
struct FakeSpawner {
    started: Mutex<Vec<PreparedSpawn>>,
    child: Mutex<Option<FakeChild>>,
}

impl SshSpawner for FakeSpawner {
    fn spawn(&self, prepared: &PreparedSpawn) -> io::Result<Box<dyn SshChild>> {
        self.started.lock().unwrap().push(prepared.clone());
        match self.child.lock().unwrap().take() {
            Some(child) => Ok(Box::new(child)),
            None => Err(io::Error::new(io::ErrorKind::NotFound, "nothing to start")),
        }
    }
}

fn no_env(_: &str) -> Option<String> {
    None
}

fn test_env(spawner: Arc<dyn SshSpawner>, server_cores_dir: Option<PathBuf>) -> SshEnv {
    SshEnv {
        platform: Platform::Linux,
        env: BTreeMap::new(),
        home: PathBuf::from("/home/user"),
        askpass_helper: None,
        server_cores_dir,
        files: Arc::new(Files(Vec::new())),
        config_files: Arc::new(NoConfigFiles),
        tools: Arc::new(SpawnedTools::new(spawner.clone())),
        spawner,
        diagnostics: Arc::new(Diagnostics::new()),
    }
}

#[tokio::test]
async fn a_tool_reports_what_it_printed_and_its_exit_code() {
    let spawner = Arc::new(FakeSpawner {
        started: Mutex::new(Vec::new()),
        child: Mutex::new(Some(FakeChild { stdout: Some(b"OpenSSH_9.5".to_vec()), stderr: Some(b"warning".to_vec()), code: Some(3), killed: Arc::default() })),
    });
    let tools = SpawnedTools::new(spawner.clone());
    let output = tools.run(Path::new("ssh"), &["-V".to_owned()], Duration::from_secs(5)).await.expect("the tool ran");
    assert_eq!(output, ToolOutput { exit_code: Some(3), stdout: "OpenSSH_9.5".to_owned(), stderr: "warning".to_owned() });
    let started = spawner.started.lock().unwrap();
    assert_eq!(started.len(), 1);
    assert_eq!((started[0].command.as_path(), started[0].args.as_slice(), started[0].env.is_none()), (Path::new("ssh"), &["-V".to_owned()][..], true));
}

#[tokio::test]
async fn a_tool_that_cannot_be_started_is_the_error_of_the_run() {
    let spawner = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let error = SpawnedTools::new(spawner).run(Path::new("ssh-keygen"), &[], Duration::from_secs(5)).await.expect_err("nothing was started");
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[tokio::test]
async fn nothing_staged_is_a_local_payload_failure_and_an_identity_that_matches_no_server() {
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let payloads = LocalPayloads::new(Arc::new(test_env(spawner, None)), Arc::default());
    assert_eq!(payloads.identity(), &ServerIdentity { version: String::new(), build: String::new() });
    let error = payloads.binary(ServerPlatform { os: ServerOs::Linux, arch: ServerArch::X64 }).err().expect("no runtime is staged");
    assert_eq!(error.code, "local-payload");
}

#[test]
fn the_askpass_helper_is_the_named_file_else_the_one_beside_the_core() {
    let dir = PathBuf::from("/app/core");
    let beside = dir.join(if cfg!(windows) { "mixdog-askpass.exe" } else { "mixdog-askpass" });
    let named = PathBuf::from("/elsewhere/askpass");
    let env = |name: &str| (name == ASKPASS_ENV).then(|| named.to_string_lossy().into_owned());
    assert_eq!(askpass_helper(&env, Some(dir.as_path()), &Files(vec![named.clone(), beside.clone()])), Some(named.clone()));
    assert_eq!(askpass_helper(&env, Some(dir.as_path()), &Files(vec![beside.clone()])), Some(beside.clone()));
    assert_eq!(askpass_helper(&no_env, Some(dir.as_path()), &Files(vec![named, beside.clone()])), Some(beside));
    assert_eq!(askpass_helper(&no_env, Some(dir.as_path()), &Files(Vec::new())), None);
    assert_eq!(askpass_helper(&no_env, None, &Files(Vec::new())), None);
}

#[test]
fn the_server_runtimes_are_the_named_folder_else_the_staged_one_beside_the_core() {
    let dir = PathBuf::from("/app/core");
    let staged = PathBuf::from("/app/server-cores");
    let manifest = staged.join(SERVER_MANIFEST_FILE);
    let named = |name: &str| (name == SERVER_CORES_ENV).then(|| "/custom/cores".to_owned());
    assert_eq!(server_cores_dir(&named, Some(dir.as_path()), &Files(Vec::new())), Some(PathBuf::from("/custom/cores")));
    assert_eq!(server_cores_dir(&no_env, Some(dir.as_path()), &Files(vec![manifest])), Some(staged));
    // A folder without the release manifest is nothing staged.
    assert_eq!(server_cores_dir(&no_env, Some(dir.as_path()), &Files(Vec::new())), None);
    assert_eq!(server_cores_dir(&no_env, None, &Files(Vec::new())), None);
}

#[test]
fn the_presence_watch_reports_changes_only() {
    let mut watch = PresenceWatch::default();
    assert_eq!(watch.sample(false), None, "an absent host at the start is no change");
    assert_eq!(watch.sample(true), Some(true));
    assert_eq!(watch.sample(true), None);
    assert_eq!(watch.sample(false), Some(false));
    assert_eq!(watch.sample(false), None);
    assert_eq!(watch.sample(true), Some(true));
}

fn focus(windows: Vec<WindowFocusEntry>) -> HostWindowFocus {
    HostWindowFocus::new(Arc::new(move || Some(WindowFocusValue { windows: windows.clone() })))
}

fn entry(connection_id: &str, visible: bool, focused: bool, session_id: Option<&str>) -> WindowFocusEntry {
    WindowFocusEntry { connection_id: connection_id.to_owned(), visible, focused, session_ids: session_id.map(str::to_owned).into_iter().collect() }
}

#[test]
fn a_window_is_in_front_only_when_it_is_visible_and_focused() {
    let source = focus(vec![entry("a", true, true, Some("s1")), entry("b", true, false, Some("s2")), entry("c", false, true, None)]);
    assert!(source.is_foreground("a"));
    assert!(!source.is_foreground("b"));
    assert!(!source.is_foreground("c"));
    assert!(!source.is_foreground("unknown"));
}

#[test]
fn a_session_is_on_screen_when_the_focused_window_of_the_server_shows_it() {
    let source = focus(vec![entry("a", true, true, Some("s1")), entry("b", true, false, Some("s2"))]);
    assert!(source.session_on_screen("a", "s1"));
    assert!(!source.session_on_screen("a", "s2"));
    assert!(!source.session_on_screen("b", "s2"), "an unfocused window shows nothing to the person");
}

#[test]
fn a_host_that_reported_no_window_state_has_no_window_in_front() {
    let source = HostWindowFocus::new(Arc::new(|| None));
    assert!(!source.is_foreground("a"));
    assert!(!source.session_on_screen("a", "s"));
}

fn toasts(host: Arc<MockHostChannel>, percent: i64) -> HostToasts {
    HostToasts::new(host, Arc::new(move || ToastStyle::for_volume(percent)))
}

fn shown(title: &str) -> HostNotificationShowParams {
    HostNotificationShowParams {
        title: title.to_owned(),
        body: "done".to_owned(),
        thread_id: None,
        // A final answer: the notifier asks for a sound, and the sink gives this PC's own.
        sound: Some("default".to_owned()),
        volume: None,
        connection_id: Some("srv".to_owned()),
        label: Some("Server".to_owned()),
        wait_id: None,
    }
}

#[test]
fn a_servers_toast_goes_to_the_host_with_this_pcs_sound_and_volume() {
    let host = Arc::new(MockHostChannel::default());
    host.claim(HostCapability::Notifications);
    toasts(host.clone(), 40).show(shown("Server · answer")).expect("the host takes it");
    let sent = host.sent();
    assert_eq!(sent.len(), 1);
    let (capability, method, params) = &sent[0];
    assert_eq!((*capability, method.as_str()), (HostCapability::Notifications, "host/notification/show"));
    assert_eq!(params["title"], "Server · answer");
    assert_eq!(params["connectionId"], "srv");
    assert_eq!(params["sound"], ToastStyle::SOUND);
    assert_eq!(params["volume"], 40.0);
}

#[test]
fn a_muted_volume_is_the_silent_sound() {
    let host = Arc::new(MockHostChannel::default());
    host.claim(HostCapability::Notifications);
    toasts(host.clone(), 0).show(shown("t")).expect("the host takes it");
    assert_eq!(host.sent()[0].2["sound"], ToastStyle::MUTED);
}

#[test]
fn a_toast_without_a_host_is_the_error_of_the_show() {
    let host = Arc::new(MockHostChannel::default());
    assert!(toasts(host, 50).show(shown("t")).is_err());
}

/// Remembers the power events it was told of.
struct PowerSpy(Mutex<Vec<PowerEvent>>);

impl PowerSink for PowerSpy {
    fn power(&self, event: PowerEvent) {
        self.0.lock().unwrap().push(event);
    }
}

#[test]
fn a_power_event_reaches_every_sink_in_order() {
    let (first, second) = (Arc::new(PowerSpy(Mutex::default())), Arc::new(PowerSpy(Mutex::default())));
    let sinks = PowerSinks(vec![first.clone(), second.clone()]);
    sinks.power(PowerEvent::Suspend);
    sinks.power(PowerEvent::Resume);
    for spy in [first, second] {
        assert_eq!(*spy.0.lock().unwrap(), vec![PowerEvent::Suspend, PowerEvent::Resume]);
    }
}

#[test]
fn a_power_event_before_the_service_exists_is_nobodys() {
    LateConnectionsPower::default().power(PowerEvent::Suspend);
}

/// A toast the notifier asked no sound for (anything but a session's final answer) carries none, whatever this PC's volume.
#[test]
fn a_toast_that_asked_for_no_sound_carries_none() {
    let host = Arc::new(MockHostChannel::default());
    host.claim(HostCapability::Notifications);
    toasts(host.clone(), 40).show(HostNotificationShowParams { sound: None, ..shown("t") }).expect("the host takes it");
    let params = &host.sent()[0].2;
    assert!(params.get("sound").is_none_or(serde_json::Value::is_null), "{params}");
    assert!(params.get("volume").is_none_or(serde_json::Value::is_null), "{params}");
}

#[test]
fn the_ssh_environment_takes_the_names_ssh_reads_from_the_composed_reader() {
    let injected = |name: &str| match name {
        "PATH" => Some("/injected/bin".to_owned()),
        "MIXDOG_DESKTOP_USER_DATA" => Some("/injected/profile".to_owned()),
        _ => None,
    };
    let vars = ssh_vars(&injected, Path::new("/data"));
    assert_eq!(vars["PATH"], "/injected/bin");
    assert_eq!(vars["MIXDOG_DESKTOP_USER_DATA"], "/injected/profile");
    // Mixdog's ssh files follow the core's data folder, whatever the reader says.
    assert_eq!(vars["MIXDOG_DATA_DIR"], Path::new("/data").to_string_lossy());
    let hidden = ssh_vars(&|name: &str| (name == "MIXDOG_DATA_DIR").then(|| "/elsewhere".to_owned()), Path::new("/data"));
    assert_eq!(hidden["MIXDOG_DATA_DIR"], Path::new("/data").to_string_lossy());
}

fn data_env(spawner: Arc<dyn SshSpawner>, data_dir: &Path) -> SshEnv {
    let mut env = test_env(spawner, None);
    env.files = Arc::new(LaneFiles(&mixdog_fsio::Unlaned));
    env.env.insert("MIXDOG_DATA_DIR".to_owned(), data_dir.to_string_lossy().into_owned());
    env
}

#[tokio::test]
async fn mixdogs_ssh_files_are_the_generic_config_of_the_machine_once_prepared() {
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let folder = tempfile::tempdir().expect("a folder");
    let parts = mixdog_ssh_files(data_env(spawner, folder.path())).await;
    let generic = parts.env.config_files.generic().expect("Mixdog's own config is named");
    assert_eq!(generic, folder.path().join("ssh").join("config"));
    assert_eq!(parts.configs.generic(), Some(generic));
}

#[tokio::test]
async fn an_ssh_folder_that_cannot_be_prepared_leaves_the_machine_without_a_config_of_its_own_and_the_core_running() {
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let folder = tempfile::tempdir().expect("a folder");
    // The data folder is a file: no folder can be made under it.
    let blocked = folder.path().join("data");
    mixdog_fsio::write(&mixdog_fsio::Unlaned, &blocked, "a file").expect("a file");
    let parts = mixdog_ssh_files(data_env(spawner, &blocked)).await;
    assert_eq!(parts.env.config_files.generic(), None, "ssh reads the user's own files");
    assert_eq!(parts.configs.generic(), None);
}

fn claim(cores: &str) -> Option<HostClaimResources> {
    Some(HostClaimResources { server_cores_dir: Some(cores.to_owned()), askpass_helper: None })
}

#[test]
fn a_claim_sets_the_resources_and_the_end_of_that_claim_clears_them() {
    let claims = Arc::new(ResourceClaims::default());
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let env = test_env(spawner, None);
    assert_eq!(claims.resources().applied(&env).server_cores_dir, None);
    let first = claims.attach(claim("/desktop/cores"));
    assert_eq!(claims.resources().applied(&env).server_cores_dir, Some(PathBuf::from("/desktop/cores")));
    drop(first);
    assert_eq!(claims.resources().applied(&env).server_cores_dir, None, "the claimant went");
}

#[test]
fn a_replacing_claim_attaches_before_the_old_one_is_dropped_and_keeps_its_own_resources() {
    let claims = Arc::new(ResourceClaims::default());
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let env = test_env(spawner, None);
    let old = claims.attach(claim("/old"));
    let new = claims.attach(claim("/new"));
    drop(old);
    assert_eq!(claims.resources().applied(&env).server_cores_dir, Some(PathBuf::from("/new")));
    // A claim that names nothing leaves nothing of the one before.
    let bare = claims.attach(None);
    assert_eq!(claims.resources().applied(&env).server_cores_dir, None);
    drop((new, bare));
}

#[test]
fn the_server_runtimes_are_read_from_the_folder_a_claim_that_arrives_later_names() {
    let spawner: Arc<dyn SshSpawner> = Arc::new(FakeSpawner { started: Mutex::new(Vec::new()), child: Mutex::new(None) });
    let claims = Arc::new(ResourceClaims::default());
    let env = Arc::new(test_env(spawner, None));
    let payloads = LocalPayloads::new(env.clone(), claims.resources());
    assert!(Arc::ptr_eq(&payloads.env, &env));
    let platform = ServerPlatform { os: ServerOs::Linux, arch: ServerArch::X64 };
    let before = payloads.binary(platform).err().expect("nothing is staged");
    let no_folder = mixdog_ssh::said::APP_LACKS_FILES.english;
    assert_eq!(before.message, no_folder, "no folder is named yet");
    let folder = tempfile::tempdir().expect("a folder");
    let _claim = claims.attach(claim(&folder.path().to_string_lossy()));
    let after = payloads.binary(platform).err().expect("the named folder holds no release");
    assert_eq!(after.code, "local-payload");
    assert_ne!(after.message, no_folder, "the claimed folder was read: {}", after.message);
}
