//! Which listeners of this PC are Mixdog's own, so that no phone is shown one as a localhost page (docs/remote-web-page.md §4). The
//! rule names the process at the far end of the connection, never its parents: a dev server started from a Mixdog terminal is not
//! Mixdog's.

use std::net::SocketAddr;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_launch::process::Holders;
use mixdog_launch::process::OsProcessTable;
use mixdog_launch::process::ProcessInfo;
use mixdog_launch::process::ProcessTable;
use mixdog_launch::process::holders;
use mixdog_remote::web_page::PageGuard;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use tokio_util::sync::CancellationToken;

use crate::compose::JsRuntime;
use crate::server_ensure::ProcessImage;

/// How long a server may leave a connection unaccepted where its owner cannot be told before (macOS): `START_LIMIT` of the
/// contract, when the phone gives up.
const ACCEPT_LIMIT: Duration = Duration::from_secs(10);
/// How soon an accepted connection is noticed.
const ACCEPT_LOOK: Duration = Duration::from_millis(10);

struct OwnPrograms {
    /// The install's folders, and those the daemon's servers are installed in: the memory database, the local model, the voice.
    folders: Vec<PathBuf>,
    /// The render browser is the user's Chrome or Edge; its profiles are the daemon's, and its command line names one.
    render_profiles: PathBuf,
}

impl OwnPrograms {
    /// The folders as the system names a running program's. One that cannot be resolved stays as it is.
    #[allow(clippy::disallowed_methods, reason = "runs in the guard's lane job")]
    fn find(program: &Path, app: Option<&Path>, data_dir: &Path) -> Self {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_owned());
        let folder = |program: &Path| real(program).parent().map(Path::to_owned);
        // On macOS the app's helpers lie beside the folder of its program, in the same `Contents`.
        let app = app.and_then(folder).map(|folder| match folder.parent() {
            Some(contents) if cfg!(target_os = "macos") => contents.to_owned(),
            _ => folder,
        });
        let data = real(data_dir);
        let servers = [data.join("runtime"), data.join("local-provider").join("runtime"), data.join("voice-runtime")];
        Self { folders: folder(program).into_iter().chain(app).chain(servers).collect(), render_profiles: data_dir.join("render-browser") }
    }

    /// Whether `process` is Mixdog's, or cannot be told from it.
    #[allow(clippy::disallowed_methods, reason = "runs in the guard's lane job")]
    fn owns(&self, process: &ProcessInfo) -> bool {
        let pid = process.identity.pid;
        let Some(image) = &process.image else { return true };
        // A program replaced while it runs is no longer at its path.
        let image = ProcessImage { pid, image: std::fs::canonicalize(image).unwrap_or_else(|_| image.clone()) };
        let renders = process.command_line.as_ref().is_some_and(|line| line.contains(&*self.render_profiles.to_string_lossy()));
        pid == std::process::id() || renders || self.folders.iter().any(|folder| image.within(folder))
    }
}

pub struct Guard {
    program: PathBuf,
    app: Option<PathBuf>,
    data_dir: PathBuf,
    lane: InteractiveIo,
    own: Arc<OnceLock<OwnPrograms>>,
    /// Who held the last connection looked at: a page asks for hundreds of one server.
    last: Arc<AtomicU32>,
}

impl Guard {
    pub fn new(js: &JsRuntime, data_dir: &Path, lane: InteractiveIo) -> Self {
        Self {
            program: js.core_program.clone(),
            app: js.electron.then(|| js.program.clone()),
            data_dir: data_dir.to_owned(),
            lane,
            own: Arc::default(),
            last: Arc::default(),
        }
    }
}

impl Guard {
    /// Whether the connection may be used; none while that depends on who accepts it.
    async fn look(&self, theirs: SocketAddr, ours: SocketAddr) -> Option<bool> {
        let (program, app, data_dir) = (self.program.clone(), self.app.clone(), self.data_dir.clone());
        let (own, last) = (self.own.clone(), self.last.clone());
        let look = move || -> std::io::Result<Option<bool>> {
            let own = own.get_or_init(|| OwnPrograms::find(&program, app.as_deref(), &data_dir));
            let likely = last.load(Ordering::Relaxed);
            let found = holders(theirs, ours, (likely != 0).then_some(likely))?;
            let (Holders::Known(pids) | Holders::Waiting(pids)) = &found;
            for pid in pids {
                match OsProcessTable.query(u64::from(*pid))? {
                    Some(process) if !own.owns(&process) => {}
                    _ => return Ok(Some(false)),
                }
            }
            last.store(pids.first().copied().unwrap_or(0), Ordering::Relaxed);
            Ok(match found {
                Holders::Known(pids) => Some(!pids.is_empty()),
                Holders::Waiting(_) => None,
            })
        };
        match self.lane.submit_wait(&CancellationToken::new(), move |_| look()).await {
            Ok(job) => job.await.ok().and_then(Result::ok).unwrap_or(Some(false)),
            Err(_) => Some(false),
        }
    }
}

