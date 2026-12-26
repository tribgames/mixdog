//! The TEMP of a session's commands: where it is, and who uses it.

use futures::FutureExt as _;

use super::*;

/// Resolves once nothing of thread `t` uses its TEMP.
async fn unused(runtime: &Arc<ExecRuntime>) {
    let owner = ThreadId::from("t");
    let free = async {
        while runtime.watch_temp(&owner).while_unused(|| ()).is_none() {
            mixdog_rt::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(20), free).await.expect("TEMP falls free");
}

#[tokio::test]
async fn a_commands_temp_is_a_folder_below_what_the_session_keeps() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    let data = rig.dir.path().join("data");
    let temp = session_scratch_dir(&data, "t").unwrap().join("cmd-temp");
    assert_eq!(session_temp_dir(&data, "t"), Some(temp.clone()));
    let env = rig.processes.seen.lock().unwrap()[0].1.clone();
    for name in ["TEMP", "TMP", "TMPDIR"] {
        assert_eq!(env.set.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()), temp.to_str(), "{name}");
    }
    assert!(temp.is_dir());
}

#[tokio::test]
async fn temp_is_in_use_while_a_background_job_lives() {
    let rig = rig();
    let owner = ThreadId::from("t");
    background_of(&rig, "b1", "t", "sleep 100").await;
    assert!(rig.runtime.may_use_temp(&owner));
    assert!(rig.runtime.watch_temp(&owner).while_unused(|| ()).is_none());
    let other = ThreadId::from("other");
    assert!(rig.runtime.watch_temp(&other).while_unused(|| ()).is_some(), "each session by itself");
    rig.task.call(&ctx(&rig, "b2"), serde_json::json!({"action": "cancel", "task_id": "task-b1"})).await.unwrap();
    unused(&rig.runtime).await;
}

#[tokio::test]
async fn temp_is_in_use_while_a_process_a_command_left_lives() {
    let rig = rig();
    let watch = FakeSurvivors::new(true);
    let (_shell, _task, runtime, _tracked) = survivors_rig(&rig, watch).await;
    assert!(runtime.watch_temp(&ThreadId::from("t")).while_unused(|| ()).is_none());
}

#[tokio::test]
async fn no_command_begins_while_entries_are_taken_out() {
    let rig = rig();
    let owner = ThreadId::from("t");
    let uses = &rig.runtime.temp_uses;
    let before = rig.runtime.watch_temp(&owner);
    let mut waiting = Box::pin(uses.enter(&owner));
    let polled = before.while_unused(|| waiting.as_mut().now_or_never().is_some());
    assert_eq!(polled, Some(false), "it waits");
    let running = waiting.await;
    assert!(before.while_unused(|| ()).is_none(), "a command runs");
    drop(running);
    assert!(before.while_unused(|| ()).is_none(), "one ran since the look at TEMP");
    drop(before);
    assert!(rig.runtime.watch_temp(&owner).while_unused(|| ()).is_some());
}
