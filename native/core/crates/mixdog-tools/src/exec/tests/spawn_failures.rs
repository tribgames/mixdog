//! Spawn timeouts and errors, and PowerShell's bootstrap output.

use super::*;

/// Regression for #428: a shell spawn stalled before the child runs (`Stage::Joined` before
/// `ResumeThread` on Windows; pre-`cmd.spawn()` `launch_window` on Unix — Unix `cmd.spawn()`
/// itself cannot be abandoned mid-call) must honour `timeout_ms`, name the chosen shell and the
/// Settings option in the error, release its foreground admission slot, and leave no process
/// behind when the stall unblocks.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stalled_spawn_honours_timeout_before_child_runs() {
    struct ReleaseWindow(fn());
    impl Drop for ReleaseWindow {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    // cmd.exe, not the default PowerShell: its fast start would otherwise hide a child that runs before its spawn is abandoned.
    let config = mixdog_spawn::ProcessConfig {
        default_shell: if cfg!(windows) { "cmd.exe".to_owned() } else { "/bin/sh".to_owned() },
        ..mixdog_spawn::ProcessConfig::default()
    };
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, config));
    rig.manager = local_pm.clone();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    let marker = rig.dir.path().join("late-child-ran.txt");
    let command = if cfg!(windows) { format!("echo ran > \"{}\"", marker.display()) } else { format!("echo ran > '{}'", marker.display()) };

    #[cfg(windows)]
    let (arm, wait_entered, release): (fn(), fn(), fn()) =
        (mixdog_spawn::testing::arm_joined_window, mixdog_spawn::testing::wait_joined_window_entered, mixdog_spawn::testing::release_joined_window);
    #[cfg(not(windows))]
    let (arm, wait_entered, release): (fn(), fn(), fn()) =
        (mixdog_spawn::testing::arm_launch_window, mixdog_spawn::testing::wait_launch_window_entered, mixdog_spawn::testing::release_launch_window);

    arm();
    let guard = ReleaseWindow(release);
    let c = ctx(&rig, "hang-timeout");
    let shell = ShellTool::new(rig.runtime.clone());
    let call = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": command, "timeout_ms": 200})).await });

    tokio::task::spawn_blocking(wait_entered).await.unwrap();
    let err = tokio::time::timeout(std::time::Duration::from_secs(3), call)
        .await
        .expect("hanging spawn must honour timeout_ms instead of blocking indefinitely")
        .expect("shell task joined")
        .expect_err("timed-out spawn must return an error");
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: false }), "unexpected error code: {:?}", err.code);
    assert!(err.message_for_model.contains("[spawn failed]"), "{}", err.message_for_model);
    assert!(err.message_for_model.contains("/bin/sh"), "{}", err.message_for_model);
    assert!(err.message_for_model.contains("200ms"), "{}", err.message_for_model);
    assert!(!err.message_for_model.contains("system shell in Settings"), "the setting does not choose /bin/sh: {}", err.message_for_model);
    assert_eq!(pool.active(), 0, "foreground shell slot must be released on spawn timeout");

    // Simulate the stalled start finally unblocking after the caller already timed out.
    drop(guard);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while local_pm.live() > 0 {
        assert!(tokio::time::Instant::now() < deadline, "late-returning child was left alive after spawn timeout");
        mixdog_rt::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), local_pm.shutdown()).await.expect("shutdown settled");
    if cfg!(windows) {
        assert_eq!(outcome, mixdog_spawn::ShutdownOutcome::Clean);
    }
    assert!(!marker.exists(), "an abandoned child must not run after its spawn timed out");
}

#[test]
fn shell_spawn_errors_name_program_and_settings_option() {
    let alias = r"C:\Users\me\AppData\Local\Microsoft\WindowsApps\pwsh.EXE";
    let timed_out = super::super::shell::start_failure(
        super::super::jobs::StartError::TimedOut { timeout_ms: 5_000, program: Some(alias.to_owned()), is_shell: true },
        alias,
    );
    assert!(timed_out.message_for_model.contains(alias), "{}", timed_out.message_for_model);
    assert!(timed_out.message_for_model.contains("5000ms"), "{}", timed_out.message_for_model);
    // The setting chooses the PowerShell program on Windows only.
    let hinted = |message: &str| message.contains("system shell in Settings") == cfg!(windows);
    assert!(hinted(&timed_out.message_for_model), "{}", timed_out.message_for_model);

    let refused = super::super::shell::start_failure(
        super::super::jobs::StartError::Spawn {
            error: ProcessError::PermissionDenied { program: alias.to_owned(), os_code: Some(5) },
            program: Some(alias.to_owned()),
            is_shell: true,
        },
        alias,
    );
    assert!(refused.message_for_model.contains(alias), "{}", refused.message_for_model);
    assert!(hinted(&refused.message_for_model), "{}", refused.message_for_model);

    let io_failed = super::super::shell::start_failure(
        super::super::jobs::StartError::Spawn { error: ProcessError::Io { os_code: Some(1920) }, program: Some(alias.to_owned()), is_shell: true },
        alias,
    );
    assert!(io_failed.message_for_model.contains(alias), "{}", io_failed.message_for_model);
    assert!(hinted(&io_failed.message_for_model), "{}", io_failed.message_for_model);
}

