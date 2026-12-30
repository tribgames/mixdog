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

/// `guardShell` (`arg-guard.mjs`): the texts Node refuses a malformed shell call with, and the over-long `wait_ms`
/// it cuts to the maximum instead of refusing.
#[test]
fn the_shell_argument_guard_answers_with_the_texts_of_the_argument_guard() {
    let refusal = |args: JsonValue| shell::guard_shell_args(args).unwrap_err();
    assert_eq!(
        refusal(serde_json::json!({"command": "ls", "shell": "bash"})),
        "Error: shell arg \"shell\" is unsupported; use only command, description, cwd, timeout_ms, wait_ms, background, and interactive"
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
        "Error: shell arg \"path\" is unsupported; use only command, description, cwd, timeout_ms, wait_ms, background, and interactive"
    );
    // Nulls mean "not sent", a list of blanks is dropped before the key is checked, and a long wait is clamped.
    let ok = shell::guard_shell_args(serde_json::json!({"command": "ls", "cwd": null, "path": ["", null], "wait_ms": 9_999_999, "timeout_ms": 5000})).unwrap();
    assert_eq!(ok, serde_json::json!({"command": "ls", "wait_ms": 600000, "timeout_ms": 5000}));
    // A description of the wrong type is dropped: it refuses no command.
    let ok = shell::guard_shell_args(serde_json::json!({"command": "ls", "description": 3})).unwrap();
    assert_eq!(ok, serde_json::json!({"command": "ls"}));
}

/// A check of a call against the schema judges it as the shell reads it, so what the shell takes passes; what it refuses is
/// judged as sent.
#[test]
fn a_loose_call_is_judged_by_what_the_shell_makes_of_it() {
    let rig = rig();
    let loose = serde_json::json!({"command": "ls", "description": 123, "cwd": null, "wait_ms": 9_999_999});
    assert_eq!(rig.shell.settled_args(&loose), serde_json::json!({"command": "ls", "wait_ms": 600000}));
    let refused = serde_json::json!({"command": 3, "cwd": null});
    assert_eq!(rig.shell.settled_args(&refused), refused);
}

/// The shell and its foreign names (`bash`, `run`) classify a GitHub write the command runs with `gh` for the outbound gate of
/// bots and runs alone (never for every session), and no other command: a read, a write only printed, a call without a command.
#[tokio::test]
async fn the_shell_and_its_foreign_names_classify_a_gh_write_for_the_outbound_gate() {
    use mixdog_core_api::domain::approval::ActionKind;
    let rig = rig();
    let shell = Arc::new(ShellTool::new(rig.runtime.clone()));
    let tools: Vec<Arc<dyn Tool>> = std::iter::once(shell.clone() as Arc<dyn Tool>).chain(ForeignShellTool::of(&shell)).collect();
    for tool in &tools {
        let name = tool.spec().name.clone();
        let judged = |command: &str, attended| tool.bot_outbound_kinds(&serde_json::json!({ "command": command, "cwd": "repo" }), attended).first().copied();
        let kind = |command: &str| judged(command, false);
        assert_eq!(tool.outbound_kind(&serde_json::json!({ "command": "gh pr merge 7" })), None, "{name}: no classification for every session");
        assert_eq!(kind("gh issue comment 3 -b thanks"), Some(ActionKind::Comment), "{name}");
        assert_eq!(kind("gh pr review 7 --approve"), Some(ActionKind::Review), "{name}");
        assert_eq!(kind("gh pr merge 7 --squash"), Some(ActionKind::Delete), "{name}");
        assert_eq!(kind("gh api -X DELETE repos/o/r/releases/5"), Some(ActionKind::Delete), "{name}");
        for other in ["gh pr view 7", "gh run list", "git status", "npm test"] {
            assert_eq!(kind(other), None, "{name}: {other}");
        }
        assert_eq!(kind("echo 'gh pr merge 7'"), None, "{name}: printed text");
        assert_eq!(kind("echo 'gh pr merge 7' | sh"), Some(ActionKind::Delete), "{name}: text a shell runs");
        let beside = "gh pr view $n # merge";
        assert_eq!((judged(beside, false), judged(beside, true)), (Some(ActionKind::Delete), None), "{name}: strict outside a bot's own chat only");
        assert_eq!(judged("gh release create v1", true), Some(ActionKind::Publish), "{name}");
        assert!(tool.bot_outbound_kinds(&serde_json::json!({}), true).is_empty(), "{name}");
    }
}

#[tokio::test]
async fn the_text_of_a_named_body_file_is_read_from_the_calls_folder() {
    let rig = rig();
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub").join("a.md"), "안녕 body").unwrap();
    let text = async |command: &str, cwd: Option<&str>, limit: usize| {
        rig.shell.outbound_text(&serde_json::json!({ "command": command, "cwd": cwd }), dir.path(), limit).await
    };
    assert_eq!(text("gh pr comment 7 --body-file a.md", Some("sub"), 100).await.as_deref(), Some("안녕 body"));
    assert_eq!(text("cd sub && gh pr comment 7 -F a.md", None, 6).await.as_deref(), Some("안녕"));
    assert_eq!(text("gh pr comment 7 -F a.md", None, 100).await, None, "no such file");
    assert_eq!(text("gh pr comment 7 -F sub", None, 100).await, None, "a folder");
}

/// On a Windows PowerShell host the shell and its `run` name read the command as PowerShell does; its `bash` name, which runs in
/// bash only where one resolves, reads it both ways. A write hidden from either reading is outbound everywhere, and an escaped
/// help flag excuses none.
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
    let kind = |tool: &dyn Tool, command: &str| tool.bot_outbound_kinds(&serde_json::json!({ "command": command }), false).first().copied();
    for tool in [shell.as_ref() as &dyn Tool, run.as_ref(), bash.as_ref()] {
        let name = tool.spec().name.clone();
        assert_eq!(kind(tool, "gh pr merge 7 `--help"), Some(Delete), "{name}");
        assert_eq!(kind(tool, "echo \"a`\" # \"; gh pr merge 7"), Some(Delete), "{name}");
        assert_eq!(kind(tool, "echo \"\\\" #\"; gh pr merge 7"), Some(Delete), "{name}");
        assert_eq!(kind(tool, "gh pr view 7"), None, "{name}");
    }
}
