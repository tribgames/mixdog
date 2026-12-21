//! PowerShell delivery, shell settings, rescue tees and the bash environment.

use super::*;

/// A rig on a Windows PowerShell host: the run goes with the UTF-8 console preamble and the
/// `mixdog-skill-node` function, and the skill launchers are written for the installation.
fn windows_powershell_rig() -> (Rig, ShellTool) {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = Arc::new(FixedShell("powershell.exe".into()));
    config.skill_runtime = Some(skill_runtime());
    let shell = ShellTool::new(ExecRuntime::new(config));
    (rig, shell)
}

/// A script whose write to PowerShell's input fails is never run in part: its input is left open (the bootstrap reads
/// to the end before it compiles, so it runs nothing), the tree is ended, and the call fails.
#[tokio::test]
async fn a_script_that_could_not_be_written_whole_is_ended_unrun_and_the_call_fails() {
    let (rig, shell) = windows_powershell_rig();
    rig.processes.refuse_write.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = shell.call(&ctx(&rig, "w1"), serde_json::json!({"command": "echo hi"})).await.unwrap_err();
    assert_eq!(
        error.message_for_model,
        "Error: [shell-tool-failed] [stdin write failed]\n\nthe command could not be passed whole to the shell, so it was not run"
    );
    let handle = ProcessHandle::from("task-w1");
    assert!(rig.processes.closed.lock().unwrap().is_empty(), "the input of a part-written script is never closed");
    assert_eq!(*rig.processes.killed.lock().unwrap(), [handle]);
}

/// A rig on a Windows PowerShell host whose runtime (with `survivors` as its observer) the test holds.
fn windows_powershell_runtime(rig: &Rig, survivors: Option<Arc<dyn SurvivorWatch>>) -> Arc<ExecRuntime> {
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = Arc::new(FixedShell("powershell.exe".into()));
    config.skill_runtime = Some(skill_runtime());
    if let Some(watch) = survivors {
        config.survivors = Some(watch);
    }
    ExecRuntime::new(config)
}

/// A failed script write whose kill cannot be confirmed leaves the command tracked with its row held, until it exits.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unconfirmed_kill_after_a_failed_script_write_keeps_the_command_tracked() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = rig();
    let runtime = windows_powershell_runtime(&rig, None);
    runtime.set_kill_verify(std::time::Duration::from_millis(10));
    rig.processes.refuse_write.store(true, SeqCst);
    rig.processes.refuse_kill.store(true, SeqCst);
    let error = ShellTool::new(runtime.clone()).call(&ctx(&rig, "w1"), serde_json::json!({"command": "echo hi"})).await.unwrap_err();
    assert!(error.message_for_model.contains("[stdin write failed]"), "{}", error.message_for_model);
    let job = runtime.get_by_id("task-w1").expect("the command whose exit is unconfirmed stays tracked");
    assert!(runtime.config.tasks.get("task-w1").is_some_and(|row| row.termination_unconfirmed), "its row is held");

    // The process exits on its own: the hold ends and the job goes.
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().expect("the command's process");
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
    }
    job.settled().await;
    // The release follows the settle on its own task, which publishes nothing for a finished foreground row.
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while runtime.get_by_id("task-w1").is_some() || runtime.config.tasks.get("task-w1").is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("waited 30 s for the exited command's hold to be released");
}

/// A failed script write whose kill ends the shell but not the processes it started hands them to a survivors task, as
/// any other ending does, and the failure names it.
#[tokio::test]
async fn a_failed_script_write_hands_live_descendants_to_a_survivors_task() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = rig();
    let runtime = windows_powershell_runtime(&rig, Some(FakeSurvivors::new(true)));
    rig.processes.refuse_write.store(true, SeqCst);
    let error = ShellTool::new(runtime.clone()).call(&ctx(&rig, "w2"), serde_json::json!({"command": "echo hi"})).await.unwrap_err();
    assert!(error.message_for_model.starts_with("Error: [shell-tool-failed] [stdin write failed]"), "{}", error.message_for_model);
    assert!(error.message_for_model.contains("task_id: task-w2"), "{}", error.message_for_model);
    assert!(runtime.get_by_id("task-w2").is_some_and(|job| job.survivors), "the descendants are tracked");
    assert!(runtime.config.tasks.get("task-w2").is_some_and(|row| row.reserves_folder()), "and hold the folder");
}

