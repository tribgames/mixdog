//! The folder of command logs: what a command leaves in it, whose it is, and what goes when.

use super::holds_and_notifications::exit;
use super::holds_and_notifications::printed;
use super::recovered_jobs::kept_job;
use super::*;

fn folder(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join("l")
}

/// The ids of the jobs with files of any kind in the folder, in order.
fn ids(rig: &Rig) -> Vec<String> {
    let names = std::fs::read_dir(folder(rig)).into_iter().flatten().map(|entry| entry.unwrap().file_name().into_string().unwrap());
    let ids: std::collections::BTreeSet<String> = names.map(|name| name.split('.').next().unwrap().to_owned()).collect();
    ids.into_iter().collect()
}

fn age(rig: &Rig, id: &str) {
    let then = std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 24 * 60 * 60);
    for name in ["owner.json", "stdout.log", "stderr.log"] {
        if let Ok(file) = std::fs::File::options().write(true).open(folder(rig).join(format!("{id}.{name}"))) {
            file.set_modified(then).unwrap();
        }
    }
}

/// `rig`'s tools over a runtime of its own that sees what a command leaves, and reads the time from `clock`.
fn runtime_on(rig: &mut Rig, clock: Arc<std::sync::atomic::AtomicU64>) {
    let watch = FakeSurvivors::new(true);
    watch.nothing_left.store(true, std::sync::atomic::Ordering::SeqCst);
    let now_ms = Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst));
    rig.runtime = ExecRuntime::new(ExecConfig { survivors: Some(watch), now_ms, ..rig.runtime.config.clone_for_test() });
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
}

/// Waits until a pass over the folder ended.
async fn passed(rig: &Rig) {
    rig.runtime.earlier_commands(&|_| true, &CancellationToken::new()).await.expect("every record read");
}

