//! The stop of a composed core and the program a finished shell command of a session left running.

use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::ids::ThreadId;
use serde_json::json;

use super::*;

const OWNER: &str = "sess_owner";

/// Runs `command` in the shell tool of session [`OWNER`]; the pid it prints as `CHILD=<pid>`.
async fn child_of(core: &ComposedCore, dir: &Path, command: &str) -> u32 {
    let tokens = mixdog_rt::testing::tokens();
    let tool = core.real.tool_pool.iter().find(|tool| tool.spec().name == "shell").expect("the composed core has the shell tool");
    let ctx = ToolContext {
        call_id: mixdog_protocol::ToolCallId::from("call-1"),
        thread_id: ThreadId::from(OWNER),
        turn_id: mixdog_protocol::TurnId::from("r"),
        tool: "shell".into(),
        cwd: mixdog_core_api::domain::common::AbsPath::new(dir.to_owned()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: mixdog_rt::CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: core.file_service.clone(),
        processes: Arc::new(core.local_processes().clone()),
        options: Default::default(),
        review: Some(core.real.turn_review.clone()),
    };
    let out = tool.call(&ctx, json!({ "command": command })).await.expect("the command runs");
    let text: String = out.parts.iter().filter_map(|part| if let ToolPart::Text(text) = part { Some(text.as_str()) } else { None }).collect();
    assert!(text.contains("left descendants running"), "{text}");
    let printed = text.split("CHILD=").nth(1).expect("the command prints its child");
    printed.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap()
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test cleanup on the test thread")]
fn end(pid: u32) {
    let pid = pid.to_string();
    let (program, args) = if cfg!(windows) { ("taskkill", ["/F", "/PID", &pid]) } else { ("kill", ["-s", "KILL", &pid]) };
    let _ = std::process::Command::new(program).args(args).output();
}

async fn child_runs_after_the_stop(keeps: bool) -> bool {
    let dir = tempfile::tempdir().unwrap();
    super::bot_send_tests::seed_bot(dir.path(), "http://127.0.0.1:9");
    let (core, _) = super::bot_send_tests::composed(dir.path()).await;
    if keeps {
        core.keep_leftovers(Vec::new());
    }
    super::bot_send_tests::create_chat(&core, dir.path(), OWNER).await;
    let command = if cfg!(windows) {
        "$p = Start-Process ping -ArgumentList '-n','90','127.0.0.1' -PassThru -WindowStyle Hidden; Write-Output \"CHILD=$($p.Id)\""
    } else {
        "sleep 90 >/dev/null 2>&1 & echo CHILD=$!"
    };
    let child = child_of(&core, dir.path(), command).await;
    let runs = || mixdog_launch::process::start_mark(child).is_ok_and(|mark| mark.is_some());
    let ran = runs();
    let stuck = super::bot_send_tests::diagnosed_stop(&core).await;
    let runs = runs();
    if runs {
        end(child);
    }
    assert!(ran && stuck.is_empty(), "{stuck:?}");
    runs
}

/// The stop closes the session whose command left the program, which ends a session's processes at any other time.
#[test]
fn the_stop_leaves_what_a_finished_command_left_when_told_to_keep_it() {
    crate::compose_test_support::on_marked_runtime(async {
        assert!(child_runs_after_the_stop(true).await);
    });
}

#[test]
fn the_stop_of_a_core_not_told_so_ends_it() {
    crate::compose_test_support::on_marked_runtime(async {
        assert!(!child_runs_after_the_stop(false).await);
    });
}
