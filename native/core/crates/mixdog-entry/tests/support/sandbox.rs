//! A throwaway home, data and work folder for a run of the binary, and the environment it is started with: nothing of the machine's
//! own profile, a `PATH` without any folder that holds Node or Electron, and a fence in front of every real provider.
#![allow(dead_code, reason = "each test uses the part it needs")]
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test lays out folders, reads the host's PATH and listens on a loopback port")]

use std::ffi::OsString;
use std::io::Read;
use std::net::SocketAddr;
use std::net::TcpListener;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

/// The folders of one run.
pub struct Sandbox {
    dir: tempfile::TempDir,
    fence: Fence,
}

/// The proxy every proxied request of a run goes to (a pinned connection is never proxied), whichever process of the run makes it:
/// it reads the request's head, keeps its first line and its `User-Agent`, and closes the connection, so a request that did not
/// take the stand-in's pin fails on this machine instead of reaching a real host, and the failure names it.
struct Fence {
    addr: SocketAddr,
    taken: Arc<AtomicUsize>,
    heads: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// The first line of a proxied request (`CONNECT host:port HTTP/1.1`, or an absolute-URI request) and its `User-Agent`.
fn head_of(mut connection: std::net::TcpStream) -> String {
    let _ = connection.set_read_timeout(Some(Duration::from_secs(2)));
    let mut head = Vec::new();
    let mut chunk = [0u8; 4096];
    while !head.windows(4).any(|window| window == b"\r\n\r\n") && head.len() < 16 * 1024 {
        match connection.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(read) => head.extend_from_slice(&chunk[..read]),
        }
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let mut lines = head.split("\r\n");
    let first = lines.next().filter(|line| !line.is_empty()).unwrap_or("(no request)").to_owned();
    match lines.find(|line| line.to_ascii_lowercase().starts_with("user-agent:")) {
        Some(agent) => format!("{first} ({})", agent.trim()),
        None => first,
    }
}

impl Fence {
    fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (taken, heads, stop) = (Arc::new(AtomicUsize::new(0)), Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicBool::new(false)));
        let (count, kept, stopped) = (Arc::clone(&taken), Arc::clone(&heads), Arc::clone(&stop));
        let thread = std::thread::spawn(move || {
            for connection in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
                let Ok(connection) = connection else { continue };
                let kept = Arc::clone(&kept);
                std::thread::spawn(move || {
                    let head = head_of(connection);
                    kept.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(head);
                });
            }
        });
        Self { addr, taken, heads, stop, thread: Some(thread) }
    }
}

impl Drop for Fence {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // The accept that waits takes this connection and sees the stop.
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The `PATH` entries of the host that hold neither Node nor Electron.
pub fn path_without_node() -> OsString {
    let holds = |dir: &Path| ["node", "node.exe", "nodejs", "electron", "electron.exe"].iter().any(|name| dir.join(name).exists());
    let kept: Vec<PathBuf> =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).filter(|dir| !dir.as_os_str().is_empty() && !holds(dir)).collect();
    std::env::join_paths(kept).unwrap()
}

impl Sandbox {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        for folder in ["home/AppData/Roaming", "home/AppData/Local", "host-data", "tmp", "work"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        // First-run setup done: the terminal interface opens its setup wizard over the prompt otherwise.
        let config = serde_json::json!({ "agent": { "onboarding": {
            "completed": true,
            "version": 1,
            "completedAt": "2026-01-01T00:00:00.000Z",
            "starterGuide": { "closed": true, "welcomed": true, "visited": [] }
        } } });
        std::fs::write(dir.path().join("host-data/mixdog-config.json"), config.to_string()).unwrap();
        Self { dir, fence: Fence::start() }
    }

    /// How many connections of the run went past the stand-in, to the fence.
    pub fn fenced(&self) -> usize {
        self.fence.taken.load(Ordering::SeqCst)
    }

    /// What those connections asked for, each the request's first line and its `User-Agent`, as far as read so far.
    pub fn fenced_requests(&self) -> Vec<String> {
        self.fence.heads.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// The working folder of the run.
    pub fn work(&self) -> PathBuf {
        self.dir.path().join("work")
    }

    /// The environment of a run (the command is given nothing else): the sandbox's home and data, a fake key, UTC, the fence as
    /// every proxy (the core's default proxy setting takes them, loopback hosts excepted), the host's `SystemRoot` (Windows) and a
    /// `PATH` that names no Node or Electron.
    ///
    /// The ACP agents are off: a daemon checks the CLI of each built-in agent it finds, on `PATH` or where its installer puts it, by
    /// running it (`--version`, the quota report), and a host's `agy` answers that by calling Google's servers. The daemon has no
    /// memory runtime: its search copy of a turn opens the memory database, which on a fresh data folder first downloads the
    /// PostgreSQL runtime from the GitHub release (`MIXDOG_FEATURE_MEMORY=0` does not stop that).
    pub fn env(&self) -> Vec<(OsString, OsString)> {
        let root = self.dir.path();
        let at = |sub: &str| root.join(sub).into_os_string();
        let fence: OsString = format!("http://{}", self.fence.addr).into();
        let mut env: Vec<(OsString, OsString)> = vec![
            ("PATH".into(), path_without_node()),
            ("HOME".into(), at("home")),
            ("USERPROFILE".into(), at("home")),
            ("APPDATA".into(), at("home/AppData/Roaming")),
            ("LOCALAPPDATA".into(), at("home/AppData/Local")),
            ("MIXDOG_DATA_DIR".into(), at("host-data")),
            ("TEMP".into(), at("tmp")),
            ("TMP".into(), at("tmp")),
            ("TMPDIR".into(), at("tmp")),
            ("TZ".into(), "UTC".into()),
            ("ANTHROPIC_API_KEY".into(), "sk-fake".into()),
            ("HTTPS_PROXY".into(), fence.clone()),
            ("HTTP_PROXY".into(), fence.clone()),
            ("ALL_PROXY".into(), fence),
            ("NO_PROXY".into(), "127.0.0.1,localhost".into()),
            ("MIXDOG_SKIP_USER_DATA_BACKUP".into(), "1".into()),
            ("MIXDOG_DISABLE_TOOL_PREWARM".into(), "1".into()),
            ("MIXDOG_FEATURE_ACP_AGENTS".into(), "0".into()),
            ("MIXDOG_DAEMON_SKIP_MEMORY".into(), "1".into()),
        ];
        for name in ["SystemRoot", "MIXDOGD_BIN"] {
            if let Some(value) = std::env::var_os(name) {
                env.push((name.into(), value));
            }
        }
        env
    }
}
