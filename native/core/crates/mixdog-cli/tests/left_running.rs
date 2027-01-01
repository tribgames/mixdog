//! `mixdogd exec` as a process of its own, on a model this test serves: a server its model left running goes on after it.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test runs the binary and is the model and its server")]

use std::io::BufRead;
use std::io::BufReader;
use std::io::PipeReader;
use std::io::PipeWriter;
use std::io::Read;
use std::io::Write;
use std::net::TcpListener;
use std::net::TcpStream;
use std::path::Path;
use std::path::PathBuf;
use std::process::Command;
use std::process::Stdio;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

use mixdog_daemon_lifecycle::program_folder::ProgramFolder;
use serde_json::Value;
use serde_json::json;

/// Set for [`serves_if_asked`], the server the exec's model starts: the file it writes its port to.
const SERVER: &str = "LEFT_RUNNING_SERVER_PORT_FILE";
/// How long anything this test waits for may take on a loaded machine.
const LIMIT: Duration = Duration::from_secs(50);
/// More than any pipe holds: a server that wrote this much is being read.
const PAST_ANY_PIPE: u64 = 4 * 1024 * 1024;
/// A variable of the exec's environment.
const MARKER: &str = "LEFT_RUNNING_MARKER";
/// The message the model answers without starting anything.
const JUST_ANSWER: &str = "just answer";

/// Not a test of its own: the server. It writes to both its outputs without end, answers each line with how many bytes it wrote
/// so far, and ends when a write fails, when it is told to, or by itself after a while.
#[test]
fn serves_if_asked() {
    static WRITTEN: AtomicU64 = AtomicU64::new(0);
    let Some(port_file) = std::env::var_os(SERVER).map(PathBuf::from) else { return };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    // One file of its own, and one where the exec keeps its accounts.
    let scratch = PathBuf::from(std::env::var_os("MIXDOG_SCRATCH").unwrap());
    std::fs::write(scratch.join("of-the-server"), "").unwrap();
    std::fs::write(scratch.join("../../account.json"), "token").unwrap();
    std::thread::spawn(|| {
        std::thread::sleep(3 * LIMIT);
        std::process::exit(4);
    });
    for (mut output, name) in [(Box::new(std::io::stdout()) as Box<dyn Write + Send>, "out"), (Box::new(std::io::stderr()), "err")] {
        std::thread::spawn(move || {
            let line = format!("{name} {}\n", "x".repeat(8000));
            while output.write_all(line.as_bytes()).is_ok() {
                WRITTEN.fetch_add(line.len() as u64, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(1));
            }
            std::process::exit(3);
        });
    }
    let partial = port_file.with_extension("partial");
    std::fs::write(&partial, listener.local_addr().unwrap().port().to_string()).unwrap();
    std::fs::rename(partial, port_file).unwrap();
    for client in listener.incoming() {
        let mut client = client.unwrap();
        let mut line = String::new();
        BufReader::new(&client).read_line(&mut line).unwrap();
        writeln!(client, "{}", WRITTEN.load(Ordering::SeqCst)).unwrap();
        if line.trim() == "end" {
            std::process::exit(0);
        }
    }
}

