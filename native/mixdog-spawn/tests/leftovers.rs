//! What a finished command left running goes on after a manager told to keep it ends, by its shutdown or by the death of its
//! process; a command that runs or was killed, and this program's own programs, end with it.
#![cfg(any(windows, target_os = "linux", target_os = "macos"))]

mod common;

use std::io::BufRead;
use std::io::Write;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;
use std::time::Instant;

use common::*;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_protocol::ProcessHandle;
use mixdog_spawn::LocalProcessManager;
use mixdog_spawn::ProcessConfig;
use mixdog_spawn::ShutdownOutcome;
use mixdog_spawn::survivors::ProcessSurvivors;

/// Set in the process of [`helper_role_leaves_processes_and_waits_to_be_killed`] and in its warden's.
const ROLE_VAR: &str = "MIXDOG_LEFTOVERS_ROLE";
const READY: &str = "LEFT ";
/// The folder of the process of [`writer_role`]; set in that of [`helper_role_leaves_writers_and_shuts_down`] too.
const WRITER_VAR: &str = "MIXDOG_LEFTOVERS_WRITER";

/// Ends the processes a test left, however the test ends.
#[derive(Default)]
struct Ends(Vec<u32>);

impl Drop for Ends {
    fn drop(&mut self) {
        for pid in self.0.iter().filter(|pid| pid_alive(**pid)) {
            let pid = pid.to_string();
            let (program, args) = if cfg!(windows) { ("taskkill", ["/F", "/PID", &pid]) } else { ("kill", ["-s", "KILL", &pid]) };
            let _ = std::process::Command::new(program).args(args).output();
        }
    }
}

/// The folder the test takes for this program's own, and a sleeper that runs from it: a copy. macOS kills a copy of a system
/// program as it starts, so there the folder is one of the system's that holds neither the shell nor `sleep`.
fn own_sleeper() -> (PathBuf, String) {
    if cfg!(target_os = "macos") {
        return ("/usr/bin".into(), "/usr/bin/tail -f /dev/null".to_owned());
    }
    let folder = scratch_dir("own");
    let (from, name) = if cfg!(windows) {
        (PathBuf::from(std::env::var("SystemRoot").unwrap()).join("System32\\PING.EXE"), "own-ping.exe")
    } else {
        (std::env::split_paths(&std::env::var_os("PATH").unwrap()).map(|dir| dir.join("sleep")).find(|path| path.is_file()).unwrap(), "sleep")
    };
    let program = folder.join(name);
    if !program.exists() {
        std::fs::copy(from, &program).unwrap();
    }
    let run = if cfg!(windows) { program.display().to_string() } else { format!("'{}' 90", program.display()) };
    (folder, run)
}

/// Starts each of `programs`, on Windows a `ping` and elsewhere a command line, as a long sleeper, prints their pids as `CHILD=<pid>`, then runs `then`.
fn starting(programs: &[&str], then: &str) -> CommandSpec {
    let mut script = String::new();
    for program in programs {
        script += &if cfg!(windows) {
            format!("$p = Start-Process '{program}' -ArgumentList '-n','90','127.0.0.1' -PassThru -WindowStyle Hidden; Write-Output \"CHILD=$($p.Id)\"; ")
        } else {
            format!("{program} >/dev/null 2>&1 & echo CHILD=$!; ")
        };
    }
    CommandSpec::Shell { script: script + then, shell: cfg!(windows).then(|| "powershell".to_owned()) }
}

const SLEEPER: &str = if cfg!(windows) { "ping" } else { "sleep 90" };
const RUNS_ON: &str = if cfg!(windows) { "Start-Sleep 90" } else { "sleep 90; :" };

fn of_tool(handle: &ProcessHandle, command: CommandSpec) -> SpawnRequest {
    let owner = ProcessOwner::Tool { thread_id: "t".into(), tool_call_id: handle.0.as_str().into() };
    SpawnRequest { owner, ..request(handle, command) }
}

