//! Stand-ins for processes a test needs alive, the `postmaster.pid` that names them, and a server that answers as a postmaster does.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]

use std::path::Path;

/// A process that stays alive and answers nothing, whose image is named `image_name` (a name tells nothing of a postmaster: a test names one
/// `postgres` to show that). It is ended when this guard goes, whatever the test did.
pub struct Fake(std::process::Child);

impl Fake {
    pub fn new(dir: &Path, image_name: &str) -> Self {
        Self::working_in(dir, image_name, None)
    }

    /// A stand-in for the postmaster of the cluster `data`: it works in its data directory, as a postmaster does once it has changed into it.
    pub fn postmaster(dir: &Path, data: &Path) -> Self {
        Self::working_in(dir, "postgres", Some(data))
    }

    fn working_in(dir: &Path, image_name: &str, folder: Option<&Path>) -> Self {
        let (source, name, args): (&str, String, &[&str]) = if cfg!(windows) {
            (r"C:\Windows\System32\PING.EXE", format!("{image_name}.exe"), &["-n", "60", "127.0.0.1"])
        } else {
            ("/bin/sleep", image_name.to_owned(), &["60"])
        };
        let image = dir.join(name);
        std::fs::copy(source, &image).expect("copy an image");
        let mut command = std::process::Command::new(image);
        command.args(args).stdout(std::process::Stdio::null());
        if let Some(folder) = folder {
            command.current_dir(folder);
        }
        Self(command.spawn().expect("spawn"))
    }

    pub fn id(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A process id that was alive a moment ago and is not any more.
pub fn dead_pid(dir: &Path) -> u32 {
    let gone = Fake::new(dir, "postgres");
    gone.id()
}

/// Now, in the whole seconds since the epoch PostgreSQL records a postmaster's start in (`postmaster.pid`'s third line).
pub fn now_seconds() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

/// `postmaster.pid` naming `pid` as its writer, which recorded its start now: a process already running is its writer.
pub fn pid_file(dir: &Path, pid: u32, port: u16) {
    pid_file_started(dir, pid, now_seconds(), port);
}

/// `postmaster.pid` naming `pid` as its writer, which recorded its start at `started` (Unix seconds).
pub fn pid_file_started(dir: &Path, pid: u32, started: u64, port: u16) {
    std::fs::write(dir.join("postmaster.pid"), format!("{pid}\n{}\n{started}\n{port}\n", dir.display())).unwrap();
}

/// A data directory's path as PostgreSQL names it (`data_directory`): forward slashes on Windows too.
pub fn as_postgres_names(dir: &Path) -> Vec<u8> {
    dir.to_str().unwrap().replace('\\', "/").into_bytes()
}

/// Just enough of PostgreSQL's protocol for a session that asks its server's data directory: the startup is trusted, and every statement
/// answers one text row, the data directory `named` holds when it runs.
pub async fn serve_data_directory(listener: tokio::net::TcpListener, named: std::sync::Arc<std::sync::Mutex<Vec<u8>>>) {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    fn message(kind: u8, body: &[u8]) -> Vec<u8> {
        [[kind].as_slice(), u32::try_from(body.len() + 4).unwrap().to_be_bytes().as_slice(), body].concat()
    }
    async fn session(mut socket: tokio::net::TcpStream, named: std::sync::Arc<std::sync::Mutex<Vec<u8>>>) -> std::io::Result<()> {
        let len = socket.read_u32().await?;
        let mut startup = vec![0_u8; usize::try_from(len).unwrap() - 4];
        socket.read_exact(&mut startup).await?;
        socket.write_all(&[message(b'R', &0_u32.to_be_bytes()), message(b'Z', b"I")].concat()).await?;
        loop {
            let kind = socket.read_u8().await?;
            let len = socket.read_u32().await?;
            let mut body = vec![0_u8; usize::try_from(len).unwrap() - 4];
            socket.read_exact(&mut body).await?;
            let reply = match kind {
                b'P' => message(b'1', b""),
                b'D' => {
                    // One column of type `text` (oid 25), of variable size, without a modifier, in text format.
                    let field = [
                        b"current_setting\0".as_slice(),
                        0_u32.to_be_bytes().as_slice(),
                        0_u16.to_be_bytes().as_slice(),
                        25_u32.to_be_bytes().as_slice(),
                        (-1_i16).to_be_bytes().as_slice(),
                        (-1_i32).to_be_bytes().as_slice(),
                        0_u16.to_be_bytes().as_slice(),
                    ]
                    .concat();
                    [message(b't', &0_u16.to_be_bytes()), message(b'T', &[1_u16.to_be_bytes().as_slice(), field.as_slice()].concat())].concat()
                }
                b'B' => message(b'2', b""),
                b'E' => {
                    let value = named.lock().unwrap().clone();
                    let row = [1_u16.to_be_bytes().as_slice(), u32::try_from(value.len()).unwrap().to_be_bytes().as_slice(), value.as_slice()].concat();
                    [message(b'D', &row), message(b'C', b"SELECT 1\0")].concat()
                }
                b'C' => message(b'3', b""),
                b'S' => message(b'Z', b"I"),
                b'X' => return Ok(()),
                _ => Vec::new(),
            };
            socket.write_all(&reply).await?;
        }
    }
    while let Ok((socket, _)) = listener.accept().await {
        tokio::spawn(session(socket, named.clone()));
    }
}

/// Whether the process `pid` runs below normal priority (Node's `PRIORITY_BELOW_NORMAL`: the Windows class, nice 10 elsewhere).
pub fn below_normal(pid: u32) -> bool {
    query_below_normal(pid)
}

/// What the OS says the priority of `pid` and of this process is, for a failure message.
pub fn priority_report(pid: u32) -> String {
    format!("process {pid}: {}; this test process {}: {}", describe(pid), std::process::id(), describe(std::process::id()))
}

#[cfg(windows)]
fn describe(pid: u32) -> String {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is opened, queried and closed here.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return "cannot be opened".to_owned();
        }
        let (class, mut exit) = (GetPriorityClass(process), 0u32);
        GetExitCodeProcess(process, &mut exit);
        CloseHandle(process);
        format!(
            "priority class {class:#x} (below normal is {:#x}), exit code {exit} (259 = still running)",
            windows_sys::Win32::System::Threading::BELOW_NORMAL_PRIORITY_CLASS
        )
    }
}

#[cfg(unix)]
fn describe(pid: u32) -> String {
    // SAFETY: a plain query of a process's nice value.
    format!("nice {}", unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) })
}

#[cfg(windows)]
fn query_below_normal(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, GetPriorityClass, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is opened, queried and closed here.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        assert!(!process.is_null(), "the process is open to query");
        let class = GetPriorityClass(process);
        CloseHandle(process);
        class == BELOW_NORMAL_PRIORITY_CLASS
    }
}

#[cfg(unix)]
fn query_below_normal(pid: u32) -> bool {
    // SAFETY: a plain query of another process's nice value.
    unsafe { libc::getpriority(libc::PRIO_PROCESS, pid as libc::id_t) == 10 }
}

/// Ends a stand-in process spawned by a test once its assertion has run.
pub fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
        // SAFETY: opens the stand-in child, terminates it, and closes the handle.
        unsafe {
            let process = OpenProcess(PROCESS_TERMINATE, 0, pid);
            if !process.is_null() {
                TerminateProcess(process, 1);
                CloseHandle(process);
            }
        }
    }
    #[cfg(unix)]
    {
        // SAFETY: signals the stand-in child spawned by this test.
        unsafe {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}