/// A failed script write whose kill is not confirmed in time, and whose command then exits leaving a live descendant: a
/// cancel holding the command's job after it settled, before any survivors task is installed for it, reaches the descendant
/// through the command's own tree. It answers pending while the descendant resists and cancelled once it ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_after_a_failed_write_settles_before_the_survivors_task_reaches_the_descendant() {
    use std::sync::atomic::Ordering::SeqCst;
    /// One descendant: hidden from the observer until `visible`, gone once a kill that works reaches it.
    #[derive(Default)]
    struct Descendant {
        visible: std::sync::atomic::AtomicBool,
        alive: std::sync::atomic::AtomicBool,
        kill_works: std::sync::atomic::AtomicBool,
        kills: std::sync::atomic::AtomicUsize,
    }
    #[async_trait]
    impl SurvivorWatch for Descendant {
        fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
            (self.visible.load(SeqCst) && self.alive.load(SeqCst)).then_some(Survivors { reachable: true })
        }
        async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
            std::future::pending().await
        }
        async fn kill(&self, _: &ProcessHandle) -> bool {
            self.kills.fetch_add(1, SeqCst);
            if self.kill_works.load(SeqCst) {
                self.alive.store(false, SeqCst);
            }
            !self.alive.load(SeqCst)
        }
    }
    let rig = rig();
    let descendant = Arc::new(Descendant::default());
    descendant.alive.store(true, SeqCst);
    let runtime = windows_powershell_runtime(&rig, Some(descendant.clone()));
    runtime.set_kill_verify(std::time::Duration::from_millis(10));
    rig.processes.refuse_write.store(true, SeqCst);
    rig.processes.refuse_kill.store(true, SeqCst);
    ShellTool::new(runtime.clone()).call(&ctx(&rig, "w3"), serde_json::json!({"command": "echo hi"})).await.unwrap_err();
    let job = runtime.get_by_id("task-w3").expect("the command whose exit is unconfirmed stays tracked");

    // The command exits; its release runs with the descendant not yet observed, so no survivors task is installed.
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().expect("the command's process");
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
    }
    job.settled().await;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while runtime.get_by_id("task-w3").is_some() || runtime.config.tasks.get("task-w3").is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("waited 30 s for the exited command's release");
    assert!(job.survivor_successor().is_none(), "no survivors task was installed");

    descendant.visible.store(true, SeqCst);
    let cancel = super::task::cancel_job(&runtime, &*rig.manager, &job).await;
    assert_eq!(cancel, super::task::CancelOutcome::Pending, "never cancelled while the descendant lives");
    assert!(descendant.alive.load(SeqCst));
    descendant.kill_works.store(true, SeqCst);
    let cancel = super::task::cancel_job(&runtime, &*rig.manager, &job).await;
    assert_eq!(cancel, super::task::CancelOutcome::Cancelled);
    assert!(!descendant.alive.load(SeqCst), "the descendant ends");
    assert_eq!(descendant.kills.load(SeqCst), 2);
}

