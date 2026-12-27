//! The survivors of a finished command are listed and reported gone from the operating system's
//! events, against a real job object (Windows) or process group (Linux).

mod common;

use std::time::Duration;

use common::*;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_spawn::survivors::ProcessSurvivors;
use tokio_util::sync::CancellationToken;

/// A command whose root exits at once, leaving a long sleeper that does not hold its output.
fn leaves_a_sleeper() -> CommandSpec {
    if cfg!(windows) {
        CommandSpec::Shell {
            script: "$p = Start-Process ping -ArgumentList '-n','90','127.0.0.1' -PassThru -WindowStyle Hidden; \
                     Write-Output \"CHILD=$($p.Id)\""
                .to_owned(),
            shell: Some("powershell".to_owned()),
        }
    } else {
        CommandSpec::Shell { script: "sleep 90 >/dev/null 2>&1 & echo CHILD=$!".to_owned(), shell: None }
    }
}

/// Runs the command to its exit and returns the sleeper's pid.
async fn run_and_find_sleeper(m: &mixdog_spawn::LocalProcessManager, h: &mixdog_protocol::ProcessHandle) -> u32 {
    run_and_find(m, h, leaves_a_sleeper()).await
}

async fn run_and_find(m: &mixdog_spawn::LocalProcessManager, h: &mixdog_protocol::ProcessHandle, command: CommandSpec) -> u32 {
    use mixdog_core_api::domain::process::ProcessManager;
    m.spawn(request(h, command)).await.unwrap();
    let (bytes, _) = collect(m, h).await;
    let out = text(&bytes);
    let at = out.find("CHILD=").expect("the command printed its child");
    out[at + 6..].chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

fn end_externally(pid: u32) {
    let status = if cfg!(windows) {
        std::process::Command::new("taskkill").args(["/F", "/PID", &pid.to_string()]).output()
    } else {
        std::process::Command::new("kill").args(["-9", &pid.to_string()]).output()
    };
    status.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_survivor_is_listed_and_its_end_wakes_the_waiter() {
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-wait");
    let sleeper = run_and_find_sleeper(&m, &h).await;
    assert!(pid_alive(sleeper));
    let report = watch.survivors(&h).expect("the sleeper outlived its command");
    assert!(report.reachable);
    assert!(watch.may_have_left(&h));
    let (_, named) = watch.left(std::slice::from_ref(&h)).pop().flatten().expect("the same look with its processes");
    assert!(named.iter().any(|(pid, name)| *pid == sleeper && matches!(name.to_lowercase().as_str(), "ping.exe" | "sleep")), "{named:?}");

    let waiter = tokio::spawn({
        let (watch, h) = (watch.clone(), h.clone());
        async move { watch.wait_gone(&h, &CancellationToken::new()).await }
    });
    // Nothing ends while the sleeper runs, however long the waiter has been parked.
    let mut waiter = waiter;
    assert!(mixdog_rt::time::timeout(Duration::from_millis(300), &mut waiter).await.is_err(), "the waiter returned with a survivor running");

    end_externally(sleeper);
    let confirmed = mixdog_rt::time::timeout(Duration::from_secs(10), waiter).await.expect("the survivor's end wakes the waiter").unwrap();
    assert!(confirmed, "the end of the last survivor is a confirmation");
    assert_eq!(watch.survivors(&h), None);
    assert!(!watch.may_have_left(&h) && !watch.may_have_left(&handle("never-run")));
    assert_eq!(watch.left(&[h, handle("never-run")]), [None, None]);
}

/// The use of a command counts the processes it started before anything looked at it, those that ended already included, and
/// does not fall as more of them end.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_use_of_a_command_keeps_what_its_ended_children_used() {
    use mixdog_core_api::domain::process::ProcessManager;
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("use-of-ended-children");
    let command = if cfg!(windows) {
        CommandSpec::Shell {
            script: "$busy = { $end = (Get-Date).AddMilliseconds(1500); while ((Get-Date) -lt $end) {} }; \
                     powershell -NoProfile -Command $busy; powershell -NoProfile -Command $busy; Start-Sleep 90"
                .to_owned(),
            shell: Some("powershell".to_owned()),
        }
    } else {
        let busy = "sh -c 'i=0; while [ $i -lt 400000 ]; do i=$((i+1)); done'";
        CommandSpec::Shell { script: format!("{busy}; {busy}; sleep 90"), shell: None }
    };
    let other = handle("use-of-nothing");
    m.spawn(request(&h, command)).await.unwrap();
    let mut last = 0;
    let settled = async {
        let mut still = 0;
        // Idle in its sleep once a second passes without use, after both children worked.
        while still < 4 {
            mixdog_rt::time::sleep(Duration::from_millis(250)).await;
            let read = watch.used(&[h.clone(), other.clone()]);
            assert_eq!(read[1], None, "no such command");
            let cpu = read[0].expect("a reading").cpu_us;
            assert!(cpu >= last, "{cpu} after {last}");
            still = if last > 200_000 && cpu - last < 5_000 { still + 1 } else { 0 };
            last = cpu;
        }
    };
    mixdog_rt::time::timeout(Duration::from_secs(60), settled).await.expect("the children end");
    m.kill(&h).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_ends_the_survivors_and_a_second_look_finds_none() {
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-kill");
    let sleeper = run_and_find_sleeper(&m, &h).await;
    assert!(watch.survivors(&h).is_some());
    assert!(watch.kill(&h).await, "a fresh look finds every survivor gone");
    assert!(!pid_alive(sleeper), "the sleeper survived the kill");
    assert_eq!(watch.survivors(&h), None);
    // Nothing left: waiting returns at once.
    let confirmed = mixdog_rt::time::timeout(Duration::from_secs(2), watch.wait_gone(&h, &CancellationToken::new())).await.expect("nothing to wait for");
    assert!(confirmed);
}

#[cfg(any(windows, target_os = "linux"))]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_limit_does_not_discard_live_survivor_ownership() {
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_spawn::ProcessConfig;

    let m = manager_with(ProcessConfig { retained_exits: 1, ..ProcessConfig::default() });
    let watch = ProcessSurvivors::new(m.clone());
    let old = handle("survivor-without-replay");
    let sleeper = run_and_find_sleeper(&m, &old).await;
    // Multiple survivor records exceed the old ownership cap as well as the
    // replay cap. A subsequent admission also prunes the full replay slots.
    let newer = handle("newer-survivor");
    let newer_sleeper = run_and_find_sleeper(&m, &newer).await;
    let last = handle("after-survivors");
    m.spawn(request(&last, shell("echo done", "echo done"))).await.unwrap();
    tokio::time::timeout(WAIT, collect(&m, &last)).await.unwrap();

    let old_replay_discarded = m.info(&old).is_err();
    let still_owned = watch.survivors(&old).is_some_and(|report| report.reachable);
    let killed = tokio::time::timeout(WAIT, watch.kill(&old)).await;
    // Clean up even if the manager lost ownership.
    if (!still_owned || !matches!(&killed, Ok(true))) && pid_alive(sleeper) {
        end_externally(sleeper);
    }
    let newer_owned = watch.survivors(&newer).is_some_and(|report| report.reachable);
    let newer_killed = tokio::time::timeout(WAIT, watch.kill(&newer)).await;
    if (!newer_owned || !matches!(&newer_killed, Ok(true))) && pid_alive(newer_sleeper) {
        end_externally(newer_sleeper);
    }

    assert!(old_replay_discarded);
    assert!(still_owned);
    assert!(killed.unwrap());
    assert!(watch.survivors(&old).is_none());
}

/// An abort ends the wait with `false` (`waitForShellDescendants`), not with a confirmation: the survivor is still there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_abort_ends_the_wait_unconfirmed_and_leaves_the_survivor_running() {
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-abort");
    let sleeper = run_and_find_sleeper(&m, &h).await;
    let abort = CancellationToken::new();
    let waiter = tokio::spawn({
        let (watch, h, abort) = (watch.clone(), h.clone(), abort.clone());
        async move { watch.wait_gone(&h, &abort).await }
    });
    abort.cancel();
    let confirmed = mixdog_rt::time::timeout(Duration::from_secs(10), waiter).await.expect("the abort ends the wait").unwrap();
    assert!(!confirmed, "an aborted wait confirms nothing");
    assert!(pid_alive(sleeper), "aborting a wait does not touch the survivor");
    assert!(watch.survivors(&h).is_some());
    assert!(!watch.wait_gone(&h, &abort).await, "an abort already raised answers false at once");
    end_externally(sleeper);
}