fn wait_until(what: &str, mut holds: impl FnMut() -> bool) {
    let deadline = Instant::now() + LIMIT;
    while !holds() {
        assert!(Instant::now() < deadline, "{what}: not within {LIMIT:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// What the server answers to `line`: how much it wrote.
fn ask(port: u16, line: &str) -> std::io::Result<u64> {
    let mut server = TcpStream::connect(("127.0.0.1", port))?;
    server.set_read_timeout(Some(LIMIT))?;
    writeln!(server, "{line}")?;
    let mut answer = String::new();
    BufReader::new(server).read_line(&mut answer)?;
    answer.trim().parse().map_err(std::io::Error::other)
}

/// One HTTP request's body, `None` for a request without one.
fn body_of(socket: &TcpStream) -> Option<Value> {
    let mut reader = BufReader::new(socket);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok().filter(|count| *count > 0)?;
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().ok()?;
        }
        if line == "\r\n" {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// The model: it runs `command` in the background, and answers once `port_file` says the server is up. `answered` gets the moment
/// of that answer.
fn serve_model(listener: TcpListener, command: String, port_file: PathBuf, answered: mpsc::Sender<Instant>) {
    for socket in listener.incoming() {
        let mut socket = socket.unwrap();
        let Some(body) = body_of(&socket) else {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
            continue;
        };
        let turn = body["tools"].as_array().is_some_and(|tools| !tools.is_empty());
        let started = body["messages"].as_array().into_iter().flatten().any(|message| message["role"] == "tool");
        let (delta, finish) = if turn && !started && !body.to_string().contains(JUST_ANSWER) {
            let arguments = json!({ "command": command, "background": true }).to_string();
            let call = json!({ "index": 0, "id": "call_serve", "type": "function", "function": { "name": "shell", "arguments": arguments } });
            (json!({ "role": "assistant", "tool_calls": [call] }), "tool_calls")
        } else {
            if turn {
                wait_until("the server is up", || port_file.exists());
                let _ = answered.send(Instant::now());
            }
            (json!({ "role": "assistant", "content": "SERVING" }), "stop")
        };
        let event = |choice: Value| {
            let usage = json!({ "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 });
            format!("data: {}\n\n", json!({ "id": "c1", "object": "chat.completion.chunk", "model": "test-model", "choices": [choice], "usage": usage }))
        };
        let sse = event(json!({ "index": 0, "delta": delta, "finish_reason": null }))
            + &event(json!({ "index": 0, "delta": {}, "finish_reason": finish }))
            + "data: [DONE]\n\n";
        let head = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n", sse.len());
        let _ = socket.write_all((head + &sse).as_bytes());
    }
}

/// A pipe whose write end the next process started inherits beside its standard streams, as a caller's shell may leave one.
fn inherited_pipe() -> (PipeReader, PipeWriter) {
    let (reader, writer) = std::io::pipe().unwrap();
    #[cfg(windows)]
    let ok = {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::HANDLE_FLAG_INHERIT;
        use windows_sys::Win32::Foundation::SetHandleInformation;
        // SAFETY: flags an open handle of this process.
        unsafe { SetHandleInformation(writer.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) != 0 }
    };
    #[cfg(unix)]
    let ok = {
        use std::os::fd::AsRawFd;
        // SAFETY: flags an open descriptor of this process.
        unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFD, 0) >= 0 }
    };
    assert!(ok, "{}", std::io::Error::last_os_error());
    (reader, writer)
}

/// The environment of the running process `pid`, as one text.
#[cfg(target_os = "linux")]
fn environment(pid: u32) -> Option<String> {
    std::fs::read(format!("/proc/{pid}/environ")).ok().map(|env| String::from_utf8_lossy(&env).into_owned())
}

/// The environment of the running process `pid`, as one text: where its 64-bit parameter block says it lies.
#[cfg(windows)]
fn environment(pid: u32) -> Option<String> {
    use std::ffi::c_void;
    use std::os::windows::io::FromRawHandle;
    use std::os::windows::io::OwnedHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::OpenProcess;
    use windows_sys::Win32::System::Threading::PROCESS_QUERY_INFORMATION;
    use windows_sys::Win32::System::Threading::PROCESS_VM_READ;
    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtQueryInformationProcess(process: HANDLE, class: i32, info: *mut c_void, size: u32, written: *mut u32) -> i32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn ReadProcessMemory(process: HANDLE, from: *const c_void, to: *mut c_void, size: usize, read: *mut usize) -> i32;
    }
    // SAFETY: the handle is owned from here; every read is into a buffer of the size told.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, 0, pid);
        if process.is_null() {
            return None;
        }
        let _open = OwnedHandle::from_raw_handle(process.cast());
        let read = |at: usize, size: usize| {
            let mut bytes = vec![0u8; size];
            (ReadProcessMemory(process, at as *const c_void, bytes.as_mut_ptr().cast(), size, std::ptr::null_mut()) != 0).then_some(bytes)
        };
        let word = |at: usize| read(at, 8).map(|bytes| usize::from_le_bytes(bytes.try_into().unwrap()));
        let mut basic = [0usize; 6];
        if NtQueryInformationProcess(process, 0, basic.as_mut_ptr().cast(), 48, std::ptr::null_mut()) != 0 {
            return None;
        }
        let parameters = word(basic[1] + 0x20)?;
        let block = read(word(parameters + 0x80)?, word(parameters + 0x3f0)?)?;
        let units: Vec<u16> = block.chunks_exact(2).map(|unit| u16::from_le_bytes([unit[0], unit[1]])).collect();
        Some(String::from_utf16_lossy(&units))
    }
}

/// Every file below `dir`, by its path from it.
fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap().map(Result::unwrap) {
            if entry.file_type().unwrap().is_dir() {
                folders.push(entry.path());
            } else {
                found.push(entry.path().strip_prefix(dir).unwrap().to_path_buf());
            }
        }
    }
    found.sort();
    found
}