#[tokio::test]
async fn a_powershell_command_gets_the_utf8_preamble_and_the_skill_function() {
    let (rig, shell) = windows_powershell_rig();
    shell.call(&ctx(&rig, "p1"), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
    let (spec, _) = rig.processes.seen.lock().unwrap()[0].clone();
    let CommandSpec::Shell { script, shell: Some(program) } = spec else { panic!("{spec:?}") };
    assert_eq!(program, "powershell.exe");
    assert_eq!(script, super::super::invocation::POWERSHELL_BOOTSTRAP);
    assert!(script.contains("[Console]::OutputEncoding=[System.Text.UTF8Encoding]::new($false)"));
    assert!(script.contains("$OutputEncoding=[System.Text.UTF8Encoding]::new($false)"));
    assert_eq!(
        rig.processes.fed.lock().unwrap()[0],
        super::super::invocation::frame_powershell_with_setup(&super::super::invocation::render_powershell_skill_function(&skill_runtime()), "echo hi")
    );
    // The launcher files exist for this installation and their directory leads PATH.
    let installed = std::path::PathBuf::from(super::super::invocation::skill_launcher_dir(&skill_runtime(), &rig.dir.path().join("data").to_string_lossy()));
    assert!(installed.join("mixdog-skill-node.cmd").is_file());
    let (_, env) = rig.processes.seen.lock().unwrap()[0].clone();
    let path = env.set.iter().find(|(k, _)| k == "PATH" || k.eq_ignore_ascii_case("path")).unwrap();
    assert!(path.1.starts_with(&format!("{};", installed.display())), "{}", path.1);
}

/// The default program is probed once and kept; a setting change drops it, so the next spawn
/// probes again (Node's `setConfiguredShell` clearing `_resolvedShell`); an unchanged value keeps it.
#[tokio::test]
async fn a_setting_change_makes_the_next_spawn_resolve_the_default_again() {
    let rig = rig();
    let source = Arc::new(ChangingShell::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = source.clone();
    let shell = ShellTool::new(ExecRuntime::new(config));
    // (setting before the spawn, program the spawn runs)
    for (n, (value, expected)) in [
        ("", "C:\\Host\\pwsh0.exe"),
        ("", "C:\\Host\\pwsh0.exe"),
        ("bash", "C:\\Host\\pwsh1.exe"),
        ("bash", "C:\\Host\\pwsh1.exe"),
        ("", "C:\\Host\\pwsh2.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        source.set(value);
        shell.call(&ctx(&rig, &format!("r{n}")), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
        let (spec, _) = rig.processes.seen.lock().unwrap()[n].clone();
        let CommandSpec::Shell { shell: Some(program), .. } = spec else { panic!("{spec:?}") };
        assert_eq!(program, expected, "spawn {n}");
    }
}

/// The "system shell" setting is read on every spawn: a change reaches the next command, and a
/// POSIX shell named on Windows leaves the default PowerShell (Node's `resolveShell`; the recorded
/// choices themselves are checked in `shell_choice`).
#[tokio::test]
async fn a_changed_system_shell_setting_reaches_the_next_spawn() {
    let rig = rig();
    let setting = Arc::new(ChangingShell::default());
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = setting.clone();
    let shell = ShellTool::new(ExecRuntime::new(config));
    // `MIXDOG_SHELL` only matters while the setting is empty, which no step here is.
    for (n, (value, expected)) in [
        ("pwsh", "pwsh"),
        ("D:\\Tools\\PowerShell\\pwsh.exe", "D:\\Tools\\PowerShell\\pwsh.exe"),
        ("bash", "C:\\Host\\pwsh2.exe"),
        ("powershell.exe", "powershell.exe"),
    ]
    .into_iter()
    .enumerate()
    {
        setting.set(value);
        shell.call(&ctx(&rig, &format!("s{n}")), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
        let (spec, _) = rig.processes.seen.lock().unwrap()[n].clone();
        let CommandSpec::Shell { shell: Some(program), .. } = spec else { panic!("{spec:?}") };
        assert_eq!(program, expected, "setting {value:?}");
    }
}

/// The producer failed and the trailing filter matched nothing: the visible output is empty, so
/// the unfiltered tail from the tee is attached in the same call.
#[tokio::test]
async fn a_swallowing_filter_pipeline_gets_the_rescue_tail_and_its_tee_is_consumed() {
    let (rig, shell) = windows_powershell_rig();
    let text = body(shell.call(&ctx(&rig, "t1"), serde_json::json!({"command": "npm test 2>&1 | Select-Object -First 3"})).await);
    assert_eq!(
        text,
        "[exit code: 1]\n\n(no output)\n\n[filter-swallowed output rescue] the command failed but its trailing filter(s) matched nothing, so the visible output was empty. Unfiltered pipeline output (tail):\nboom\n"
    );
    assert!(!std::path::Path::new(&fed_tee(&rig)).exists(), "the tee file is deleted");
}

fn fed_tee(rig: &Rig) -> String {
    let script = rig.processes.fed.lock().unwrap()[0].clone();
    script.split("-FilePath '").nth(1).and_then(|r| r.split('\'').next()).unwrap().to_owned()
}

/// Runs the pipeline command and cancels its turn once the script has been fed to the process.
async fn run_cancelled_pipeline(rig: &Rig, shell: &ShellTool, id: &str) {
    let c = ctx(rig, id);
    let cancel = c.cancel.clone();
    let call = shell.call(&c, serde_json::json!({"command": "npm test 2>&1 | Select-Object -First 3"}));
    let abort = async {
        while rig.processes.fed.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(call, abort);
    drop(outcome);
}

/// The turn is cancelled while the pipeline runs: the kill ends it and its tee file goes with it.
#[tokio::test]
async fn a_cancelled_commands_tee_file_is_removed() {
    let (rig, shell) = windows_powershell_rig();
    rig.processes.tee_keeps_running.store(true, std::sync::atomic::Ordering::SeqCst);
    run_cancelled_pipeline(&rig, &shell, "u0").await;
    assert!(!std::path::Path::new(&fed_tee(&rig)).exists(), "the tee file is deleted");
}

/// A kill that is not confirmed leaves the process possibly holding its tee file: the file stays
/// until the process is over, and then goes.
#[tokio::test(start_paused = true)]
async fn an_unconfirmed_kills_tee_file_is_removed_when_the_command_ends() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    config.shell = Arc::new(FixedShell("powershell.exe".into()));
    config.skill_runtime = Some(skill_runtime());
    let runtime = ExecRuntime::new(config);
    let shell = ShellTool::new(runtime.clone());
    rig.processes.tee_keeps_running.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.processes.refuse_kill.store(true, std::sync::atomic::Ordering::SeqCst);
    run_cancelled_pipeline(&rig, &shell, "u1").await;
    let tee = fed_tee(&rig);
    assert!(std::path::Path::new(&tee).exists(), "the command may still hold the file");
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-u1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Signal(9), killed: Some(KillReason::Requested) } });
    }
    runtime.cleanups_done().await;
    assert!(!std::path::Path::new(&tee).exists(), "the tee file outlived its command");
}

/// A POSIX bash command travels through the environment, not argv.
#[tokio::test]
async fn a_bash_command_is_delivered_through_the_environment() {
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.shell = Arc::new(FixedShell("/bin/bash".into()));
    let shell = ShellTool::new(ExecRuntime::new(config));
    shell.call(&ctx(&rig, "b1"), serde_json::json!({"command": "echo hi", "background": true})).await.unwrap();
    let (spec, env) = rig.processes.seen.lock().unwrap()[0].clone();
    let CommandSpec::Shell { script, shell: Some(path) } = spec else { panic!("{spec:?}") };
    assert_eq!(path, "/bin/bash");
    assert_eq!(script, "eval \"${MIXDOG_SHELL_SCRIPT?mixdog: shell script was not delivered to the child}\"");
    assert!(env.set.contains(&("MIXDOG_SHELL_SCRIPT".to_owned(), "echo hi".to_owned())));
}