/// A process this test starts outside the command's job, attached to the root's console: the console host then outlives the
/// root for as long as this process runs, so a look made before the host has exited deterministically sees it.
#[cfg(windows)]
struct ConsoleClient(std::process::Child);

#[cfg(windows)]
impl ConsoleClient {
    fn attach(root: u32) -> Self {
        use std::io::BufRead;
        use std::os::windows::process::CommandExt;
        let script = format!(
            "$o = [Console]::Out; $i = [Console]::In; \
             Add-Type -Name C -Namespace W -MemberDefinition '[DllImport(\"kernel32.dll\")] public static extern bool FreeConsole(); [DllImport(\"kernel32.dll\")] public static extern bool AttachConsole(uint p);'; \
             [void][W.C]::FreeConsole(); $o.WriteLine([W.C]::AttachConsole({root})); $o.Flush(); [void]$i.ReadLine()"
        );
        let child = std::process::Command::new("powershell")
            .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW
            // Without LOCALAPPDATA (an isolated test environment) PowerShell writes its module cache under the cwd.
            .current_dir(std::env::temp_dir())
            .spawn()
            .unwrap();
        // Owned before anything can fail, so a failure below still ends it (`Drop`).
        let mut client = Self(child);
        let stdout = client.0.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        // The read ends with the client's stdout, which its kill closes.
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = std::io::BufReader::new(stdout).read_line(&mut line);
            let _ = tx.send(line);
        });
        let line = rx.recv_timeout(WAIT).expect("the client reports whether it attached");
        assert_eq!(line.trim(), "True", "the client attached to the root's console");
        client
    }

    /// Detaches by ending: its stdin closes and it exits on its own.
    fn end(mut self) {
        drop(self.0.stdin.take());
        self.0.wait().unwrap();
    }
}