/// The pids `handle`'s command printed, once there are `count`.
async fn children(m: &LocalProcessManager, handle: &ProcessHandle, count: usize) -> Vec<u32> {
    let mut events = m.subscribe(handle, Some(0)).unwrap();
    let mut out = Vec::new();
    loop {
        let printed: Vec<u32> =
            text(&out).split_inclusive('\n').filter(|line| line.ends_with('\n')).filter_map(|line| line.trim().strip_prefix("CHILD=")?.parse().ok()).collect();
        if printed.len() == count {
            return printed;
        }
        match mixdog_rt::time::timeout(WAIT, events.next()).await.expect("the command prints its children").expect("the feed is open") {
            ProcessEvent::Output { bytes, .. } => out.extend(bytes),
            ProcessEvent::Exited { .. } => panic!("the command ended before it printed its children: {}", text(&out)),
        }
    }
}

struct Left {
    /// Go on: of a command that ended with 0, one that ended with 3, and one that also left an own program.
    kept: Vec<u32>,
    /// End: an own program, one an unfinished command started, one of a killed command, and one of no tool's command.
    ended: Vec<u32>,
}

async fn leave_all(m: &LocalProcessManager, own: &str) -> Left {
    let mut left = Left { kept: Vec::new(), ended: Vec::new() };
    let run = async |name: &str, programs: &[&str], then: &str, tool: bool| {
        let h = handle(name);
        let command = starting(programs, then);
        m.spawn(if tool { of_tool(&h, command) } else { request(&h, command) }).await.unwrap();
        (children(m, &h, programs.len()).await, h)
    };
    for (name, then, code) in [("left-ended", "exit 0", 0), ("left-failed", "exit 3", 3)] {
        let (pids, h) = run(name, &[SLEEPER], then, true).await;
        let (_, exit) = mixdog_rt::time::timeout(WAIT, collect(m, &h)).await.unwrap();
        assert_eq!((exit.status, exit.killed), (ExitStatus::Code(code), None));
        left.kept.extend(pids);
    }
    let (pids, h) = run("left-own", &[SLEEPER, own], "exit 0", true).await;
    mixdog_rt::time::timeout(WAIT, collect(m, &h)).await.unwrap();
    assert_eq!(alive(&pids), [true; 2], "the own program was left running");
    left.kept.push(pids[0]);
    left.ended.push(pids[1]);
    let (pids, h) = run("left-internal", &[SLEEPER], "exit 0", false).await;
    mixdog_rt::time::timeout(WAIT, collect(m, &h)).await.unwrap();
    left.ended.extend(pids);
    left.ended.extend(run("left-running", &[SLEEPER], RUNS_ON, true).await.0);
    left
}

