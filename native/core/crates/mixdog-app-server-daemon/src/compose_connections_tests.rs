//! The adapters of the connections composition: what they answer over fakes (no process is started and no window is opened).

use std::sync::atomic::{AtomicBool, Ordering};

use mixdog_app_protocol::v2::connections::HostClaimResources;
use mixdog_core_api::mock::MockHostChannel;
use mixdog_core_domains::notify::engine::ToastStyle;
use mixdog_ssh::context::{ChildExit, SshChild};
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

fn focus(windows: Vec<WindowFocusEntry>) -> HostWindowFocus {
    HostWindowFocus::new(Arc::new(move || Some(WindowFocusValue { windows: windows.clone() })))
}

fn entry(connection_id: &str, visible: bool, focused: bool, session_id: Option<&str>) -> WindowFocusEntry {
    WindowFocusEntry { connection_id: connection_id.to_owned(), visible, focused, session_ids: session_id.map(str::to_owned).into_iter().collect() }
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