#[async_trait]
impl PageGuard for Guard {
    async fn admits(&self, theirs: SocketAddr, ours: SocketAddr) -> bool {
        let told = async {
            loop {
                if let Some(admitted) = self.look(theirs, ours).await {
                    return admitted;
                }
                mixdog_rt::time::sleep(ACCEPT_LOOK).await;
            }
        };
        mixdog_rt::time::timeout(ACCEPT_LIMIT, told).await.unwrap_or(false)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "real listeners of real processes, on the test's thread")]
mod tests {
    use super::*;
    use mixdog_launch::process::ProcessIdentity;
    use std::io::BufRead;
    use std::net::TcpListener;
    use std::net::TcpStream;

    fn process(image: Option<&Path>, command_line: &str) -> ProcessInfo {
        ProcessInfo { identity: ProcessIdentity { pid: u32::MAX, start_ms: 1 }, image: image.map(Path::to_owned), command_line: Some(command_line.to_owned()) }
    }

    #[test]
    fn a_program_of_the_install_or_a_server_of_the_daemon_is_mixdogs_own_and_a_dev_server_is_not() {
        let root = tempfile::tempdir().unwrap();
        let place = |path: &str| {
            let file = root.path().join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, "").unwrap();
            file
        };
        let [core, app, helper] = if cfg!(target_os = "macos") {
            ["Contents/Resources/core/mixdogd", "Contents/MacOS/Mixdog", "Contents/Frameworks/Mixdog Helper.app/Contents/MacOS/Mixdog Helper"]
        } else {
            ["resources/core/mixdogd", "Mixdog", "helper"]
        }
        .map(|path| place(&format!("Mixdog.app/{path}")));
        // A running daemon's folder exists: only then is it resolved as a program's path is (macOS: /var is /private/var).
        let data = root.path().join("data");
        std::fs::create_dir(&data).unwrap();
        let own = OwnPrograms::find(&core, Some(&app), &data);
        for program in [&core, &app, &helper] {
            assert!(own.owns(&process(Some(program), "")), "{}", program.display());
        }
        for path in ["data/runtime/runtime-1/bin/postgres", "data/local-provider/runtime/b1/llama-server", "data/voice-runtime/w/server"] {
            assert!(own.owns(&process(Some(&place(path)), "")), "{path}");
        }
        for path in ["node/node", "Other.app/Contents/MacOS/server", "Mixdog.application/server", "data/scratch/s1/target/debug/server", "data/runtime2/server"]
        {
            assert!(!own.owns(&process(Some(&place(path)), "vite dev")), "{path}");
        }
        assert!(own.owns(&process(None, "vite dev")), "a program the system does not name");
        let chrome = place("chrome/chrome");
        let profile = format!("chrome --headless=new --user-data-dir={}", data.join("render-browser").join("p1").display());
        assert!(own.owns(&process(Some(&chrome), &profile)));
        assert!(!own.owns(&process(Some(&chrome), "chrome --user-data-dir=/home/me")));
        let bare = OwnPrograms::find(&core, None, &data);
        assert!(!bare.owns(&process(Some(&app), "")), "an interpreter that is no part of the install");
    }

    /// A server of another program, started from this process as a terminal of the daemon starts one, and its port.
    fn dev_server(address: &str) -> Option<(std::process::Child, u16)> {
        let script = "const s=require('net').createServer(()=>{});s.listen(0,process.argv[1],()=>console.log(s.address().port))";
        let mut command = std::process::Command::new("node");
        let mut child = command.args(["-e", script, address]).stdout(std::process::Stdio::piped()).spawn().ok()?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take()?).read_line(&mut line).ok()?;
        Some((child, line.trim().parse().ok()?))
    }

    /// Real connections in both families, asked before and after the server accepted them: this process's listener (the daemon's) is
    /// refused, a dev server this process started is admitted.
    #[tokio::test]
    async fn the_daemons_listener_is_refused_and_a_dev_server_it_started_is_admitted() {
        let root = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        // Its own program is told by its pid: the folder is another one.
        let core = root.path().join("core/program");
        let guard =
            Guard { program: core, app: None, data_dir: root.path().join("data"), lane: tokens.interactive_io, own: Arc::default(), last: Arc::default() };
        for address in ["127.0.0.1", "::1"] {
            let listener = TcpListener::bind((address, 0)).unwrap();
            let ours = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let ends = (ours.peer_addr().unwrap(), ours.local_addr().unwrap());
            assert!(!guard.admits(ends.0, ends.1).await, "{address}: waiting to be accepted");
            let _accepted = listener.accept().unwrap();
            assert!(!guard.admits(ends.0, ends.1).await, "{address}: accepted");
        }
        // Node listens on both families at once for `::`.
        for (listens, address) in [("127.0.0.1", "127.0.0.1"), ("::1", "::1"), ("::", "127.0.0.1"), ("::", "::1")] {
            let (mut child, port) = dev_server(listens).expect("node runs");
            let ours = TcpStream::connect((address, port)).unwrap();
            let admitted = guard.admits(ours.peer_addr().unwrap(), ours.local_addr().unwrap()).await;
            let again = guard.admits(ours.peer_addr().unwrap(), ours.local_addr().unwrap()).await;
            child.kill().unwrap();
            child.wait().unwrap();
            assert!(admitted && again, "{listens} by {address}");
        }
        let gone = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        assert!(!guard.admits(gone, "127.0.0.1:1".parse().unwrap()).await, "an owner that cannot be told");
    }
}