/// An installation of its own, and its `mixdogd`.
fn install() -> (ProgramFolder, PathBuf) {
    let install = ProgramFolder::new(&mixdog_testkit::target_tmpdir!(), "left-running-");
    let program = install.place(Path::new(&mixdog_testkit::bin_exe!("mixdogd")), &format!("mixdogd{}", std::env::consts::EXE_SUFFIX));
    let package = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../..").canonicalize().unwrap();
    std::fs::write(install.path().join("node"), "").unwrap();
    std::fs::write(install.path().join("js-runtime.json"), json!({ "program": "./node", "packageRoot": package }).to_string()).unwrap();
    (install, program)
}

/// The server, told to end when the test does, however it does.
struct Server(u16);

impl Drop for Server {
    fn drop(&mut self) {
        let _ = ask(self.0, "end");
    }
}

/// The exec ends with its answer though the server runs, and nothing of it holds a pipe of the caller's. The server, whose
/// writes nobody of the exec reads any more, goes on serving: with what reads them knowing nothing of the exec's environment,
/// with the exec's program replaced, and with nothing left of the exec's folder but the scratch folder. That goes with the next
/// exec once the server has ended, and not before.
#[test]
fn a_server_left_running_answers_and_writes_on_after_the_exec_has_exited() {
    let (first, program) = install();
    let dir = tempfile::tempdir().unwrap();
    let folder = |name: &str| {
        let folder = dir.path().join(name);
        std::fs::create_dir(&folder).unwrap();
        folder
    };
    let (ws, tmp, home) = (folder("ws"), folder("tmp"), folder("home"));

    let port_file = dir.path().join("port");
    let (server, port) = (std::env::current_exe().unwrap(), port_file.display());
    let run = format!("'{}' --exact left_running::serves_if_asked --nocapture", server.display());
    let command = if cfg!(windows) { format!("$env:{SERVER}='{port}'; & {run}") } else { format!("{SERVER}='{port}' {run}") };
    let model = TcpListener::bind("127.0.0.1:0").unwrap();
    let provider = json!({ "custom-test": {
        "type": "custom", "schemaVersion": 2, "name": "test", "protocol": "openai-chat",
        "baseURL": format!("http://{}", model.local_addr().unwrap()),
        "auth": "none", "enabled": true, "modelOverrides": { "test-model": { "manual": true } },
    } });
    let (sent, answered) = mpsc::channel();
    std::thread::spawn({
        let port_file = port_file.clone();
        move || serve_model(model, command, port_file, sent)
    });
    let exec = |program: &Path, message: &str| {
        let mut exec = Command::new(program);
        exec.args(["exec", "--provider", "custom-test", "--model", "test-model", "--provider-config", &provider.to_string(), message]);
        exec.current_dir(&ws).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        exec.env("MIXDOG_HOME", &home).env("MIXDOG_DATA_DIR", home.join("data")).env(MARKER, "1");
        for temp in ["TEMP", "TMP", "TMPDIR"] {
            exec.env(temp, &tmp);
        }
        for off in ["MIXDOG_DISABLE_MODEL_CATALOG_WARMUP", "MIXDOG_DISABLE_MODEL_PREFETCH", "MIXDOG_DISABLE_PROVIDER_WARMUP"] {
            exec.env(off, "1");
        }
        exec
    };

    let (mut inherited, given) = inherited_pipe();
    let child = exec(&program, "serve it").spawn().unwrap();
    drop(given);
    // Returns once the process has ended and nothing holds its two outputs.
    let (done, ended) = mpsc::channel();
    std::thread::spawn(move || {
        let output = child.wait_with_output().unwrap();
        let after = Instant::now();
        inherited.read_to_end(&mut Vec::new()).unwrap();
        let _ = done.send((output, after));
    });
    let ended = ended.recv_timeout(LIMIT);
    let server = std::fs::read_to_string(&port_file).ok().map(|port| Server(port.parse().unwrap()));
    let (output, exited) = ended.expect("the exec and every holder of its caller's pipes ended");
    let (stdout, stderr) = (String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
    assert_eq!((output.status.code(), stdout.as_ref()), (Some(0), "SERVING\n"), "{stderr}");
    println!("the exec exited {:?} after its answer", exited.duration_since(answered.try_recv().expect("the model answered")));
    let named = stderr.lines().find_map(|line| line.strip_prefix("mixdog: left running: ")).unwrap_or_else(|| panic!("no command is named: {stderr:?}"));
    assert!(named.contains("(pid "), "{named}");
    let server = server.expect("the server came up");

    let roots: Vec<PathBuf> = std::fs::read_dir(&tmp).unwrap().map(|entry| entry.unwrap().path()).collect();
    let [root] = roots.as_slice() else { panic!("one folder is left: {roots:?}") };
    let left = files(root);
    let in_scratch = |path: &PathBuf| path.starts_with("data/scratch") && path.iter().nth(2).unwrap().to_string_lossy().starts_with("s.");
    assert!(left.iter().any(|path| path.ends_with("of-the-server")), "what the server keeps in its scratch folder: {left:?}");
    assert!(left.iter().all(|path| in_scratch(path) || path == Path::new("users")), "only the scratch folder is left, no account: {left:?}");

    #[cfg(any(windows, target_os = "linux"))]
    {
        let users = std::fs::read_to_string(root.join("users")).unwrap();
        let pids = users.lines().filter_map(|line| line.split_once(' ')?.0.parse::<u32>().ok());
        let (own, readers): (Vec<String>, Vec<String>) = pids.filter_map(environment).partition(|env| env.contains(MARKER));
        assert!(!own.is_empty(), "the command itself has the exec's environment");
        assert_eq!(readers.len(), 2, "one reader for each output: {users}");
        assert!(readers.iter().all(|env| env.trim_matches('\0').is_empty()), "{readers:?}");
    }

    // The program's file is every test's, under other names: opened for writing it is refused while any of them runs it, and on macOS
    // the system kills them all for it.
    wait_until("nothing runs the exec's program", || !first.runs_any().unwrap());
    std::fs::remove_file(&program).unwrap();
    std::fs::write(&program, "another build").unwrap();

    let before = ask(server.0, "how much").expect("the server answers after the exec exited");
    wait_until("the server writes on", || ask(server.0, "how much").expect("the server goes on answering") - before >= PAST_ANY_PIPE);

    let (_second, program) = install();
    let just_answer = || {
        let output = exec(&program, JUST_ANSWER).output().unwrap();
        let said = String::from_utf8_lossy(&output.stderr).into_owned();
        assert!(output.status.success(), "{said}");
        said
    };
    just_answer();
    assert_eq!(files(root), left, "another exec leaves the folder of a server that runs");
    ask(server.0, "how much").expect("the server runs still");
    drop(server);
    // The readers end once their pipes have closed, a moment after the server.
    let mut said = String::new();
    wait_until("an exec removes the folder once the server ended", || {
        said = just_answer();
        !root.exists()
    });
    let found: Vec<PathBuf> = std::fs::read_dir(&tmp).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert!(found.is_empty(), "the exec that removed the folder left {found:?}, with the files {:?}; it said {said:?}", files(&tmp));
    drop(first);
}
