//! Elevation approval, the stoppable list, a stalled turn's reap and covered commands.

use super::*;

fn elevation_commands() -> Vec<(String, String)> {
    let message = |rule: &str| {
        format!(
            "Error: command requires user approval for elevation — Command requests elevated privileges [rule elevation: \"{rule}\"]; no approval was granted for this call"
        )
    };
    [
        ("Start-Process powershell -Verb RunAs", "Start-Process powershell -Verb RunAs"),
        ("start-process notepad -verb runas", "start-process notepad -verb runas"),
        ("Start-Process notepad -Verb:RunAs", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:'RunAs'", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb:\"RunAs\"", "Start-Process notepad -Verb:RunAs"),
        ("Start-Process notepad -Verb 'RunAs'", "Start-Process notepad -Verb RunAs"),
    ]
    .into_iter()
    .map(|(command, matched)| (command.to_owned(), message(matched)))
    .collect()
}

/// An elevation request is refused with its rule when the runtime does not approve the call, and runs when it does
/// (the default: the OS prompt).
#[tokio::test]
async fn an_unapproved_elevation_is_refused_with_its_rule_and_never_spawned() {
    let commands = elevation_commands();
    assert_eq!(commands.len(), 6);
    let rig = rig_with(Arc::new(RefuseElevation));
    for (i, (command, message)) in commands.iter().enumerate() {
        let err = rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await.unwrap_err();
        assert_eq!(err.message_for_model, message.replacen("Error: ", "Error: [shell-tool-failed] ", 1), "{command:?}");
    }
    assert!(rig.processes.senders.lock().unwrap().is_empty());

    let rig = rig_with(Arc::new(OsPromptElevation));
    for (i, (command, _)) in commands.iter().enumerate() {
        let out = body(rig.shell.call(&ctx(&rig, &format!("e{i}")), serde_json::json!({"command": command, "background": true})).await);
        assert!(!out.contains("requires user approval"), "{command:?}: {out}");
        assert!(out.contains("\nstarted in the background") || out.starts_with("[exit code: 0]"), "{command:?}: {out}");
    }
}

#[tokio::test]
async fn a_real_echo_answers_its_exit_code_and_its_output() {
    let rig = real_rig();
    let text = body(rig.shell.call(&ctx(&rig, "r1"), serde_json::json!({"command": "echo golden-out"})).await);
    assert_eq!(text, "[exit code: 0]\n\ngolden-out\n");
}

/// The watchdog's stop of a turn ends the shells the turn started (at or after its ask, its own session's only)
/// without waiting, and the handoff splits them into confirmed gone and still stopping. A kill that cannot be sent is an
/// unconfirmed kill.
#[tokio::test]
async fn a_stalled_turns_reap_stops_and_splits_the_shells_of_the_turn() {
    use std::sync::atomic::Ordering::SeqCst;
    let names =
        |value: &JsonValue| -> std::collections::BTreeSet<String> { value.as_array().unwrap().iter().map(|id| id.as_str().unwrap().to_owned()).collect() };
    // Four jobs of the turn's session started 20 s, 3 s, 1 s and 0 s before the clock's reading, and one of another session.
    let jobs = serde_json::json!([
        {"id": "old", "startedOffset": -20000}, {"id": "mine-a", "startedOffset": -3000}, {"id": "mine-b", "startedOffset": -1000},
        {"id": "mine-c", "startedOffset": 0}, {"id": "theirs", "startedOffset": -1000, "session": "sess_other"}
    ]);
    let cases = serde_json::json!([
        {"name": "a confirmed kill is stopped", "kill": "confirmed", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "an unconfirmed kill is still stopping", "kill": "unconfirmed", "askOffset": -5000, "stopped": [], "stopping": ["mine-a", "mine-b", "mine-c"], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a job without a kill outcome is stopped once gone", "kill": "none", "askOffset": -5000, "stopped": ["mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["mine-a", "mine-b", "mine-c"]},
        {"name": "a turn that started after every job stops none", "kill": "confirmed", "askOffset": 1000, "stopped": [], "stopping": [], "cancelled": []},
        {"name": "a turn that started before every job stops all of its session", "kill": "confirmed", "askOffset": -100000, "stopped": ["old", "mine-a", "mine-b", "mine-c"], "stopping": [], "cancelled": ["old", "mine-a", "mine-b", "mine-c"]},
    ]);
    for case in cases.as_array().unwrap() {
        let case = &{
            let mut case = case.clone();
            case["session"] = "sess_turn".into();
            case["jobs"] = jobs.clone();
            case
        };
        let name = case["name"].as_str().unwrap();
        let rig = rig();
        let clock = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut config = rig.runtime.config.clone_for_test();
        config.now_ms = {
            let clock = clock.clone();
            Arc::new(move || clock.load(SeqCst))
        };
        let runtime = ExecRuntime::new(config);
        let shell = ShellTool::new(runtime.clone());
        let control = ShellControl::new(runtime.clone(), rig.manager.clone());
        let owner = ThreadId::from(case["session"].as_str().unwrap());
        let now = 1_000_000_i64;
        for job in case["jobs"].as_array().unwrap() {
            clock.store((now + job["startedOffset"].as_i64().unwrap()) as u64, SeqCst);
            let mut call = ctx(&rig, job["id"].as_str().unwrap());
            call.thread_id = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
        }
        rig.processes.refuse_kill.store(case["kill"] == "unconfirmed", SeqCst);
        control.reap_since(&owner, (now + case["askOffset"].as_i64().unwrap()) as u64);
        let reaped = names(&case["cancelled"]);
        if case["kill"] != "unconfirmed" {
            for id in &reaped {
                let job = runtime.get(&owner, &format!("task-{id}")).unwrap();
                job.settled().await;
            }
        }
        for job in case["jobs"].as_array().unwrap() {
            let id = job["id"].as_str().unwrap();
            let session = ThreadId::from(job["session"].as_str().unwrap_or(owner.as_str()));
            let running = runtime.get(&session, &format!("task-{id}")).unwrap().is_running();
            let held = control.tasks().get(&format!("task-{id}")).unwrap().termination_unconfirmed;
            assert_eq!(!(running && !held), reaped.contains(id), "{name}: {id} stopped or held");
        }
        let (stopped, stopping) = control.take_reaped(&owner);
        let strip = |ids: Vec<String>| ids.into_iter().map(|id| id.trim_start_matches("task-").to_owned()).collect::<std::collections::BTreeSet<_>>();
        assert_eq!(strip(stopped), names(&case["stopped"]), "{name}: stopped");
        assert_eq!(strip(stopping), names(&case["stopping"]), "{name}: stopping");
        assert!(control.take_reaped(&owner).0.is_empty(), "{name}: the list is handed out once");
    }
}
