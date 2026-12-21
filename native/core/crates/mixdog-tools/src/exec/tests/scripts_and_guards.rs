//! Script delivery, the hand-off prelude and the shell argument guards.

use super::*;

/// The bootstrap runs a script only when all of it arrived: an input that ends after half of the script (a pipe that broke
/// part way) runs nothing of it, not even the statement the half carries whole, and exits 1; the whole script runs.
#[cfg(windows)]
#[test]
fn the_bootstrap_runs_nothing_of_a_script_that_arrived_in_part() {
    let dir = tempfile::tempdir().unwrap();
    let marker = dir.path().join("first-half-ran");
    let script = format!("New-Item -ItemType File -Path '{}' | Out-Null\n# {}\nWrite-Output whole", marker.display(), "x".repeat(400));
    let framed = super::super::invocation::frame_powershell_script(&script);
    let run = |input: &str| bootstrapped_powershell(&input);
    let half = &framed[..framed.len() / 2];
    assert!(half.contains("Out-Null\n# x"), "the half carries the first statement whole");
    let cut = run(half);
    assert!(!marker.exists(), "the first half of a script that arrived in part ran");
    assert_eq!(cut.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&cut.stderr).trim(), "the command arrived incomplete and was not run");
    assert_eq!(String::from_utf8_lossy(&cut.stdout), "");
    let whole = run(&framed);
    assert!(marker.exists(), "the whole script ran");
    assert_eq!((whole.status.code(), String::from_utf8_lossy(&whole.stdout).trim()), (Some(0), "whole"));
}

/// The hand-off prelude gives PowerShell the scratch directory and the working directory as they are, whatever quotes
/// and scripts their names hold, and carries them in the clear.
#[cfg(windows)]
#[test]
fn the_hand_off_prelude_sets_paths_with_quotes_of_every_kind_in_the_clear() {
    let dir = tempfile::tempdir().unwrap();
    let cwd = dir.path().join("it's \u{2018}a\u{2019} \u{201a}b\u{201b} 한글 $x `y");
    std::fs::create_dir(&cwd).unwrap();
    let cwd = cwd.to_string_lossy().into_owned();
    let env = mixdog_core_api::domain::process::EnvSpec {
        inherit: true,
        set: vec![("TEMP".to_owned(), cwd.clone())],
        remove: vec!["TMP".to_owned(), "TMPDIR".to_owned()],
    };
    let prelude = super::super::standby::hand_off_prelude(&env, &cwd);
    assert!(prelude.contains("한글"), "{prelude}");
    let script = format!(
        "{prelude}[Console]::Out.Write($env:TEMP + \"`n\" + (Get-Location).Path + \"`n\" + [System.Environment]::CurrentDirectory + \"`n\" + [string]$env:TMP)"
    );
    let output = bootstrapped_powershell(&super::super::invocation::frame_powershell_script(&script));
    assert_eq!(String::from_utf8_lossy(&output.stderr), "");
    // `TEMP` is read back as set; the location and process directory are the long form of a name a runner holds in 8.3 form.
    let long = mixdog_workspace::pathguard::canonical(std::path::Path::new(&cwd)).unwrap().to_string_lossy().into_owned();
    assert_eq!(String::from_utf8_lossy(&output.stdout), format!("{cwd}\n{long}\n{long}\n"));
}

/// `guardShell` (`arg-guard.mjs`): the texts Node refuses a malformed shell call with, and the over-long `wait_ms`
/// it cuts to the maximum instead of refusing.
#[test]
fn the_shell_argument_guard_answers_with_the_texts_of_the_argument_guard() {
    let refusal = |args: JsonValue| shell::guard_shell_args(args).unwrap_err();
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "shell": "bash"})),
        "Error: shell arg \"shell\" is unsupported; use only command, cwd, timeout_ms, wait_ms, and background"
    );
    assert_eq!(refusal(serde_json::json!({"command": "ls", "cwd": " "})), "Error: shell arg \"cwd\" must be a non-empty string (got string)");
    assert_eq!(refusal(serde_json::json!({"command": "ls", "background": "yes"})), "Error: shell arg \"background\" must be a boolean (got string)");
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "wait_ms": 999})),
        "Error: shell arg \"wait_ms\" must be an integer from 1000 to 600000, e.g. wait_ms:120000 (got 999)"
    );
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "wait_ms": 1500.5})),
        "Error: shell arg \"wait_ms\" must be an integer from 1000 to 600000, e.g. wait_ms:120000 (got 1500.5)"
    );
    assert!(refusal(serde_json::json!({"command": "ls", "wait_ms": 0})).contains("must be an integer from 1000"));
    assert_eq!(refusal(serde_json::json!({})), "Error: shell requires \"command\"");
    assert_eq!(refusal(serde_json::json!({"command": 3})), "Error: shell arg \"command\" must be a string (got number)");
    assert_eq!(refusal(serde_json::json!({"command": ""})), "Error: shell arg \"command\" must be a non-empty string");
    assert_eq!(refusal(serde_json::json!({"command": "ls", "timeout_ms": -1})), "Error: shell arg \"timeout_ms\" must be a non-negative integer (got number)");
    assert_eq!(refusal(serde_json::json!([1])), "Error: shell arguments must be an object (got array)");
    assert_eq!(refusal(JsonValue::Null), "Error: shell requires arguments object (got null)");

    // An empty list is left as sent (`normalizeStringListArgs` keeps it) and so is refused as an unknown key.
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "path": []})),
        "Error: shell arg \"path\" is unsupported; use only command, cwd, timeout_ms, wait_ms, and background"
    );
    // Nulls mean "not sent", a list of blanks is dropped before the key is checked, and a long wait is clamped.
    let ok = shell::guard_shell_args(serde_json::json!({"command": "ls", "cwd": null, "path": ["", null], "wait_ms": 9_999_999, "timeout_ms": 5000})).unwrap();
    assert_eq!(ok, serde_json::json!({"command": "ls", "wait_ms": 600000, "timeout_ms": 5000}));
}