#[cfg(windows)]
impl Drop for ConsoleClient {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// A root that ended on its own leaves its console host, which ends once its last console client has: that host is no
/// survivor (`CONSOLE_HOST` of `lib/shell-descendants.mjs`). The settle waits for the host's own exit, not for a fixed time,
/// so a host held longer than any fixed wait is still not reported.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_console_host_still_exiting_after_its_root_is_no_survivor() {
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessManager;
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-console-host");
    let command = CommandSpec::Argv {
        program: "powershell".to_owned(),
        args: ["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", "Write-Output \"ROOT=$PID\"; [void][Console]::In.ReadLine()"]
            .map(str::to_owned)
            .to_vec(),
    };
    m.spawn(mixdog_core_api::domain::process::SpawnRequest { stdin_piped: true, ..request(&h, command) }).await.unwrap();
    let mut events = m.subscribe(&h, Some(0)).unwrap();
    let mut out = Vec::new();
    let root: u32 = loop {
        match mixdog_rt::time::timeout(WAIT, events.next()).await.expect("the root prints its pid").expect("the feed is open") {
            ProcessEvent::Output { bytes, .. } => out.extend(bytes),
            ProcessEvent::Exited { .. } => panic!("the root ended before it printed its pid: {}", text(&out)),
        }
        let printed = text(&out);
        if let Some(pid) = printed.split("ROOT=").nth(1).and_then(|rest| rest.lines().next()).and_then(|pid| pid.trim().parse().ok()) {
            break pid;
        }
    };
    let client = ConsoleClient::attach(root);
    mixdog_spawn::testing::arm_settle_window();
    let (entered, parked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        mixdog_spawn::testing::wait_settle_window_entered();
        let _ = entered.send(());
    });
    m.close_stdin(&h).unwrap();
    parked.recv_timeout(WAIT).expect("the settle of the ended root found only its console host left and waits for it");
    client.end();
    mixdog_spawn::testing::release_settle_window();
    loop {
        match mixdog_rt::time::timeout(WAIT, events.next()).await.expect("the root's exit is published").expect("the feed is open") {
            ProcessEvent::Exited { .. } => break,
            ProcessEvent::Output { .. } => {}
        }
    }
    assert_eq!(watch.survivors(&h), None, "a console host that exited after its root is no survivor");
}

/// A command that left nothing behind has no survivor, even when every process of its job had signalled its exit before
/// the settle looked: the job counts a process a moment after its handle signals. The root ends its console host and waits
/// for its exit, so at its own end the root is the job's one process. This test process runs on
/// one processor above its children's priority (they inherit the processor, not the priority class), so the thread the
/// root's exit wakes runs before the root has left its job, as a loaded machine has it by chance.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_root_that_left_nothing_is_no_survivor_while_its_job_still_counts_it() {
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessManager;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    use windows_sys::Win32::System::Threading::GetProcessAffinityMask;
    use windows_sys::Win32::System::Threading::HIGH_PRIORITY_CLASS;
    use windows_sys::Win32::System::Threading::SetPriorityClass;
    use windows_sys::Win32::System::Threading::SetProcessAffinityMask;
    unsafe {
        let me = GetCurrentProcess();
        let (mut mask, mut system) = (0usize, 0usize);
        assert_ne!(GetProcessAffinityMask(me, &mut mask, &mut system), 0);
        assert_ne!(SetProcessAffinityMask(me, mask & mask.wrapping_neg()), 0);
        assert_ne!(SetPriorityClass(me, HIGH_PRIORITY_CLASS), 0);
    }
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-none-left");
    let command = CommandSpec::Argv {
        program: "powershell".to_owned(),
        args: [
            "-NoLogo",
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            "$o = [Console]::Out; $i = [Console]::In; \
             $h = Get-Process -Id (Get-CimInstance Win32_Process -Filter \"ParentProcessId=$PID AND Name='conhost.exe'\").ProcessId; \
             Stop-Process -Id $h.Id -Force; $h.WaitForExit(); $o.WriteLine('ALONE'); $o.Flush(); [void]$i.ReadLine()",
        ]
        .map(str::to_owned)
        .to_vec(),
    };
    m.spawn(mixdog_core_api::domain::process::SpawnRequest { stdin_piped: true, ..request(&h, command) }).await.unwrap();
    let mut events = m.subscribe(&h, Some(0)).unwrap();
    let mut out = Vec::new();
    while !text(&out).contains("ALONE") {
        match mixdog_rt::time::timeout(WAIT, events.next()).await.expect("the root reports its console host gone").expect("the feed is open") {
            ProcessEvent::Output { bytes, .. } => out.extend(bytes),
            ProcessEvent::Exited { .. } => panic!("the root ended before its console host: {}", text(&out)),
        }
    }
    m.close_stdin(&h).unwrap();
    loop {
        match mixdog_rt::time::timeout(WAIT, events.next()).await.expect("the root's exit is published").expect("the feed is open") {
            ProcessEvent::Exited { .. } => break,
            ProcessEvent::Output { .. } => {}
        }
    }
    assert_eq!(watch.survivors(&h), None, "a command that left nothing behind has no survivor");
}