fn all_end(pids: &[u32]) -> bool {
    let until = Instant::now() + Duration::from_secs(20);
    while pids.iter().any(|pid| pid_alive(*pid)) {
        if Instant::now() > until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

fn alive(pids: &[u32]) -> Vec<bool> {
    pids.iter().map(|pid| pid_alive(*pid)).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_keeps_what_finished_commands_left_and_ends_the_rest() {
    let (folder, own) = own_sleeper();
    let m = manager();
    m.keep_leftovers(vec![folder]);
    let left = leave_all(&m, &own).await;
    let _ends = Ends([&left.kept[..], &left.ended[..]].concat());

    // While the manager lives, what is left is listed and a cancel ends it.
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("left-cancelled");
    m.spawn(of_tool(&h, starting(&[SLEEPER], "exit 0"))).await.unwrap();
    let cancelled = children(&m, &h, 1).await;
    mixdog_rt::time::timeout(WAIT, collect(&m, &h)).await.unwrap();
    assert!(watch.survivors(&h).is_some_and(|left| left.reachable));
    assert!(watch.kill(&h).await);
    assert!(!pid_alive(cancelled[0]));

    let outcome = mixdog_rt::time::timeout(WAIT, m.shutdown()).await.unwrap();
    assert_eq!(outcome, if cfg!(windows) { ShutdownOutcome::Clean } else { ShutdownOutcome::Unverified });
    assert_eq!(alive(&left.ended), [false; 3], "an own program, no tool's and a running command's end");
    drop((watch, m));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(alive(&left.kept), [true; 3], "what finished commands left goes on");
}

/// `mixdogd exec`'s core, and any other told nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_manager_not_told_to_keep_leftovers_ends_them() {
    let m = manager();
    let h = handle("left-by-default");
    m.spawn(of_tool(&h, starting(&[SLEEPER], "exit 0"))).await.unwrap();
    let _ends = Ends(children(&m, &h, 1).await);
    mixdog_rt::time::timeout(WAIT, collect(&m, &h)).await.unwrap();
    assert!(pid_alive(_ends.0[0]));
    mixdog_rt::time::timeout(WAIT, m.shutdown()).await.unwrap();
    assert!(!pid_alive(_ends.0[0]));
}

/// A killed command's tree ends whole, and so does one whose kill comes once its root has ended but its exit is not told yet.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_killed_command_leaves_nothing() {
    let m = manager_with(ProcessConfig { output_drain: 2 * WAIT, ..ProcessConfig::default() });
    m.keep_leftovers(Vec::new());
    let watch = ProcessSurvivors::new(m.clone());
    for (name, then) in [("killed-running", RUNS_ON), ("killed-ended", "exit 0")] {
        let h = handle(name);
        let holds_output = if cfg!(windows) {
            "$s = New-Object Diagnostics.ProcessStartInfo 'ping','-n 90 127.0.0.1'; $s.UseShellExecute = $false; \
             $p = [Diagnostics.Process]::Start($s); Write-Output \"CHILD=$($p.Id)\"; "
        } else {
            "sleep 90 & echo CHILD=$!; "
        };
        m.spawn(of_tool(&h, CommandSpec::Shell { script: format!("{holds_output}{then}"), shell: cfg!(windows).then(|| "powershell".to_owned()) }))
            .await
            .unwrap();
        let ends = Ends(children(&m, &h, 1).await);
        while name == "killed-ended" && watch.survivors(&h).is_none() {
            mixdog_rt::time::sleep(Duration::from_millis(5)).await;
        }
        m.kill(&h).unwrap();
        mixdog_rt::time::timeout(WAIT, collect(&m, &h)).await.unwrap();
        assert!(all_end(&ends.0), "{name}");
    }
}

/// The shutdown meets a root that has ended by itself and whose exit is not recorded yet, with a process that holds its output:
/// that goes on, and nothing waits for the output.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_shutdown_between_a_roots_exit_and_its_record_keeps_what_it_left() {
    let m = manager_with(ProcessConfig { output_drain: 4 * WAIT, ..ProcessConfig::default() });
    m.keep_leftovers(Vec::new());
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("left-unrecorded");
    let script = if cfg!(windows) {
        "$s = New-Object Diagnostics.ProcessStartInfo 'ping','-n 90 127.0.0.1'; $s.UseShellExecute = $false; \
         $p = [Diagnostics.Process]::Start($s); Write-Output \"CHILD=$($p.Id)\""
    } else {
        "sleep 90 & echo CHILD=$!"
    };
    let command = CommandSpec::Shell { script: script.to_owned(), shell: cfg!(windows).then(|| "powershell".to_owned()) };
    let ends = mixdog_spawn::testing::with_root_exit_window(async {
        m.spawn(of_tool(&h, command)).await.unwrap();
        let ends = Ends(children(&m, &h, 1).await);
        assert!(tokio::task::spawn_blocking(|| mixdog_spawn::testing::wait_root_exit_window_entered(WAIT)).await.unwrap());
        assert!(watch.may_have_left(&h), "a session closed now does not kill it as a running command");
        mixdog_rt::time::timeout(WAIT, m.shutdown()).await.expect("the shutdown waits for no output");
        ends
    })
    .await;
    std::thread::sleep(Duration::from_millis(300));
    assert!(pid_alive(ends.0[0]));
}