/// Regression for #428: a user stop (`ctx.cancel`) must end a shell spawn that does not return
/// and kill the child if it already started on the spawn worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hanging_spawn_honours_user_cancel_and_leaves_no_process_behind() {
    struct ReleaseWindow(fn());
    impl Drop for ReleaseWindow {
        fn drop(&mut self) {
            (self.0)();
        }
    }

    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    rig.manager = local_pm.clone();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    mixdog_spawn::testing::arm_answer_window();
    let guard = ReleaseWindow(mixdog_spawn::testing::release_answer_window);
    let c = ctx(&rig, "hang-cancel");
    let cancel = c.cancel.clone();
    let shell = ShellTool::new(rig.runtime.clone());
    // Not a leading sleep, which the call guard refuses before any spawn.
    let mut call = tokio::spawn(async move { shell.call(&c, serde_json::json!({"command": format!("echo begin; {LONG_SLEEP}")})).await });

    let (entered, mut parked) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        mixdog_spawn::testing::wait_answer_window_entered();
        let _ = entered.send(());
    });
    tokio::select! {
        _ = &mut parked => {}
        ended = &mut call => panic!("the call ended before its spawn was answered: {:?}", ended.map(|result| result.map(|_| ()).map_err(|error| error.message_for_model))),
    }
    cancel.cancel();

    let err = tokio::time::timeout(std::time::Duration::from_secs(3), call)
        .await
        .expect("hanging spawn must honour user cancellation instead of blocking indefinitely")
        .expect("shell task joined")
        .expect_err("cancelled spawn must return an error");
    assert_eq!(err.code, ToolErrorCode::Cancelled);
    assert_eq!(pool.active(), 0, "foreground shell slot must be released on spawn cancel");

    // Release the spawn worker; the already-started child must be killed and reaped.
    drop(guard);
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while local_pm.live() > 0 {
        assert!(tokio::time::Instant::now() < deadline, "started child was left alive after spawn cancellation");
        mixdog_rt::time::sleep(std::time::Duration::from_millis(15)).await;
    }
    let outcome = tokio::time::timeout(std::time::Duration::from_secs(5), local_pm.shutdown()).await.expect("shutdown settled");
    if cfg!(windows) {
        assert_eq!(outcome, mixdog_spawn::ShutdownOutcome::Clean);
    }
}

/// Finding 1: PowerShell bootstrap and filter-tee rewrite preserve formatted output and native exit codes.
#[cfg(windows)]
#[test]
fn powershell_bootstrap_preserves_formatted_output_and_native_exit_code() {
    let run = |setup: &str, body: &str| bootstrapped_powershell(&super::super::invocation::frame_powershell_with_setup(setup, body));

    let out = run("", r"Get-Item C:\Windows | Select-Object Name; cmd /c exit 4");
    assert_eq!(out.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(String::from_utf8_lossy(&out.stdout).contains("Windows"), "stdout: {}", String::from_utf8_lossy(&out.stdout));

    let guided = run("", r#"Get-Item C:\Windows | Select-Object Name; cmd /c exit 4; if ($LASTEXITCODE) { return }; "after""#);
    assert_eq!(guided.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&guided.stderr));
    let guided_out = String::from_utf8_lossy(&guided.stdout);
    assert!(guided_out.contains("Windows") && !guided_out.contains("after"), "stdout: {guided_out}");

    let dir = tempfile::tempdir().unwrap();
    let tmp = dir.path().to_string_lossy().into_owned();
    let ok_plan = super::super::invocation::build_powershell_filter_tee_plan(
        r"Get-ChildItem C:\Windows -Directory | Select-Object -First 2 Name",
        "11223344",
        &tmp,
        '\\',
    )
    .expect("recognised filter pipeline");
    let tee_ok = run("", &ok_plan.command);
    assert_eq!(tee_ok.status.code(), Some(0), "stderr: {}", String::from_utf8_lossy(&tee_ok.stderr));
    assert!(String::from_utf8_lossy(&tee_ok.stdout).contains("Name"), "stdout: {}", String::from_utf8_lossy(&tee_ok.stdout));

    let fail_plan = super::super::invocation::build_powershell_filter_tee_plan(r#"cmd /c "echo boom & exit 4" | Select-String nope"#, "55667788", &tmp, '\\')
        .expect("recognised failing pipeline");
    let tee_fail = run("", &fail_plan.command);
    assert_eq!(tee_fail.status.code(), Some(4), "stderr: {}", String::from_utf8_lossy(&tee_fail.stderr));
    let raw_tee = std::fs::read(&fail_plan.tee_path).unwrap();
    let utf16 = raw_tee.starts_with(&[0xff, 0xfe]);
    let decoded = super::super::invocation::decode_tee_capture(if utf16 { &raw_tee[2..] } else { &raw_tee }, utf16).unwrap_or_default();
    assert!(decoded.contains("boom"), "tee: {decoded}");
}

/// Finding 9: setup code runs in its own scriptblock so errors in a one-line user command report line 1.
#[cfg(windows)]
#[test]
fn powershell_error_in_one_line_command_reports_line_one() {
    let setup = super::super::invocation::render_powershell_skill_function(&skill_runtime());
    let out = bootstrapped_powershell(&super::super::invocation::frame_powershell_with_setup(&setup, "1 / 0"));
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("At line:1"), "expected line 1 in stderr: {stderr}");
}