/// The cancel's own schedule (`killShellDescendants`): SIGTERM to the group first, and a survivor that ignores it is ended by
/// the forced stop that follows, so the kill still reports every one gone.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_survivor_that_ignores_sigterm_is_ended_by_the_forced_stop() {
    let m = manager();
    let watch = ProcessSurvivors::new(m.clone());
    let h = handle("survivor-ignores-term");
    let ignoring = CommandSpec::Shell { script: "(trap '' TERM; exec sleep 90) >/dev/null 2>&1 & echo CHILD=$!".to_owned(), shell: None };
    let sleeper = run_and_find(&m, &h, ignoring).await;
    assert!(watch.survivors(&h).is_some());
    assert!(watch.kill(&h).await, "the forced stop ends what SIGTERM did not");
    assert!(!pid_alive(sleeper), "the sleeper survived the kill");
    assert_eq!(watch.survivors(&h), None);
}

/// Regression: on Windows `TerminateJobObject` drops `ActiveProcesses` to 0 before the OS closes the terminated
/// descendants' handle tables and locks. `kill_tree` must capture the job's process handles and wait until each has
/// signalled exit so an immediate probe sees the descendant's exclusive file lock already released.
#[cfg(windows)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn kill_tree_waits_until_terminated_descendant_releases_file_lock() {
    use mixdog_core_api::domain::process::ProcessManager;

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let unique = format!(
        "mixdog-spawn-lock-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    let lock_path = dir.join("descendant.lock");
    let ready_path = dir.join("ready.flag");
    let child_script = format!(
        "$fs = [System.IO.File]::Open('{}', [System.IO.FileMode]::OpenOrCreate, [System.IO.FileAccess]::ReadWrite, [System.IO.FileShare]::ReadWrite); \
         $fs.Lock(0, 1); \
         Set-Content -Path '{}' -Value 'ready'; \
         Start-Sleep -Seconds 90",
        lock_path.display().to_string().replace('\'', "''"),
        ready_path.display().to_string().replace('\'', "''"),
    );
    let root_script = format!(
        "$p = Start-Process powershell -ArgumentList '-NoLogo','-NoProfile','-NonInteractive','-Command',@'\n{child_script}\n'@ -PassThru -WindowStyle Hidden; \
         while (-not (Test-Path '{}')) {{ Start-Sleep -Milliseconds 10 }}; \
         Write-Output \"CHILD=$($p.Id)\"",
        ready_path.display().to_string().replace('\'', "''"),
    );

    let m = manager();
    let h = handle("survivor-lock-release");
    let _child = run_and_find(&m, &h, CommandSpec::Shell { script: root_script, shell: Some("powershell".to_owned()) }).await;

    // Confirm the surviving descendant actually holds the exclusive OS lock before kill_tree.
    let probe = std::fs::OpenOptions::new().read(true).write(true).open(&lock_path).unwrap();
    assert!(matches!(probe.try_lock(), Err(std::fs::TryLockError::WouldBlock)), "survivor must hold lock before kill_tree");
    drop(probe);

    assert!(m.kill_tree(&h).await, "kill_tree must report the job empty");

    // Immediately after kill_tree returns (with no sleep or retry), the terminated child's lock must already be released.
    let after = std::fs::OpenOptions::new().read(true).write(true).open(&lock_path).unwrap();
    after.try_lock().expect("terminated descendant's OS file lock must be released before kill_tree returns");
}