/// Not a test of its own: the process [`what_finished_commands_left_survives_the_death_of_the_managers_process`] kills.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn helper_role_leaves_processes_and_waits_to_be_killed() {
    if std::env::var_os(ROLE_VAR).is_none() {
        return;
    }
    let (folder, own) = own_sleeper();
    #[cfg(unix)]
    mixdog_spawn::warden::install(&std::env::current_exe().unwrap(), &["--exact", "warden_role", "--nocapture"]).unwrap();
    let m = manager();
    m.keep_leftovers(vec![folder.clone()]);
    let left = leave_all(&m, &own).await;
    println!("\n{READY}{}", serde_json::json!({ "kept": left.kept, "ended": left.ended, "own": folder }));
    std::thread::park();
}

/// Not a test of its own: the warden of the role above.
#[cfg(unix)]
#[test]
fn warden_role() {
    if std::env::var_os(ROLE_VAR).is_some() {
        let _ = mixdog_spawn::warden::serve();
    }
}

/// Starts the role test `name` in a process of its own, until it tells what it left.
fn helper(name: &str, vars: &[(&str, &std::path::Path)]) -> (std::process::Child, Option<serde_json::Value>) {
    let mut helper = std::process::Command::new(std::env::current_exe().unwrap());
    helper.args(["--exact", name, "--nocapture", "--test-threads=1"]);
    helper.env(ROLE_VAR, "1").envs(vars.iter().copied()).stdin(Stdio::null()).stdout(Stdio::piped());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut helper, 0x0800_0000); // CREATE_NO_WINDOW
    let mut helper = helper.spawn().unwrap();
    let mut lines = std::io::BufReader::new(helper.stdout.take().unwrap()).lines().map_while(Result::ok);
    let told = lines.find_map(|line| Some(serde_json::from_str::<serde_json::Value>(line.strip_prefix(READY)?).unwrap()));
    (helper, told)
}

#[test]
fn what_finished_commands_left_survives_the_death_of_the_managers_process() {
    let (mut helper, told) = helper("helper_role_leaves_processes_and_waits_to_be_killed", &[]);
    helper.kill().unwrap();
    helper.wait().unwrap();
    let told = told.expect("the helper tells what it left");
    let pids = |key: &str| -> Vec<u32> { serde_json::from_value(told[key].clone()).unwrap() };
    let (kept, ended) = (pids("kept"), pids("ended"));
    let _ends = Ends([&kept[..], &ended[..]].concat());
    assert!(all_end(&ended), "an own program, no tool's and a running command's end with the process: {:?}", alive(&ended));
    std::thread::sleep(Duration::from_millis(300));
    // The third was left beside an own program, whose job ends whole when nothing is there to end that one alone.
    assert_eq!(alive(&kept), [true, true, false]);
}