/// A command that ends within its call, its output whole in the result, leaves no file; one whose result cuts the output and
/// names the log leaves all of it there.
#[tokio::test]
async fn a_foreground_command_writes_files_only_for_a_log_its_result_names() {
    let mut rig = rig();
    runtime_on(&mut rig, Arc::new(golden_ms().into()));
    for command in ["echo hi", "fail", "repeat", "timeout"] {
        let _ = rig.shell.call(&ctx(&rig, command.split(' ').next().unwrap()), serde_json::json!({ "command": command })).await;
    }
    assert_eq!(ids(&rig), Vec::<String>::new());

    let rows = numbered_lines(0..400);
    let run = async { body(rig.shell.call(&ctx(&rig, "cut"), serde_json::json!({ "command": "echo done-out" })).await) };
    let feed = async {
        let job = loop {
            match rig.runtime.get(&ThreadId::from("t"), "task-cut") {
                Some(job) => break job,
                None => tokio::task::yield_now().await,
            }
        };
        printed(&rig, &job, &rows).await;
        exit(&rig, "task-cut");
    };
    let (shown, ()) = tokio::join!(run, feed);
    let log = folder(&rig).join("task-cut.stdout.log");
    assert!(shown.contains(&super::super::jobs::shown_path(&log)), "{shown}");
    assert!(std::fs::read(&log).unwrap() == rows, "the log named has the whole output");
    let record = std::fs::read_to_string(folder(&rig).join("task-cut.owner.json")).unwrap();
    assert!(record.contains(r#""state":"finished""#) && record.contains(r#""ownerSessionId":"t""#), "{record}");
}

/// Where a command outlives a killed runtime, its record says that it runs, for as long as anything of it does.
#[tokio::test]
async fn a_held_job_that_may_outlive_its_runtime_is_on_record_until_nothing_of_it_runs() {
    use super::super::spill;
    let (dir, minute) = (tempfile::tempdir().unwrap(), std::time::Duration::from_secs(60));
    let logs = spill::log_paths(&dir.path().join("l"), "task-u");
    let record = || std::fs::read_to_string(dir.path().join("l").join("task-u.owner.json")).ok();
    let keeping = spill::Keeping { task_id: "task-u".into(), held: true, tells_running: true, index: None };
    let writer = spill::LogWriter::with(mixdog_rt::testing::tokens().pty_io, &logs[0], &logs[1], keeping);
    writer.name_process("t", 7, None);
    writer.open().await;
    while record().is_none_or(|record| record.is_empty()) {
        tokio::task::yield_now().await;
    }
    assert!(record().unwrap().contains(r#""state":"running""#));
    let end = |gone: bool| serde_json::Map::from_iter([("processTreeGone".to_owned(), JsonValue::Bool(gone))]);
    writer.mark_finished(minute, end(false)).await;
    assert!(record().unwrap().contains(r#""state":"finished""#), "processes it left may run on");
    writer.mark_finished(minute, end(true)).await;
    assert_eq!(record(), None);
    assert!(!logs[0].exists());
}

/// A conversation is deleted while its command writes to a log and prints on: what is being written is not counted twice, and no
/// file is there once the write ends, whoever waited for it. Real io-pty threads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_purged_while_it_is_written_leaves_no_file() {
    use super::super::spill;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = spill::log_paths(dir.path(), "task-w");
    let writer = spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    writer.push(0, b"ONE\n".to_vec()).await;
    writer.idle().await;
    let gate = spill::write_gate::arm(dir.path());
    writer.push(0, b"TWO\n".to_vec()).await;
    gate.wait_reached(1);
    writer.push(0, b"QUEUED\n".to_vec()).await;
    let purge = tokio::spawn({
        let writer = writer.clone();
        async move { writer.purge().await }
    });
    while writer.unwritten() > b"TWO\n".len() {
        tokio::task::yield_now().await;
    }
    writer.push(0, b"BESIDE\n".to_vec()).await;
    assert_eq!(writer.unwritten(), b"TWO\n".len(), "what comes after the delete is dropped");
    gate.open();
    purge.await.unwrap();
    assert_eq!(writer.unwritten(), 0);
    writer.push(0, b"AFTER\n".to_vec()).await;
    writer.idle().await;
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// While the folder is still gone over, a command this process runs is listed and answers to its short id at once.
#[tokio::test]
async fn a_live_command_never_waits_for_the_pass_over_the_folder() {
    let rig = rig();
    let finished = serde_json::json!({"pid": 7, "ownerSessionId": "t", "state": "finished", "background": true, "status": "completed",
        "exitCode": 0, "command": "echo DONE", "startedAtMs": golden_ms(), "finishedAtMs": golden_ms()});
    kept_job(&rig, "task-earlier", finished, "DONE\n");
    let pass = rig.runtime.log_gate.lock().await;
    rig.shell.call(&ctx(&rig, "live"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let ask = async |call: &str, args: JsonValue| {
        let ctx = ctx(&rig, call);
        body(mixdog_rt::time::timeout(std::time::Duration::from_secs(20), rig.task.call(&ctx, args)).await.expect("no wait for the folder"))
    };
    let listed = ask("l1", serde_json::json!({"action": "list"})).await;
    assert!(listed.contains("task-live") && listed.contains("still being looked up"), "{listed}");
    let short = mixdog_protocol::short_note::short_id("task-live");
    let read = ask("r1", serde_json::json!({"action": "read", "task_id": short})).await;
    assert!(read.contains("status: running"), "{read}");
    drop(pass);
    passed(&rig).await;
    let listed = ask("l2", serde_json::json!({"action": "list"})).await;
    assert!(listed.contains("task-earlier shell completed") && !listed.contains("still being looked up"), "{listed}");
}

/// A later pass ends the background job of a runtime that is gone, and leaves the one of a runtime that still runs to it.
#[tokio::test]
async fn a_later_pass_leaves_another_running_processs_job_alone() {
    let told = Arc::new(Told::default());
    let mut rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    runtime_on(&mut rig, clock.clone());
    let (writer, gone) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid| pid == writer)).await;
    let running =
        |by: u32| serde_json::json!({"pid": gone, "clientHostPid": by, "ownerSessionId": "u", "state": "running", "background": true, "command": "x"});
    kept_job(&rig, "task-lost", running(gone), "");
    // The pass takes the newest first.
    age(&rig, "task-lost");
    kept_job(&rig, "task-theirs", running(writer), "");
    clock.fetch_add(24 * 60 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    while told.0.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    let ends: Vec<String> = told.0.lock().unwrap().iter().map(|(_, what, _)| what.clone()).collect();
    assert_eq!(ends, ["shell/task-lost/failed"]);
    assert!(std::fs::read_to_string(folder(&rig).join("task-theirs.owner.json")).unwrap().contains(r#""state":"running""#));
}

/// The owner of a job a gone core left is told as the start's pass comes to its record, not once the whole folder is read.
#[tokio::test]
async fn a_lost_job_is_told_while_the_pass_goes_on() {
    #[derive(Default)]
    struct During(std::sync::OnceLock<std::sync::Weak<ExecRuntime>>, std::sync::Mutex<Vec<bool>>);
    #[async_trait]
    impl TaskNotifier for During {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            let runtime = self.0.get().and_then(std::sync::Weak::upgrade).unwrap();
            self.1.lock().unwrap().push(runtime.log_gate.try_lock().is_err());
            true
        }
    }
    let told = Arc::new(During::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    told.0.set(Arc::downgrade(&rig.runtime)).unwrap();
    let left = serde_json::json!({"pid": 7, "ownerSessionId": "u", "state": "running", "background": true, "command": "x", "startedAtMs": golden_ms()});
    kept_job(&rig, "task-left", left, "");
    rig.runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
    assert_eq!(*told.1.lock().unwrap(), [true]);
}

/// A command that waited for its slot when its core ended, killed or closed with the app, is told as never run.
#[tokio::test]
async fn a_queued_command_whose_core_ended_is_told_as_never_run() {
    for closes in [false, true] {
        let told = Arc::new(Later::default());
        let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
        rig.runtime.set_admission(Arc::new(LocalShellAdmission::new(1, 16)));
        let (shell, holder) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "holder"));
        let held = tokio::spawn(async move { shell.call(&holder, serde_json::json!({"command": "npm run dev"})).await });
        rig.processes.spawned.notified().await;
        let short_wait = |key: &str| (key == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
        let queued = body(rig.shell.run(&ctx(&rig, "waits"), serde_json::json!({"command": "echo hi"}), false, &short_wait).await);
        assert!(queued.contains("queued as background task [task_id: task-waits]"), "{queued}");
        if closes {
            let waits = rig.runtime.get(&ThreadId::from("t"), "task-waits").unwrap();
            rig.runtime.config.wake.app_closes();
            ShellControl::new(rig.runtime.clone(), rig.manager.clone()).cancel_owned(&ThreadId::from("t"));
            waits.settled().await;
        }

        let next = ExecRuntime::new(rig.runtime.config.clone_for_test());
        next.reconcile_lost_jobs(Arc::new(|_| false)).await;
        {
            let told = told.0.0.lock().unwrap();
            let (owner, what, text) = told.last().expect("told");
            assert_eq!((owner.as_str(), what.as_str()), ("t", "shell/task-waits/failed"), "closes: {closes}");
            assert!(text.contains("its command never ran"), "closes: {closes}: {text}");
        }
        if !closes {
            exit(&rig, "task-holder");
        }
        let _ = held.await.unwrap();
    }
}

/// A command that ended and left processes says which on its record, by which a later core tells whether its log may go.
#[tokio::test]
async fn the_record_of_an_ended_command_names_the_processes_it_left() {
    let mut rig = rig();
    rig.runtime = ExecRuntime::new(ExecConfig { survivors: Some(FakeSurvivors::new(true)), ..rig.runtime.config.clone_for_test() });
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap();
    exit(&rig, "task-a");
    job.settled().await;
    let record = std::fs::read_to_string(folder(&rig).join("task-a.owner.json")).unwrap();
    assert!(record.contains(r#""processTreeGone":false"#) && record.contains(r#""leftPids":[4711]"#), "{record}");
}

/// A notifier whose owners store what they are told later.
#[derive(Default)]
pub(super) struct Later(Told);

#[async_trait]
impl TaskNotifier for Later {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.finished(owner, surface, task_id, status, notification).await;
        false
    }
    fn stores_later(&self) -> bool {
        true
    }
}

/// A command's record says it ended only once its owner has stored that: every core before that tells it as it ended, none after.
#[tokio::test]
async fn an_end_its_owner_did_not_store_is_told_by_the_next_core() {
    let told = Arc::new(Later::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let owner = ThreadId::from("t");
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let job = rig.runtime.get(&owner, "task-a").unwrap();
    exit(&rig, "task-a");
    job.settled().await;
    let next = async || {
        let runtime = ExecRuntime::new(rig.runtime.config.clone_for_test());
        runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
        (runtime, told.0.0.lock().unwrap().len())
    };
    let (second, times) = next().await;
    assert_eq!((times, told.0.0.lock().unwrap()[1].1.as_str()), (2, "shell/task-a/completed"));
    assert_eq!(second.held_by(&owner).await, Some(vec!["task-a".to_owned()]), "its receipt stays");
    assert!(!second.has_active(&owner, false));
    second.end_told("task-a").await;
    assert!(!second.may_use_temp(&owner));
    let (_, times) = next().await;
    assert_eq!(times, 2);
}

/// A core started while another still runs, as in an update: a command of that one is its to end, also once the command's process
/// is gone. Only what it left without an end when it was gone itself is told as lost.
#[tokio::test]
async fn a_second_core_leaves_the_commands_of_the_first_to_it() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let (first, over) = (std::process::id().wrapping_add(1), std::process::id().wrapping_add(2));
    let record = |state: &str| {
        serde_json::json!({"pid": over, "clientHostPid": first, "ownerSessionId": "u", "state": state, "background": true, "command": "x",
        "startedAtMs": golden_ms()})
    };
    kept_job(&rig, "task-ended", record("running"), "");
    kept_job(&rig, "task-cut", record("running"), "");
    let runs = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let probe = runs.clone();
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid| pid == first && probe.load(std::sync::atomic::Ordering::SeqCst))).await;
    assert_eq!(told.0.lock().unwrap().len(), 0, "the first core is still there to end them");

    let mut ended = record("finished");
    for (key, value) in [("status", serde_json::json!("completed")), ("exitCode", 0.into()), ("finishedAtMs", golden_ms().into())] {
        ended[key] = value;
    }
    kept_job(&rig, "task-ended", ended, "");
    runs.store(false, std::sync::atomic::Ordering::SeqCst);
    tokio::time::pause();
    while rig.runtime.may_use_temp(&ThreadId::from("u")) {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    let ends: Vec<String> = told.0.lock().unwrap().iter().map(|(_, what, _)| what.clone()).collect();
    assert_eq!(ends, ["shell/task-cut/failed"]);
}

/// A process that holds a gone core's id but started after the core's command is not that core: the command is told as lost at
/// once. Where it started earlier, or the system does not tell, the command is left to it.
#[tokio::test]
async fn a_younger_process_with_a_gone_cores_id_is_not_that_core() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let [younger, older, untold, over] = [1, 2, 3, 4].map(|n| std::process::id().wrapping_add(n));
    for (id, core) in [("task-reused", younger), ("task-theirs", older), ("task-unsure", untold)] {
        let record = serde_json::json!({"pid": over, "clientHostPid": core, "ownerSessionId": id, "state": "running", "background": true,
            "command": "x", "startedAtMs": golden_ms()});
        kept_job(&rig, id, record, "");
    }
    rig.runtime.set_process_starts(Arc::new(move |pid| match pid {
        pid if pid == younger => Some(golden_ms() + 1),
        pid if pid == older => Some(golden_ms()),
        _ => None,
    }));
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid| pid != over)).await;
    let ends: Vec<String> = told.0.lock().unwrap().iter().map(|(_, what, _)| what.clone()).collect();
    assert_eq!(ends, ["shell/task-reused/failed"]);
    let watched = ["task-reused", "task-theirs", "task-unsure"].map(|owner| rig.runtime.may_use_temp(&ThreadId::from(owner)));
    assert_eq!(watched, [false, true, true]);
}

/// A process that got the id of a gone command's process has another mark of its start than the record: the command is told as lost at
/// once, as is one whose process is known to have ended. One with the mark is adopted, though it waited for its slot and is younger
/// than its job; so is one whose start is not told, and in a record without a mark, which gets it then, any process of the id.
#[tokio::test]
async fn a_later_process_with_a_gone_commands_id_is_not_that_command() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let store = mixdog_store::work_provenance::WorkProvenanceStore::open(rig.dir.path().join("work-provenance.json"), rig.tokens.durability_io);
    rig.runtime.set_provenance(store.await.unwrap());
    let [gone, runs, ended, untold] = [1, 2, 3, 4].map(|n| std::process::id().wrapping_add(n));
    for (id, pid, mark) in [
        ("task-reused", runs, Some("earlier")),
        ("task-ended", ended, Some("earlier")),
        ("task-queued", runs, Some("now")),
        ("task-untold", untold, Some("earlier")),
        ("task-old", runs, None),
    ] {
        let mut record = serde_json::json!({"pid": pid, "clientHostPid": gone, "ownerSessionId": id, "state": "running", "background": true,
            "command": "x", "queued": false, "startedAtMs": golden_ms()});
        if let Some(mark) = mark {
            record["pidStart"] = mark.into();
        }
        kept_job(&rig, id, record, "");
    }
    rig.runtime.set_process_starts(Arc::new(|_| Some(golden_ms() + 3_600_000)));
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = reads.clone();
    rig.runtime.set_start_marks(Arc::new(move |pid| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        match pid {
            pid if pid == runs => Ok(Some("now".to_owned())),
            pid if pid == ended => Ok(None),
            _ => Err(std::io::ErrorKind::PermissionDenied.into()),
        }
    }));
    rig.runtime.reconcile_lost_jobs(Arc::new(move |pid| pid != gone)).await;
    let mut ends: Vec<String> = told.0.lock().unwrap().iter().map(|(owner, _, _)| owner.as_str().to_owned()).collect();
    ends.sort();
    assert_eq!(ends, ["task-ended", "task-reused"]);
    for adopted in ["task-queued", "task-untold", "task-old"] {
        assert!(rig.runtime.may_use_temp(&ThreadId::from(adopted)), "{adopted}");
    }
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 5, "one read for each record");
    let old = std::fs::read_to_string(folder(&rig).join("task-old.owner.json")).unwrap();
    assert!(old.contains(r#""pidStart":"now""#), "{old}");
}

/// The record of a command tells the starts of its process and of its core, also where it waited for its slot first.
#[tokio::test]
async fn a_record_marks_the_starts_of_its_process_and_its_core() {
    let rig = rig();
    rig.runtime.set_start_marks(Arc::new(|pid| Ok(Some(format!("start of {pid}")))));
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    rig.processes.spawned.notified().await;
    rig.runtime.set_admission(Arc::new(LocalShellAdmission::new(1, 16)));
    let (shell, holder) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "holder"));
    let held = tokio::spawn(async move { shell.call(&holder, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let short_wait = |key: &str| (key == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = body(rig.shell.run(&ctx(&rig, "b"), serde_json::json!({"command": "npm run dev"}), false, &short_wait).await);
    assert!(queued.contains("queued as background task"), "{queued}");
    exit(&rig, "task-holder");
    let _ = held.await.unwrap();
    for id in ["task-a", "task-b"] {
        let marked = async {
            loop {
                let text = std::fs::read(folder(&rig).join(format!("{id}.owner.json"))).unwrap_or_default();
                let record: JsonValue = serde_json::from_slice(&text).unwrap_or_default();
                if let Some(pid) = record["pid"].as_u64().filter(|pid| *pid > 0) {
                    assert_eq!(record["pidStart"], format!("start of {pid}"));
                    assert_eq!(record["clientHostStart"], format!("start of {}", std::process::id()));
                    return;
                }
                tokio::task::yield_now().await;
            }
        };
        mixdog_rt::time::timeout(std::time::Duration::from_secs(20), marked).await.expect(id);
    }
}

/// The core of a delete ended and left its note; another core that read the conversation's records before then removes their files
/// as it comes to the note.
#[tokio::test]
async fn the_note_of_a_delete_reaches_the_jobs_a_core_knew_before_it() {
    let mut rig = rig();
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    runtime_on(&mut rig, clock.clone());
    let finished = |owner: &str| serde_json::json!({"pid": 7, "ownerSessionId": owner, "state": "finished"});
    kept_job(&rig, "task-mine", finished("gone"), "MINE\n");
    kept_job(&rig, "task-other", finished("u"), "OTHER\n");
    rig.runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
    super::super::spill::mark_purged(rig.tokens.maintenance_io, &folder(&rig), "gone").await;
    assert_eq!(ids(&rig), ["gone", "task-mine", "task-other"]);
    clock.fetch_add(24 * 60 * 60 * 1000, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), async {
        while ids(&rig).contains(&"gone".to_owned()) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the note goes");
    assert_eq!(ids(&rig), ["task-other"]);
}

/// A provider makes its call ids of any characters and length. Whatever they are, a command keeps files of its own, which a later
/// core finds, tells the end of and removes, once deleted or aged; so do the files an earlier version named by the id itself.
#[tokio::test]
async fn a_command_of_any_call_id_has_files_of_its_own_until_they_go() {
    let long = "x".repeat(300);
    let calls =
        ["functions.shell:0", "functions.shell:1", "toolu_01Ab", "toolu_01aB", "a<>:\"/\\|?*\u{1}b", "dot. ", "../up", "한글", &long, &format!("{long}y")];
    let earlier = "task-toolu_01Zz~2";
    for deleted in [true, false] {
        let told = Arc::new(Later::default());
        let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
        let owner = ThreadId::from("t");
        let mut tasks = vec![earlier.to_owned()];
        for call in calls {
            rig.shell.call(&ctx(&rig, call), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
            tasks.push(format!("task-{call}"));
        }
        let left = serde_json::json!({"pid": 7, "ownerSessionId": "t", "state": "running", "background": true, "command": "x", "startedAtMs": golden_ms()});
        kept_job(&rig, earlier, left, "");
        tasks.sort();
        let names = || std::fs::read_dir(folder(&rig)).into_iter().flatten().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect::<Vec<_>>();
        let files = 3 * tasks.len();
        let all = async {
            while names().iter().filter(|name| !name.ends_with(".tmp")).count() < files {
                tokio::task::yield_now().await;
            }
        };
        assert!(mixdog_rt::time::timeout(std::time::Duration::from_secs(20), all).await.is_ok(), "{:?}", names());
        for job in calls.map(|call| rig.runtime.get(&owner, &format!("task-{call}")).unwrap()) {
            job.held_logs().unwrap().idle().await;
        }

        let next = ExecRuntime::new(rig.runtime.config.clone_for_test());
        next.reconcile_lost_jobs(Arc::new(|_| false)).await;
        let mut ends: Vec<_> = told.0.0.lock().unwrap().iter().map(|(_, what, _)| what.clone()).collect();
        ends.sort();
        assert_eq!(ends, tasks.iter().map(|task| format!("shell/{task}/failed")).collect::<Vec<_>>());
        for task in &tasks {
            next.end_told(task).await;
        }
        let third = ExecRuntime::new(rig.runtime.config.clone_for_test());
        third.reconcile_lost_jobs(Arc::new(|_| false)).await;
        assert_eq!(told.0.0.lock().unwrap().len(), tasks.len(), "each is told once");
        assert_eq!(third.held_by(&owner).await, Some(tasks.clone()), "each still answers a read");
        for task in &tasks {
            assert!(third.kept(&owner, task, &CancellationToken::new()).await.is_some_and(|kept| &kept.id == task && kept.end().is_some()), "{task}");
        }
        assert_eq!(names().len(), files, "{:?}", names());

        if deleted {
            third.purge_logs(&owner).await;
        } else {
            for name in names() {
                age(&rig, name.split_once(".owner.json").map_or("", |(file, _)| file));
            }
            let fourth = ExecRuntime::new(rig.runtime.config.clone_for_test());
            fourth.reconcile_lost_jobs(Arc::new(|_| false)).await;
        }
        assert_eq!(names(), Vec::<String>::new(), "deleted: {deleted}");
    }
}

/// The folder is gone over again a day after the last time, on a runtime that never restarts.
#[tokio::test]
async fn a_runtime_that_runs_on_removes_aged_logs_every_day() {
    let mut rig = rig();
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(golden_ms()));
    runtime_on(&mut rig, clock.clone());
    let finished = serde_json::json!({"pid": 7, "ownerSessionId": "u", "state": "finished", "processTreeGone": true});
    kept_job(&rig, "task-one", finished.clone(), "ONE\n");
    kept_job(&rig, "task-new", finished.clone(), "NEW\n");
    age(&rig, "task-one");
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    passed(&rig).await;
    assert_eq!(ids(&rig), ["task-new"]);

    age(&rig, "task-new");
    kept_job(&rig, "task-two", finished, "TWO\n");
    clock.fetch_add(24 * 60 * 60 * 1000 - 1, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "b"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    passed(&rig).await;
    assert_eq!(ids(&rig), ["task-new", "task-two"], "not a day yet");
    clock.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "c"), serde_json::json!({"command": "echo hi"})).await.unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), async {
        while ids(&rig) != ["task-two"] {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the aged one goes a day later");
}

/// The records an older version left: one of a foreground command that its runtime's end cut off says for good that it runs.
/// It goes with the rest once it aged and its process is gone; what may still run, and what nobody can tell the owner of, stays. So
/// does one that ended while a process it left lives on, unless the process with that id started after the end.
#[tokio::test]
async fn aged_records_go_once_nothing_of_their_command_runs() {
    let rig = rig();
    let running = |pid: u32, background: bool| serde_json::json!({"pid": pid, "ownerSessionId": "u", "state": "running", "background": background, "command": "x", "startedAtMs": 1});
    kept_job(&rig, "task-dead", running(11, false), "");
    kept_job(&rig, "task-lives", running(12, false), "");
    kept_job(&rig, "task-server", running(12, true), "");
    kept_job(&rig, "task-torn", serde_json::json!("cut short"), "");
    let left = |pid: u32| serde_json::json!({"pid": 11, "ownerSessionId": "u", "state": "finished", "processTreeGone": false, "finishedAtMs": 2, "leftPids": [11, pid]});
    kept_job(&rig, "task-left", left(12), "");
    kept_job(&rig, "task-over", left(11), "");
    kept_job(&rig, "task-reused", left(13), "");
    for id in ["task-dead", "task-lives", "task-server", "task-torn", "task-left", "task-over", "task-reused"] {
        age(&rig, id);
    }
    kept_job(&rig, "task-just", running(11, false), "");
    std::fs::write(folder(&rig).join("task-users.stdout.log"), "").unwrap();
    age(&rig, "task-users");
    rig.runtime.set_process_starts(Arc::new(|pid| (pid == 13).then_some(3)));
    rig.runtime.reconcile_lost_jobs(Arc::new(|pid| pid == 12 || pid == 13)).await;
    assert_eq!(ids(&rig), ["task-just", "task-left", "task-lives", "task-server", "task-users"]);
}

/// A deleted conversation takes the files of its commands with it, whether they were read yet or not, and a command of it that
/// still ends writes none again; every other conversation keeps its own.
#[tokio::test]
async fn a_deleted_conversation_takes_its_commands_logs_with_it() {
    let mut rig = rig();
    runtime_on(&mut rig, Arc::new(golden_ms().into()));
    let of = |owner: &str, state: &str| serde_json::json!({"pid": 7, "ownerSessionId": owner, "state": state, "background": state == "running"});
    let (gone, stays) = (ThreadId::from("t"), ThreadId::from("u"));
    kept_job(&rig, "task-mine", of("t", "finished"), "MINE\n");
    kept_job(&rig, "task-left", of("t", "running"), "LEFT\n");
    kept_job(&rig, "task-other", of("u", "finished"), "OTHER\n");
    rig.runtime.purge_logs(&gone).await;
    rig.runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
    assert_eq!(ids(&rig), ["task-other"], "deleted before the start's pass read them");

    // The runtime of the delete ended before its pass came to them.
    kept_job(&rig, "task-mine", of("t", "finished"), "MINE\n");
    super::super::spill::mark_purged(rig.tokens.maintenance_io, &folder(&rig), "t").await;
    runtime_on(&mut rig, Arc::new(golden_ms().into()));
    rig.runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
    assert_eq!(ids(&rig), ["task-other"], "the next start's pass takes them");

    rig.shell.call(&ctx(&rig, "bg"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    let job = rig.runtime.get(&gone, "task-bg").unwrap();
    printed(&rig, &job, b"BEFORE\n").await;
    while std::fs::read(folder(&rig).join("task-bg.stdout.log")).ok().as_deref() != Some(b"BEFORE\n") {
        tokio::task::yield_now().await;
    }
    rig.runtime.purge_logs(&gone).await;
    assert_eq!(ids(&rig), ["task-other"]);
    printed(&rig, &job, b"AFTER\n").await;
    exit(&rig, "task-bg");
    job.settled().await;
    assert_eq!(ids(&rig), ["task-other"], "its end writes nothing again");
    rig.runtime.purge_logs(&stays).await;
    assert_eq!(ids(&rig), Vec::<String>::new());
}
