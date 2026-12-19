//! A job's log records and the output it keeps past memory.

use super::*;

/// A job's logs are created after their ownership record, which shows the job running until it is marked ended.
#[tokio::test]
async fn a_jobs_log_record_shows_it_running_until_it_ends() {
    let rig = rig();
    let (out, err) = (rig.dir.path().join("task-r.stdout.log"), rig.dir.path().join("task-r.stderr.log"));
    let writer = super::super::spill::LogWriter::new(rig.runtime.config.lanes.pty, &out, &err);
    writer.open().await;
    writer.close(super::super::spill::LOG_STALL).await;
    let record = || std::fs::read_to_string(rig.dir.path().join("task-r.owner.json")).unwrap();
    assert!(out.exists() && err.exists() && record().contains(r#""state":"running""#), "{}", record());
    // The writer is `clientHostPid`; `pid` is the job's own process, which the job describes when it moves to the background.
    let written: serde_json::Value = serde_json::from_str(&record()).unwrap();
    assert_eq!(written["clientHostPid"], std::process::id());
    assert!(written.get("pid").is_none(), "{written}");
    writer.describe(serde_json::json!({"pid": 4242}).as_object().cloned().unwrap());
    writer.mark_finished(super::super::spill::LOG_STALL, serde_json::Map::new()).await;
    let written: serde_json::Value = serde_json::from_str(&record()).unwrap();
    assert_eq!((written["pid"].clone(), written["clientHostPid"].clone()), (serde_json::json!(4242), serde_json::json!(std::process::id())));
    assert!(record().contains(r#""state":"finished""#), "{}", record());
}

/// A job's first drain is held before it creates the logs (a stalled disk) while the job ends: the close gives the
/// writer up and the end is marked with no record to mark yet. The held creation, when it runs, records the job as
/// ended: a record left saying running after the job's end would keep its logs from every sweep. Real io-pty threads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_creation_held_past_the_jobs_end_records_the_job_as_ended() {
    let minute = std::time::Duration::from_secs(60);
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("d.stdout.log"), dir.path().join("d.stderr.log")];
    let owner = dir.path().join("d.owner.json");
    let gate = super::super::spill::write_gate::arm(dir.path());
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(minute, writer.open()).await.expect("the drain starts");
    let reached = gate.clone();
    tokio::task::spawn_blocking(move || reached.wait_reached(1)).await.unwrap();
    mixdog_rt::time::timeout(minute, writer.close(std::time::Duration::ZERO)).await.expect("closing returns while the creation is held");
    mixdog_rt::time::timeout(minute, writer.mark_finished(minute, serde_json::Map::new())).await.expect("the mark ends while the creation is held");
    assert!(!owner.exists(), "the held creation has written no record, and the mark creates none");
    gate.open();
    mixdog_rt::time::timeout(minute, writer.idle()).await.expect("the held creation ends");
    let record = std::fs::read_to_string(&owner).unwrap();
    assert!(record.contains(r#""state":"finished""#), "{record}");
}

/// The end of a job is marked on its logs' own lane and within a deadline: with the only io-pty thread held, the mark
/// waits in io-pty's queue, the marking returns at its deadline with the record unchanged, and the mark is written
/// once a thread is free.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn marking_a_jobs_end_waits_on_the_logs_lane_and_returns_at_its_deadline() {
    use mixdog_rt::LaneToken;
    let minute = std::time::Duration::from_secs(60);
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("m.stdout.log"), dir.path().join("m.stderr.log")];
    let record = || std::fs::read_to_string(dir.path().join("m.owner.json")).unwrap();
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(minute, writer.open()).await.expect("the drain starts");
    let closed = mixdog_rt::time::timeout(minute, writer.close(minute)).await.expect("the logs are created");
    assert_eq!(closed, super::super::spill::LogsClosed::Complete);
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(minute).expect("the only io-pty thread is held");
    let pty_queue = || executors.diagnostics().lanes.into_iter().find(|l| l.kind == mixdog_rt::LaneKind::PtyIo).unwrap().queue_depth;
    mixdog_rt::time::timeout(minute, writer.mark_finished(std::time::Duration::ZERO, serde_json::Map::new())).await.expect("marking returns at its deadline");
    assert_eq!(pty_queue(), 1, "the mark waits in io-pty's queue");
    assert!(record().contains(r#""state":"running""#), "{}", record());
    drop(release);
    mixdog_rt::time::timeout(minute, holder).await.expect("the holder ends").unwrap();
    // A second mark queues behind the first: when it has run, so has the first.
    mixdog_rt::time::timeout(minute, writer.mark_finished(minute, serde_json::Map::new())).await.expect("the marks run once a thread is free");
    assert!(record().contains(r#""state":"finished""#), "{}", record());
}

/// A running job whose log another process's sweep removed keeps spilling: its next append recreates the log.
#[tokio::test]
async fn an_append_recreates_a_log_another_sweep_removed() {
    let rig = rig();
    let log = rig.dir.path().join("task-live.stdout.log");
    let writer = super::super::spill::LogWriter::new(rig.runtime.config.lanes.pty, &log, &rig.dir.path().join("task-live.stderr.log"));
    writer.push(0, b"first\n".to_vec()).await;
    assert_eq!(writer.close(super::super::spill::LOG_STALL).await, super::super::spill::LogsClosed::Complete);
    std::fs::remove_file(&log).unwrap();
    writer.push(0, b"later\n".to_vec()).await;
    assert_eq!(writer.close(super::super::spill::LOG_STALL).await, super::super::spill::LogsClosed::Complete, "the stream still spills");
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "later\n");
}

/// A hoisted script stays while its command runs; one whose tree never settled is removed when
/// the runtime shuts down (Node's exit hook, `foreground-artifact-lifecycle.test.mjs:66`).
#[tokio::test]
async fn a_hoisted_script_of_a_tree_that_never_settled_is_removed_at_shutdown() {
    let rig = rig();
    let started = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "node -e \"console.log(1)\"", "background": true})).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let (spec, _) = rig.processes.seen.lock().unwrap().last().cloned().unwrap();
    let CommandSpec::Shell { script, .. } = spec else { unreachable!() };
    let path = script.rsplit('"').nth(1).map(std::path::PathBuf::from).expect("the command runs a hoisted file");
    assert!(path.exists(), "the running command still uses {}", path.display());
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(!path.exists(), "the shutdown removed {}", path.display());
}

#[tokio::test]
async fn output_past_what_memory_holds_reads_as_its_log_does_in_node() {
    let rig = rig();
    let owner = ThreadId::from("t");
    let omitted = |lines: &str, kb: &str| format!("[… {lines} lines, {kb} KB omitted");
    let shown = body(rig.shell.call(&ctx(&rig, "f1"), serde_json::json!({"command": "big"})).await);
    assert!(shown.starts_with("[exit code: 0]\n\nline 0 x") && shown.contains(&omitted("199959", "12193.7")), "{shown:.600}");
    // `echo done-out` in the background prints what the test sends it.
    let print = |job: &Job, bytes: &[u8], exit: bool| {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        print_chunked(tx, seq, bytes);
        if exit {
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
    };
    let background = serde_json::json!({"command": "echo done-out", "background": true});

    rig.shell.call(&ctx(&rig, "b1"), background.clone()).await.unwrap();
    let job = rig.runtime.get(&owner, "task-b1").unwrap();
    let printed = numbered_lines(0..200_000);
    print(&job, &printed, true);
    job.settled().await;
    let waited = body(rig.task.call(&ctx(&rig, "b2"), serde_json::json!({"action": "read", "task_id": "task-b1"})).await);
    assert!(waited.contains("[stdout]\nline 0 x") && waited.contains(&omitted("199959", "12193.7")), "{waited:.600}");
    let tail = body(rig.task.call(&ctx(&rig, "b3"), serde_json::json!({"action": "read", "task_id": "task-b1", "output": "tail"})).await);
    // The replay's inner cut shares a budget with the header, whose outer marker names the log path, so its counts depend on
    // that path's length: the inner marker counts what of the replayed range (from the shown head to the end of what was
    // printed) the shown head and tail leave out.
    let (_, replayed) = tail.split_once(&omitted("198959", "12132.2")).unwrap_or_else(|| panic!("{tail:.600}"));
    let replayed = replayed.split_once('\n').unwrap().1;
    let (head, rest) = replayed.split_once("[… ").unwrap_or_else(|| panic!("no inner omission: {tail:.600}"));
    let (marker, tail_rows) = rest.split_once('\n').unwrap();
    assert!(printed.ends_with(tail_rows.as_bytes()), "the tail is the end of the output: {tail_rows:.200}");
    let start = printed.windows(head.len()).rposition(|window| window == head.as_bytes()).expect("the head is printed output");
    let range = &printed[start..];
    assert_eq!(range.iter().filter(|&&b| b == b'\n').count(), 200_000 - 198_959, "the replay starts where its outer marker ends");
    let lines = range.iter().filter(|&&b| b == b'\n').count() - head.matches('\n').count() - tail_rows.matches('\n').count();
    let bytes = range.len() - head.len() - tail_rows.len();
    assert!(marker.starts_with(&format!("{lines} lines, {} omitted", super::super::text::format_kb(bytes as u64))), "{marker}");

    rig.shell.call(&ctx(&rig, "r1"), background).await.unwrap();
    let job = rig.runtime.get(&owner, "task-r1").unwrap();
    let first = numbered_lines(0..1000);
    print(&job, &first, false);
    while job.captured().0.len() < first.len() {
        tokio::task::yield_now().await;
    }
    rig.task.call(&ctx(&rig, "r2"), serde_json::json!({"action": "read", "task_id": "task-r1"})).await.unwrap();
    print(&job, &numbered_lines(1000..200_000), true);
    job.settled().await;
    let resumed = body(rig.task.call(&ctx(&rig, "r3"), serde_json::json!({"action": "read", "task_id": "task-r1"})).await);
    assert!(resumed.contains("[stdout]\nline 1000 x") && resumed.contains(&omitted("198959", "12135.2")), "{resumed:.600}");
}