/// Not a test of its own: writes to both its outputs until told to stop, and tells in the folder of [`WRITER_VAR`] how often it
/// did, or that it could not.
#[test]
fn writer_role() {
    let Some(folder) = std::env::var_os(WRITER_VAR).map(PathBuf::from) else { return };
    let line = [b"x".repeat(8 * 1024), b"\n".to_vec()].concat();
    let until = Instant::now() + 2 * WAIT;
    for count in 1u32.. {
        if folder.join("stop").exists() || Instant::now() > until {
            return;
        }
        let wrote = std::io::stdout().write_all(&line).and_then(|()| std::io::stdout().flush()).and_then(|()| std::io::stderr().write_all(&line));
        if let Err(error) = wrote {
            std::fs::write(folder.join("failed"), error.to_string()).unwrap();
            return;
        }
        std::fs::write(folder.join("count"), format!("{count}\n")).unwrap();
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The programs of this process that read an output to nowhere.
fn readers() -> Vec<u32> {
    let own = std::process::id();
    let out = if cfg!(windows) {
        let list = format!("Get-CimInstance Win32_Process -Filter \"ParentProcessId={own} and Name='findstr.exe'\" | ForEach-Object ProcessId");
        std::process::Command::new("powershell").args(["-NoProfile", "-Command", &list]).output()
    } else {
        std::process::Command::new("ps").args(["-ax", "-o", "pid=,ppid=,comm="]).output()
    };
    let of_line = |line: &str| {
        let mut fields = line.split_whitespace();
        let pid = fields.next()?.parse().ok()?;
        (cfg!(windows) || (fields.next()? == own.to_string() && fields.next()?.ends_with("cat"))).then_some(pid)
    };
    text(&out.unwrap().stdout).lines().filter_map(of_line).collect()
}

/// Not a test of its own: the process of [`what_writes_to_an_inherited_output_goes_on_after_the_shutdown`], which shuts down and ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn helper_role_leaves_writers_and_shuts_down() {
    if std::env::var_os(WRITER_VAR).is_none() {
        return;
    }
    #[cfg(unix)]
    mixdog_spawn::warden::install(&std::env::current_exe().unwrap(), &["--exact", "warden_role", "--nocapture"]).unwrap();
    let m = manager();
    m.keep_leftovers(Vec::new());
    let silent = handle("left-silent");
    m.spawn(of_tool(&silent, starting(&[SLEEPER], "exit 0"))).await.unwrap();
    let silent_pids = children(&m, &silent, 1).await;
    mixdog_rt::time::timeout(WAIT, collect(&m, &silent)).await.unwrap();

    let exe = std::env::current_exe().unwrap().display().to_string();
    let script = if cfg!(windows) {
        format!(
            "$s = New-Object Diagnostics.ProcessStartInfo '{exe}','--exact writer_role --nocapture'; $s.UseShellExecute = $false; \
             $p = [Diagnostics.Process]::Start($s); Write-Output \"`nCHILD=$($p.Id)\""
        )
    } else {
        // In a session of its own where the system has the program for it: nothing of the command's session is left then.
        format!("s=$(command -v setsid); $s '{exe}' --exact writer_role --nocapture & sleep 0.3; printf '\\nCHILD=%s\\n' $!")
    };
    let writes = handle("left-writing");
    let command = CommandSpec::Shell { script, shell: cfg!(windows).then(|| "powershell".to_owned()) };
    m.spawn(SpawnRequest { output: OutputMode::Separate, ..of_tool(&writes, command) }).await.unwrap();
    let writers = children(&m, &writes, 1).await;
    mixdog_rt::time::timeout(WAIT, collect(&m, &writes)).await.unwrap();

    let asked = Instant::now();
    mixdog_rt::time::timeout(WAIT, m.shutdown()).await.unwrap();
    let took = asked.elapsed().as_millis() as u64;
    println!("\n{READY}{}", serde_json::json!({ "silent": silent_pids, "writers": writers, "readers": readers(), "took": took }));
}

/// The defect this catches: what a finished command left running failed at its next line once the daemon that read its output had
/// quit.
#[test]
fn what_writes_to_an_inherited_output_goes_on_after_the_shutdown() {
    let folder = scratch_dir("writer");
    let (mut helper, told) = helper("helper_role_leaves_writers_and_shuts_down", &[(WRITER_VAR, &folder)]);
    helper.wait().unwrap();
    let told = told.expect("the helper tells what it left");
    let pids = |key: &str| -> Vec<u32> { serde_json::from_value(told[key].clone()).unwrap() };
    let (silent, writers, readers) = (pids("silent"), pids("writers"), pids("readers"));
    let _ends = Ends([&silent[..], &writers[..], &readers[..]].concat());

    let count = || std::fs::read_to_string(folder.join("count")).ok()?.strip_suffix('\n')?.parse::<u32>().ok();
    let (from, until) = (count().unwrap_or(0), Instant::now() + Duration::from_secs(20));
    let mut wrote = from;
    // More than a pipe holds.
    while wrote < from + 50 && !folder.join("failed").exists() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
        wrote = count().unwrap_or(wrote);
    }
    assert_eq!(std::fs::read_to_string(folder.join("failed")).ok(), None, "the writer goes on writing: {told}");
    assert!(wrote >= from + 50, "the writer goes on writing: {told}");
    assert_eq!(readers.len(), 2, "one reader for each output that is still written to: {told}");
    assert_eq!(alive(&silent), [true]);
    std::fs::write(folder.join("stop"), "").unwrap();
    assert!(all_end(&[&writers[..], &readers[..]].concat()), "the readers end with the last writer: {told}");
}
