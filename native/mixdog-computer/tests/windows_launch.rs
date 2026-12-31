//! What `launch` opens outlives the helper and Mixdog, through the resident-helper protocol inside jobs like the core's.
//! The opened program is a copy of this test binary marked as a GUI program, so the system gives it no console window, and it
//! creates none.
#![cfg(windows)]

use serde_json::{Value, json};
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsHandle, AsRawHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::{Mutex, mpsc};
use std::time::Duration;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, IsProcessInJob, JOB_OBJECT_LIMIT, JOB_OBJECT_LIMIT_BREAKAWAY_OK, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject, TerminateJobObject,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessW, EXTENDED_STARTUPINFO_PRESENT, INFINITE, InitializeProcThreadAttributeList, LPPROC_THREAD_ATTRIBUTE_LIST, OpenProcess,
    PROC_THREAD_ATTRIBUTE_PARENT_PROCESS, PROCESS_ACCESS_RIGHTS, PROCESS_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    PROCESS_TERMINATE, STARTUPINFOEXW, TerminateProcess, UpdateProcThreadAttribute, WaitForSingleObject,
};
use windows::core::{BOOL, PCWSTR, PWSTR};

/// Names the folder an opened copy records its start in.
const RECORD: &str = "MIXDOG_TEST_LAUNCH_RECORD";
/// The test process, whose end is the copy's.
const TEST_PID: &str = "MIXDOG_TEST_LAUNCH_PID";
/// Set for the helper as the core sets it.
const HELPER_ONLY: &str = "MIXDOG_COMPUTER_INPUT_MARKER";

const KILL: JOB_OBJECT_LIMIT = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
/// How long an event that has to come may take on a loaded machine.
const WITHIN_MS: u32 = 60_000;

/// The body of a copy, told by its name: records its pid, then lives as long as the test, or ends at once as `brief`.
fn opened() {
    let program = std::env::current_exe().unwrap();
    let name = program.file_stem().unwrap();
    if name != "opened" && name != "brief" {
        return;
    }
    // Started without arguments, the harness runs every test of this file at once: the first here acts, and ends them all.
    static ACTING: Mutex<()> = Mutex::new(());
    let _acting = ACTING.lock().unwrap();
    if let Some(folder) = std::env::var_os(RECORD).map(PathBuf::from) {
        let helper_only = std::env::var(HELPER_ONLY).is_ok();
        let written = folder.join(format!("{}.tmp", std::process::id()));
        std::fs::write(&written, json!({ "pid": std::process::id(), "helper_only": helper_only }).to_string()).unwrap();
        std::fs::rename(&written, folder.join(format!("{}.started", std::process::id()))).unwrap();
    }
    // The harness takes both arguments as test names, and the first is one that comes here.
    let test = std::env::args().nth(2).or_else(|| std::env::var(TEST_PID).ok()).and_then(|pid| pid.parse().ok());
    if let Some(test) = test.filter(|_| name == "opened").and_then(|test| Held::open(test, PROCESS_SYNCHRONIZE.0)) {
        unsafe { WaitForSingleObject(test.0, INFINITE) };
    }
    std::process::exit(0);
}

struct Held(HANDLE);

impl Held {
    fn open(pid: u32, access: u32) -> Option<Held> {
        unsafe { OpenProcess(PROCESS_ACCESS_RIGHTS(access), false, pid) }.ok().map(Held)
    }

    fn ended_within(&self, milliseconds: u32) -> bool {
        unsafe { WaitForSingleObject(self.0, milliseconds) == WAIT_OBJECT_0 }
    }