/// A foreign shell name refuses `workdir` like the shell itself instead of dropping it and running in the session directory;
/// `cwd` still reaches the spawn.
#[tokio::test]
async fn foreign_shells_reject_workdir_before_spawn_and_honor_cwd() {
    let rig = rig();
    let tools = ForeignShellTool::of(&Arc::new(ShellTool::new(rig.runtime.clone())));
    for tool in &tools {
        let err = tool.call(&ctx(&rig, "wrong-dir"), serde_json::json!({"command": "echo hi", "workdir": "sub"})).await.unwrap_err();
        assert!(matches!(err.code, ToolErrorCode::InvalidArgs { .. }));
        assert!(err.message_for_model.contains("workdir") && err.message_for_model.contains("cwd"));
    }
    assert!(rig.processes.seen.lock().unwrap().is_empty());

    let sub = rig.dir.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    for tool in &tools {
        let mut call = ctx(&rig, &tool.spec().name);
        call.files = Arc::new(mixdog_workspace::localfs::LocalFileService::new());
        tool.call(&call, serde_json::json!({"command": "echo hi", "cwd": "sub", "description": "greet"})).await.unwrap();
        assert_eq!(rig.processes.cwds.lock().unwrap().last().unwrap().as_path(), sub);
    }
}

/// The shell and its foreign names (`bash`, `run`) classify a GitHub write the command runs with `gh` for the outbound gate of
/// bots and runs alone (never for every session), failing closed so a mention of one asks too, and no other command: a read,
/// a call without a command.
#[tokio::test]
async fn the_shell_and_its_foreign_names_classify_a_gh_write_for_the_outbound_gate() {
    use mixdog_core_api::domain::approval::ActionKind;
    let rig = rig();
    let shell = Arc::new(ShellTool::new(rig.runtime.clone()));
    let tools: Vec<Arc<dyn Tool>> = std::iter::once(shell.clone() as Arc<dyn Tool>).chain(ForeignShellTool::of(&shell)).collect();
    for tool in &tools {
        let name = tool.spec().name.clone();
        let kind = |command: &str| tool.bot_outbound_kind(&serde_json::json!({ "command": command, "cwd": "repo" }));
        assert_eq!(tool.outbound_kind(&serde_json::json!({ "command": "gh pr merge 7" })), None, "{name}: no classification for every session");
        assert_eq!(kind("gh issue comment 3 -b thanks"), Some(ActionKind::Comment), "{name}");
        assert_eq!(kind("gh pr review 7 --approve"), Some(ActionKind::Review), "{name}");
        assert_eq!(kind("gh pr merge 7 --squash"), Some(ActionKind::Delete), "{name}");
        assert_eq!(kind("gh api -X DELETE repos/o/r/releases/5"), Some(ActionKind::Delete), "{name}");
        for other in ["gh pr view 7", "gh run list", "git status", "npm test"] {
            assert_eq!(kind(other), None, "{name}: {other}");
        }
        assert_eq!(kind("echo 'gh pr merge 7'"), Some(ActionKind::Delete), "{name}: a mention asks");
        assert_eq!(tool.bot_outbound_kind(&serde_json::json!({})), None, "{name}");
    }
}

/// On a Windows PowerShell host the shell and its `run` name read the command as PowerShell does; its `bash` name, which runs in
/// bash only where one resolves, reads it both ways. A write hidden from either reading is outbound everywhere; a help request
/// excuses one only where every reading sees it.
#[tokio::test]
async fn a_powershell_host_classifies_a_gh_write_as_its_shell_reads_it() {
    use mixdog_core_api::domain::approval::ActionKind::Delete;
    let rig = rig();
    let mut config = rig.runtime.config.clone_for_test();
    config.windows = true;
    config.powershell = true;
    let shell = Arc::new(ShellTool::new(ExecRuntime::new(config)));
    let foreign = ForeignShellTool::of(&shell);
    let (bash, run) = (&foreign[0], &foreign[1]);
    assert_eq!((bash.spec().name.as_str(), run.spec().name.as_str()), ("bash", "run"));
    let kind = |tool: &dyn Tool, command: &str| tool.bot_outbound_kind(&serde_json::json!({ "command": command }));
    // PowerShell passes `--help` to gh as a flag of its own; a POSIX shell reads the backtick as a substitution.
    let powershell_help = "gh pr merge 7 `--help";
    for (tool, help_kind) in [(shell.as_ref() as &dyn Tool, None), (run.as_ref(), None), (bash.as_ref(), Some(Delete))] {
        let name = tool.spec().name.clone();
        assert_eq!(kind(tool, powershell_help), help_kind, "{name}");
        assert_eq!(kind(tool, "echo \"a`\" # \"; gh pr merge 7"), Some(Delete), "{name}");
        assert_eq!(kind(tool, "echo \"\\\" #\"; gh pr merge 7"), Some(Delete), "{name}");
        assert_eq!(kind(tool, "gh pr view 7"), None, "{name}");
    }
}
