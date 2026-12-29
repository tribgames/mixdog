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
    let scratch = session_scratch_dir(&data, "t").unwrap();
    let temp = CommandTemp::of(&mixdog_fsio::Unlaned, &scratch).unwrap().dir();
    assert_eq!(temp.parent(), Some(&*scratch));
    let env = rig.processes.seen.lock().unwrap()[0].1.clone();
    for name in ["TEMP", "TMP", "TMPDIR"] {
        assert_eq!(env.set.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str()), temp.to_str(), "{name}");
    }
    assert!(temp.is_dir());
    assert_eq!(env.set.iter().find(|(key, _)| key == "MIXDOG_SCRATCH").map(|(_, value)| value.as_str()), scratch.to_str());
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
    let mut waiting = Box::pin(uses.enter(&owner, "/work"));
    let polled = before.while_unused(|| waiting.as_mut().now_or_never().is_some());
    assert_eq!(polled, Some(false), "it waits");
    let running = waiting.await;
    assert!(before.while_unused(|| ()).is_none(), "a command runs");
    drop(running);
    assert!(before.while_unused(|| ()).is_none(), "one ran since the look at TEMP");
    drop(before);
    assert!(rig.runtime.watch_temp(&owner).while_unused(|| ()).is_some());
}

/// A command that ran when the sweep began to look, and ended before it was done, wrote what the sweep did not see.
#[tokio::test]
async fn a_command_that_ends_during_the_look_at_temp_keeps_it() {
    let rig = rig();
    let owner = ThreadId::from("t");
    let running = rig.runtime.temp_uses.enter(&owner, "/work").await;
    let watch = rig.runtime.watch_temp(&owner);
    drop(running);
    assert!(watch.while_unused(|| ()).is_none());
}

/// A command of any session uses the scratch folder its working folder lies in, however the path is written.
#[tokio::test]
async fn a_command_of_another_session_uses_the_folder_it_works_in() {
    let rig = rig();
    let (owner, lead) = (ThreadId::from("t"), ThreadId::from("lead"));
    let scratch = session_scratch_dir(&rig.dir.path().join("data"), "t").unwrap();
    let within = scratch.join("copy");
    std::fs::create_dir_all(&within).unwrap();
    let free = || rig.runtime.watch_temp(&owner).while_unused(|| ()).is_some();

    let before = rig.runtime.watch_temp(&owner);
    let uses = &rig.runtime.temp_uses;
    let spelled = within.to_string_lossy().replace('\\', "/").to_uppercase();
    let mut waiting = Box::pin(uses.enter(&lead, &spelled));
    assert_eq!(before.while_unused(|| waiting.as_mut().now_or_never().is_some()), Some(false), "it waits");
    let foreground = waiting.await;
    assert!(!free());
    drop(foreground);
    drop(before);
    assert!(free());

    let mut call = ctx(&rig, "b1");
    (call.thread_id, call.cwd) = (lead.clone(), AbsPath::new(&within).unwrap());
    rig.shell.call(&call, serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert!(rig.runtime.may_use_temp(&owner) && !free(), "a background command works in it");
    assert!(rig.runtime.watch_temp(&ThreadId::from("other")).while_unused(|| ()).is_some());
    let mut stop = ctx(&rig, "b2");
    stop.thread_id = lead;
    rig.task.call(&stop, serde_json::json!({"action": "cancel", "task_id": "task-b1"})).await.unwrap();
    unused(&rig.runtime).await;
}

/// A folder that was there before is not this app's, whatever it is named.
#[test]
fn temp_is_created_under_a_name_nothing_had() {
    let lane = mixdog_fsio::Unlaned;
    let dir = tempfile::tempdir().unwrap();
    let folder = dir.path().join("s.1");
    for taken in ["t0001", "t0002x"] {
        std::fs::create_dir_all(folder.join(taken)).unwrap();
    }
    assert!(CommandTemp::of(&lane, &folder).is_none());
    let mut names = ["t0001", "t0002", "t0003"].into_iter().map(str::to_owned);
    let made = CommandTemp::ensure_named(&lane, &folder, || names.next().unwrap()).unwrap();
    assert_eq!((made.dir(), made.taken_out()), (folder.join("t0003"), folder.join("t0003x")));
    assert!(!folder.join("t0002").exists(), "a name taken in part leaves nothing");
    std::fs::remove_dir_all(made.dir()).unwrap();
    let again = CommandTemp::ensure(&lane, &folder).unwrap();
    assert_eq!(again.dir(), made.dir(), "it keeps its name");
    assert!(again.dir().is_dir());
}

#[test]
fn when_an_entry_was_first_seen_is_kept_until_it_goes() {
    let lane = mixdog_fsio::Unlaned;
    let dir = tempfile::tempdir().unwrap();
    CommandTemp::ensure(&lane, dir.path()).unwrap();
    let at = |secs: u64| std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    let seen = |names: &[&str], now: u64| {
        let names: Vec<String> = names.iter().map(|name| (*name).to_owned()).collect();
        CommandTemp::of(&lane, dir.path()).unwrap().seen(&lane, &names, at(now)).into_iter().collect::<Vec<_>>()
    };
    assert_eq!(seen(&["a"], 10), [("a".to_owned(), at(10))]);
    assert_eq!(seen(&["a", "b"], 20), [("a".to_owned(), at(10)), ("b".to_owned(), at(20))]);
    assert_eq!(seen(&["b"], 30), [("b".to_owned(), at(20))]);
    assert_eq!(seen(&["a"], 40), [("a".to_owned(), at(40))]);
}