    fn in_job(&self, job: &Held) -> bool {
        let mut member = BOOL(0);
        unsafe { IsProcessInJob(self.0, Some(job.0), &mut member) }.unwrap();
        member.as_bool()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A process of this test's making, ended with it.
struct Fixture(Held);

impl Fixture {
    fn open(pid: u32) -> Fixture {
        Fixture(Held::open(pid, (PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE | PROCESS_TERMINATE).0).unwrap_or_else(|| panic!("no process {pid}")))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = unsafe { TerminateProcess(self.0.0, 1) };
        // Its program file cannot be removed before its end.
        self.0.ended_within(WITHIN_MS);
    }
}

fn job(limits: JOB_OBJECT_LIMIT) -> Held {
    let job = Held(unsafe { CreateJobObjectW(None, PCWSTR::null()) }.unwrap());
    let mut information = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    information.BasicLimitInformation.LimitFlags = limits;
    let size = std::mem::size_of_val(&information) as u32;
    unsafe { SetInformationJobObject(job.0, JobObjectExtendedLimitInformation, &information as *const _ as *const _, size) }.unwrap();
    job
}

/// A folder with a GUI copy of this binary, removed at the end.
struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Folder {
        let folder = std::env::temp_dir().join(format!("mixdog-launch-{name}-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        Folder(folder)
    }

    fn program(&self, name: &str) -> PathBuf {
        let mut image = std::fs::read(std::env::current_exe().unwrap()).unwrap();
        // The PE header's offset is at 0x3C; the subsystem is 92 bytes into it, and 2 is a GUI program.
        let subsystem = u32::from_le_bytes(image[0x3C..0x40].try_into().unwrap()) as usize + 92;
        assert_eq!(image[subsystem..subsystem + 2], [3, 0], "this test binary is a console program");
        image[subsystem] = 2;
        let program = self.0.join(name);
        std::fs::write(&program, image).unwrap();
        program
    }

    /// What the opened copies recorded.
    fn started(&self) -> Vec<Value> {
        let entries = std::fs::read_dir(&self.0).unwrap().map(|entry| entry.unwrap().path());
        entries
            .filter(|path| path.extension() == Some(OsStr::new("started")))
            .map(|path| serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap())
            .collect()
    }

    fn await_started(&self, pid: u32) -> Value {
        let since = std::time::Instant::now();
        loop {
            if let Some(record) = self.started().into_iter().find(|record| record["pid"] == json!(pid)) {
                return record;
            }
            assert!(since.elapsed().as_millis() < WITHIN_MS as u128, "the opened program {pid} did not run");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct Helper {
    child: Child,
    stdout: BufReader<ChildStdout>,
}

impl Helper {
    /// The resident helper in `jobs`, the outermost first, before it reads its first request.
    fn start(folder: &Folder, jobs: &[&Held]) -> Helper {
        let mut child = Command::new(env!("CARGO_BIN_EXE_mixdog-computer"))
            .env(HELPER_ONLY, "4243")
            .env(RECORD, &folder.0)
            .env(TEST_PID, std::process::id().to_string())
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        for job in jobs {
            unsafe { AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle())) }.unwrap();
        }
        let stdout = BufReader::new(child.stdout.take().unwrap());
        Helper { child, stdout }
    }

    fn launch(&mut self, target: &str) -> Value {
        let request = json!({ "id": 1, "action": "launch", "app": target });
        writeln!(self.child.stdin.as_mut().unwrap(), "{request}").unwrap();
        loop {
            let mut line = String::new();
            assert!(self.stdout.read_line(&mut line).unwrap() > 0, "the helper ended");
            if let Some(body) = line.strip_prefix("@@MIXCU@@") {
                return serde_json::from_str(body.trim()).unwrap();
            }
        }
    }
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Runs this binary's `program` with `arguments` as an ordinary child of `parent`, which puts it in the parent's jobs.
fn child_of(parent: HANDLE, program: &Path, arguments: &str) -> Fixture {
    let program: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
    let mut line: Vec<u16> = format!("test {arguments}\0").encode_utf16().collect();
    let line = Some(PWSTR(line.as_mut_ptr()));
    let (mut size, mut created) = (0, PROCESS_INFORMATION::default());
    unsafe {
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut size);
        let mut storage = vec![0usize; size.div_ceil(8)];
        let mut startup = STARTUPINFOEXW { lpAttributeList: LPPROC_THREAD_ATTRIBUTE_LIST(storage.as_mut_ptr().cast()), ..Default::default() };
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        InitializeProcThreadAttributeList(Some(startup.lpAttributeList), 1, None, &mut size).unwrap();
        let size = std::mem::size_of::<HANDLE>();
        let attribute = PROC_THREAD_ATTRIBUTE_PARENT_PROCESS as usize;
        UpdateProcThreadAttribute(startup.lpAttributeList, 0, attribute, Some(&parent as *const _ as *const _), size, None, None).unwrap();
        let flags = CREATE_NO_WINDOW | EXTENDED_STARTUPINFO_PRESENT;
        let startup = &startup.StartupInfo;
        CreateProcessW(PCWSTR(program.as_ptr()), line, None, None, false, flags, None, PCWSTR::null(), startup, &mut created).unwrap();
        let _ = CloseHandle(created.hThread);
    }
    Fixture(Held(created.hProcess))
}

/// Each running process with its parent's pid.
fn parents() -> Vec<(u32, u32)> {
    let mut found = Vec::new();
    let mut entry = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
    unsafe {
        let snapshot = Held(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).unwrap());
        let mut more = Process32FirstW(snapshot.0, &mut entry).is_ok();
        while more {
            found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(snapshot.0, &mut entry).is_ok();
        }
    }
    found
}

#[test]
fn an_opened_program_outlives_the_helper_and_mixdog() {
    opened();
    let folder = Folder::new("outlives");
    let program = folder.program("opened.exe");
    let mixdog = job(KILL | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
    let contained = job(KILL | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
    let mut helper = Helper::start(&folder, &[&mixdog, &contained]);
    let answer = helper.launch(program.to_str().unwrap());
    let result = &answer["result"];
    assert_eq!((&answer["ok"], &result["path"], &result["app_hint"]), (&json!(true), &json!("windows_shell"), &json!("opened")), "{answer}");
    let pid = result["pid"].as_u64().unwrap() as u32;
    let opened = Fixture::open(pid);
    assert_eq!(folder.await_started(pid)["helper_only"], json!(false), "the opened program sees the helper's own variables");

    let ordinary = child_of(HANDLE(helper.child.as_raw_handle()), &program, &format!("an_opened_program {}", std::process::id()));
    assert!(ordinary.0.in_job(&contained) && ordinary.0.in_job(&mixdog));
    assert!(!opened.0.in_job(&contained) && !opened.0.in_job(&mixdog));
    // A forced tree kill follows the live parent links down from Mixdog.
    let processes = parents();
    let parent = processes.iter().find(|(id, _)| *id == pid).unwrap().1;
    assert!(!processes.iter().any(|(id, _)| *id == parent), "the opened program still hangs off {parent}");

    unsafe { TerminateJobObject(contained.0, 137) }.unwrap();
    assert!(ordinary.0.ended_within(WITHIN_MS), "an ordinary child ends with the helper");
    let mut output = ChildStdout::from(helper.stdout.get_ref().as_handle().try_clone_to_owned().unwrap());
    let (ended, end) = mpsc::channel();
    std::thread::spawn(move || ended.send(output.read_to_end(&mut Vec::new()).is_ok()));
    assert_eq!(end.recv_timeout(Duration::from_millis(WITHIN_MS.into())), Ok(true), "a process still holds the helper's output");
    drop(mixdog);
    assert!(!opened.0.ended_within(0), "the opened program was ended with Mixdog");
}

#[test]
fn a_program_that_ends_at_once_still_answers_its_pid_and_a_missing_one_its_category() {
    opened();
    let folder = Folder::new("brief");
    let program = folder.program("brief.exe");
    let mixdog = job(KILL | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
    let mut helper = Helper::start(&folder, &[&mixdog]);
    let pid = helper.launch(program.to_str().unwrap())["result"]["pid"].as_u64().unwrap();
    folder.await_started(pid as u32);
    if let Some(brief) = Held::open(pid as u32, PROCESS_SYNCHRONIZE.0) {
        assert!(brief.ended_within(WITHIN_MS));
    }
    let missing = helper.launch(folder.0.join("missing.exe").to_str().unwrap());
    assert!(missing["error"].to_string().contains("launch failed [target_not_found/2]"), "{missing}");
}

/// The helper is gone, its request cancelled, when the one-shot reads the target.
#[test]
fn a_target_whose_helper_is_gone_is_not_opened() {
    opened();
    let folder = Folder::new("cancelled");
    let program = folder.program("opened.exe");
    for sent in [format!("{}\n", json!(program)), String::new()] {
        let (target, mut helper) = std::io::pipe().unwrap();
        helper.write_all(sent.as_bytes()).unwrap();
        drop(helper);
        let output = Command::new(env!("CARGO_BIN_EXE_mixdog-computer"))
            .arg("--shell-launch")
            .env(RECORD, &folder.0)
            .env(TEST_PID, std::process::id().to_string())
            .creation_flags(CREATE_NO_WINDOW.0)
            .stdin(target)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "ready");
    }
    assert_eq!(folder.started(), Vec::<Value>::new());
}
