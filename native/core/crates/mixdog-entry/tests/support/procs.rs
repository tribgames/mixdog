//! The process table, for the tests that assert which programs a run started.
#![allow(dead_code, reason = "each test uses the part it needs")]
#![allow(clippy::disallowed_methods, reason = "the test reads the process table")]

/// A process of the table. `created` is its creation time on Windows (`None` when it cannot be read), and `None` elsewhere.
pub struct Proc {
    pub pid: u32,
    pub parent: u32,
    pub name: String,
    pub created: Option<u64>,
}

/// The creation time of the live process `pid`, or `None`.
#[cfg(windows)]
pub fn created(pid: u32) -> Option<u64> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_LIMITED_INFORMATION;
    // SAFETY: the handle is checked and closed; the times are written into locals.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
        let (mut start, mut end, mut kernel, mut user) = (zero, zero, zero, zero);
        let read = GetProcessTimes(process, &mut start, &mut end, &mut kernel, &mut user) != 0;
        CloseHandle(process);
        read.then(|| (u64::from(start.dwHighDateTime) << 32) | u64::from(start.dwLowDateTime))
    }
}

/// Every live process.
#[cfg(windows)]
pub fn all() -> Vec<Proc> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::CreateToolhelp32Snapshot;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::PROCESSENTRY32W;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32FirstW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::Process32NextW;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::TH32CS_SNAPPROCESS;
    let mut found = Vec::new();
    // SAFETY: the snapshot handle is checked and closed; the entry is sized as the API requires.
    unsafe {
        let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        assert!(snapshot != INVALID_HANDLE_VALUE, "a process snapshot");
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = u32::try_from(std::mem::size_of::<PROCESSENTRY32W>()).unwrap();
        let mut more = Process32FirstW(snapshot, &mut entry) != 0;
        while more {
            let end = entry.szExeFile.iter().position(|c| *c == 0).unwrap_or(entry.szExeFile.len());
            let (pid, parent) = (entry.th32ProcessID, entry.th32ParentProcessID);
            found.push(Proc { pid, parent, name: String::from_utf16_lossy(&entry.szExeFile[..end]), created: created(pid) });
            more = Process32NextW(snapshot, &mut entry) != 0;
        }
        CloseHandle(snapshot);
    }
    found
}

/// Every live process, from `/proc`.
#[cfg(unix)]
pub fn all() -> Vec<Proc> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir("/proc").into_iter().flatten().flatten() {
        let Some(pid) = entry.file_name().to_str().and_then(|name| name.parse::<u32>().ok()) else { continue };
        let Ok(stat) = std::fs::read_to_string(entry.path().join("stat")) else { continue };
        // `pid (name) state ppid ...`: the name may hold spaces and parentheses, so it is cut at the last `)`.
        let (Some(open), Some(close)) = (stat.find('('), stat.rfind(')')) else { continue };
        let parent = stat[close + 1..].split_whitespace().nth(1).and_then(|ppid| ppid.parse::<u32>().ok()).unwrap_or(0);
        found.push(Proc { pid, parent, name: stat[open + 1..close].to_owned(), created: None });
    }
    found
}

/// Whether the table's parent link from a process created at `parent` to one created at `child` is real. Windows keeps a dead
/// parent's id in its children and hands that id to new processes, so an older process, such as a Node of another job on the same
/// machine, can look like a newer one's child; a child is never created before its parent. POSIX reparents orphans.
fn follows(parent: Option<u64>, child: Option<u64>) -> bool {
    if cfg!(windows) { parent.zip(child).is_some_and(|(parent, child)| child >= parent) } else { true }
}

/// The processes below `root` (children, their children, ...), as (pid, image name). `root_created` is the root's creation time
/// read while it lived: a process holding its id with another creation time is not the root.
pub fn descendants(root: u32, root_created: Option<u64>) -> Vec<(u32, String)> {
    let table = all();
    if table.iter().any(|row| row.pid == root && row.created != root_created) {
        return Vec::new();
    }
    let mut below: Vec<(u32, String)> = Vec::new();
    let mut frontier = vec![(root, root_created)];
    while let Some((parent, parent_created)) = frontier.pop() {
        for row in &table {
            if row.parent == parent && row.pid != root && follows(parent_created, row.created) && !below.iter().any(|(seen, _)| *seen == row.pid) {
                below.push((row.pid, row.name.clone()));
                frontier.push((row.pid, row.created));
            }
        }
    }
    below
}

/// Whether an image name is Node or Electron.
pub fn is_node_or_electron(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    stem == "node" || stem == "nodejs" || stem.starts_with("electron")
}

/// A watcher that records, every 25 ms until it is stopped, each Node or Electron image among the descendants of a process.
pub struct Watch {
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    seen: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Watch {
    pub fn start(root: u32) -> Self {
        #[cfg(windows)]
        let root_created = Some(created(root).expect("the creation time of the watched process"));
        #[cfg(unix)]
        let root_created = None;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen: std::sync::Arc<std::sync::Mutex<Vec<String>>> = std::sync::Arc::default();
        let (flag, found) = (stop.clone(), seen.clone());
        let thread = std::thread::spawn(move || {
            while !flag.load(std::sync::atomic::Ordering::SeqCst) {
                for (_, name) in descendants(root, root_created) {
                    if is_node_or_electron(&name) {
                        found.lock().unwrap().push(name);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(25));
            }
        });
        Self { stop, seen, thread: Some(thread) }
    }

    /// Stops watching; the Node and Electron images that were seen.
    pub fn finish(mut self) -> Vec<String> {
        self.stop.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        let mut seen = std::mem::take(&mut *self.seen.lock().unwrap());
        seen.sort();
        seen.dedup();
        seen
    }
}
