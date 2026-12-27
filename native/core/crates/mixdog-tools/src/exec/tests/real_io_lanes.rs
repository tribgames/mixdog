//! Real commands under held or saturated I/O lanes, launchers and log writers.

use super::*;

/// The lanes are installed process-wide: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thirty_shell_calls_start_and_record_while_io_maintenance_is_held() {
    use mixdog_rt::LaneToken;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let mut releases = Vec::new();
    for _ in 0..2 {
        let (release, held) = std::sync::mpsc::channel::<()>();
        let started = started_tx.clone();
        tokens
            .maintenance_io
            .submit(&CancellationToken::new(), move |_| {
                started.send(()).unwrap();
                let _ = held.recv_timeout(std::time::Duration::from_secs(120));
            })
            .expect("io-maintenance takes the holder");
        releases.push(release);
    }
    for _ in 0..2 {
        started_rx.recv_timeout(std::time::Duration::from_secs(60)).expect("both io-maintenance threads are held");
    }
    let rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let calls = (0..30).map(|i| {
        let rig = &rig;
        async move { body(rig.shell.call(&ctx(rig, &format!("m{i}")), serde_json::json!({"command": format!("echo out{i}")})).await) }
    });
    let texts = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), futures::future::join_all(calls))
        .await
        .expect("30 shell calls finish while io-maintenance is held");
    for (i, text) in texts.iter().enumerate() {
        assert_eq!(text, &format!("[exit code: 0]\n\nout{i}\n"));
        let log = rig.dir.path().join("l").join(format!("task-m{i}.stdout.log"));
        assert_eq!(std::fs::read_to_string(log).unwrap(), format!("out{i}\n"), "the log of call {i}");
    }
    drop(releases);
}

/// With the lane of the look held, a command that left nothing ends without it, and one that may have left something ends with what
/// is known once the look is late or its call is cancelled; a read of a cancelled call answers at once. The executors are
/// process-wide: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ended_commands_and_reads_do_not_wait_for_a_held_lane() {
    use mixdog_rt::LaneToken;
    use std::sync::atomic::Ordering::SeqCst;
    use std::time::Duration;
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.interactive_io = mixdog_rt::exec::PoolParams::fixed(1, 16, 512);
    let (_executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let watch = FakeSurvivors::new(true);
    let mut config = rig.runtime.config.clone_for_test();
    config.survivors = Some(watch.clone());
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    let task = TaskTool::new(rig.runtime.clone());
    for call in ["none", "late", "stop"] {
        background_of(&rig, call, "t", "sleep 100").await;
    }
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = tokens.interactive_io.submit(&CancellationToken::new(), move |_| {
        started.send(()).unwrap();
        let _ = held.recv_timeout(Duration::from_secs(120));
    });
    let holder = holder.expect("io-interactive takes the holder");
    held_started.recv_timeout(Duration::from_secs(60)).expect("io-interactive is held");
    let end = |call: &str| {
        let job = rig.runtime.get_by_id(&format!("task-{call}")).unwrap();
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&job.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        drop(senders);
        job
    };
    let soon = Duration::from_secs(30);

    watch.nothing_left.store(true, SeqCst);
    let none = end("none");
    mixdog_rt::time::timeout(soon, none.settled()).await.expect("a command that left nothing ends");
    assert!(none.survivor_successor().is_none());
    watch.nothing_left.store(false, SeqCst);

    let late = end("late");
    mixdog_rt::time::timeout(soon, late.settled()).await.expect("the end does not wait for the lane");
    assert!(late.survivor_successor().is_some());
    let stop = end("stop");
    let cancelled = async {
        while stop.is_running() {
            stop.stop_look();
            tokio::task::yield_now().await;
        }
    };
    mixdog_rt::time::timeout(soon, cancelled).await.expect("a cancelled wait for the look ends");

    let read = serde_json::json!({"action": "read", "task_id": "task-late"});
    let call = ctx(&rig, "r1");
    call.cancel.cancel();
    let told = mixdog_rt::time::timeout(soon, task.call(&call, read.clone())).await.expect("a cancelled read answers");
    assert!(body(told).contains("\nnotification: the command has ended but left running: processes it started; task cancel ends them"));
    assert_eq!(watch.looks.load(SeqCst), 0);

    drop(release);
    holder.await.unwrap();
    assert!(body(task.call(&ctx(&rig, "r2"), read).await).contains("left running: java.exe (pid 4711)"));
    let on = watch.looked_on.lock().unwrap().clone();
    assert!(on.contains("io-interactive"), "looked on {on}");
}

/// The executors are process-wide: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_log_writer_keeps_within_its_cap_and_loses_or_reorders_nothing() {
    use super::super::spill::LOG_PENDING_CAP;
    use futures::FutureExt;
    const CHUNK: usize = 16 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("j.stdout.log"), dir.path().join("j.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let gate = super::super::spill::write_gate::arm(dir.path());
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    // Two stdout chunks, then one stderr chunk, each tagged with its number.
    let chunk = |n: usize| {
        let tag = format!("[{n:05}]");
        let bytes: Vec<u8> = tag.bytes().cycle().take(CHUNK).collect();
        (usize::from(n % 3 == 2), bytes)
    };
    let mut expected = [Vec::new(), Vec::new()];

    let (stream, bytes) = chunk(0);
    expected[stream].extend_from_slice(&bytes);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.push(stream, bytes)).await.expect("the drain starts");
    gate.wait_reached(1);
    let mut accepted = 1;
    let blocked = loop {
        let (stream, bytes) = chunk(accepted);
        if writer.push(stream, bytes.clone()).now_or_never().is_none() {
            break accepted;
        }
        expected[stream].extend_from_slice(&bytes);
        assert!(writer.unwritten() <= LOG_PENDING_CAP);
        accepted += 1;
    };
    assert_eq!(blocked, LOG_PENDING_CAP / CHUNK, "chunks taken while the writes are held");
    assert_eq!(writer.unwritten(), LOG_PENDING_CAP);

    let total = 3 * blocked;
    let producer = async {
        for n in blocked..total {
            let (stream, bytes) = chunk(n);
            expected[stream].extend_from_slice(&bytes);
            writer.push(stream, bytes).await;
            assert!(writer.unwritten() <= LOG_PENDING_CAP);
        }
        assert_eq!(writer.close(super::super::spill::LOG_STALL).await, super::super::spill::LogsClosed::Complete);
    };
    gate.open();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), producer).await.expect("the writer takes and writes every chunk");
    assert_eq!(writer.unwritten(), 0);
    for (stream, log) in logs.iter().enumerate() {
        assert!(std::fs::read(log).unwrap() == expected[stream], "log {stream} holds every chunk in order");
    }
}

/// The launchers are written by the first call and their stamps kept; a launcher removed or
/// rewritten since is written again by the next call.
#[tokio::test]
async fn a_launcher_changed_on_disk_is_written_again_by_the_next_call() {
    let rig = rig();
    let rt = SkillRuntime { platform: "linux".into(), interpreter: "/opt/mixdog/mixdogd".into(), entry: "/opt/mixdog/skill.js".into(), electron: false };
    let mut config = rig.runtime.config.clone_for_test();
    config.skill_runtime = Some(rt.clone());
    let shell = ShellTool::new(ExecRuntime::new(config));
    let data = rig.dir.path().join("data");
    let file = std::path::PathBuf::from(super::super::invocation::skill_launcher_dir(&rt, &data.to_string_lossy())).join("mixdog-skill-node");
    shell.call(&ctx(&rig, "k1"), serde_json::json!({"command": "echo one"})).await.unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    assert!(written.contains("/opt/mixdog/skill.js"), "{written}");

    std::fs::write(&file, "tampered").unwrap();
    shell.call(&ctx(&rig, "k2"), serde_json::json!({"command": "echo two"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "a rewritten launcher is restored");

    std::fs::remove_file(&file).unwrap();
    shell.call(&ctx(&rig, "k3"), serde_json::json!({"command": "echo three"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "a removed launcher is written again");
}

/// A launcher replaced by one of the same length, its modification time put back, is still found
/// out and written again: the next call runs the installation's launcher, not the replacement.
#[tokio::test]
async fn a_launcher_replaced_with_the_same_length_and_time_is_written_again() {
    let rig = rig();
    let rt = SkillRuntime { platform: "linux".into(), interpreter: "/opt/mixdog/mixdogd".into(), entry: "/opt/mixdog/skill.js".into(), electron: false };
    let mut config = rig.runtime.config.clone_for_test();
    config.skill_runtime = Some(rt.clone());
    let shell = ShellTool::new(ExecRuntime::new(config));
    let data = rig.dir.path().join("data");
    let file = std::path::PathBuf::from(super::super::invocation::skill_launcher_dir(&rt, &data.to_string_lossy())).join("mixdog-skill-node");
    shell.call(&ctx(&rig, "s1"), serde_json::json!({"command": "echo one"})).await.unwrap();
    let written = std::fs::read_to_string(&file).unwrap();
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    std::fs::write(&file, "#".repeat(written.len())).unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    assert_eq!(std::fs::metadata(&file).unwrap().modified().unwrap(), modified);

    shell.call(&ctx(&rig, "s2"), serde_json::json!({"command": "echo two"})).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), written, "the replacement is overwritten");
}

/// The log drain panics: the writer still ends, so closing it (the job's end) returns and later
/// output does not hang either. The drain runs on a real io-pty thread (process-wide executors:
/// nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_drain_that_panics_leaves_the_writer_ended_not_hung() {
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("p.stdout.log"), dir.path().join("p.stderr.log")];
    let _gate = super::super::spill::write_gate::arm_panicking(dir.path());
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let run = async {
        writer.push(0, b"first\n".to_vec()).await;
        writer.close(super::super::spill::LOG_STALL).await;
        writer.push(1, b"late\n".to_vec()).await;
        writer.close(super::super::spill::LOG_STALL).await
    };
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the writer ends after its drain panicked");
    assert_eq!(writer.unwritten(), 0);
    // Nothing reached either log: both say so from their first byte.
    assert_eq!(closed, super::super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), Some(0)]);
}

/// The lane refuses the log drain (the test backend refuses this thread's jobs): the writer ends
/// and closing it returns.
#[tokio::test]
async fn a_refused_log_drain_leaves_the_writer_ended_not_hung() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("r.stdout.log"), dir.path().join("r.stderr.log")];
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
    let run = async {
        writer.push(0, b"refused\n".to_vec()).await;
        writer.close(super::super::spill::LOG_STALL).await;
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the writer ends after its drain was refused");
    assert_eq!(writer.unwritten(), 0);
    assert_eq!(writer.close(super::super::spill::LOG_STALL).await, super::super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None], "the refused output is recorded as missing from byte 0");
}

/// The io-pty lane stays saturated (a one-job cap, held for good): admission has a deadline, so
/// the collector's `open` and `push` return, and the job's close reports the output incomplete.
#[tokio::test(start_paused = true)]
async fn a_log_drain_the_saturated_lane_never_admits_ends_with_the_output_incomplete() {
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (_executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    {
        use mixdog_rt::LaneToken;
        tokens
            .pty_io
            .submit(&CancellationToken::new(), move |_| {
                started.send(()).unwrap();
                let _ = held.recv_timeout(std::time::Duration::from_secs(60));
            })
            .expect("io-pty takes the holder");
    }
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("w.stdout.log"), dir.path().join("w.stderr.log")];
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let mut run = Box::pin(async {
        writer.open().await;
        writer.push(0, b"never admitted\n".to_vec()).await;
        writer.close(super::super::spill::LOG_STALL).await
    });
    assert!(futures::FutureExt::now_or_never(&mut run).is_none(), "the writer waits for an io-pty thread");
    // The clock moves only here, past the admission's deadline (a timer is a millisecond coarse).
    tokio::time::advance(super::super::spill::LOG_STALL + std::time::Duration::from_millis(1)).await;
    let closed = futures::FutureExt::now_or_never(&mut run).expect("the writer gives the drain up at its deadline instead of waiting for ever");
    drop(release);
    assert_eq!(closed, super::super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None]);
    assert_eq!(writer.unwritten(), 0);
}

/// Every io-pty thread is taken (a one-job cap, held): the writer waits for a thread instead of
/// dropping the output, and the log holds it once the thread frees.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_saturated_io_pty_lane_delays_the_log_and_drops_nothing() {
    use mixdog_rt::LaneToken;
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (_executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("s.stdout.log"), dir.path().join("s.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let mut run = Box::pin(async {
        writer.push(0, b"kept\n".to_vec()).await;
        assert_eq!(writer.close(super::super::spill::LOG_STALL).await, super::super::spill::LogsClosed::Complete);
    });
    assert!(futures::FutureExt::now_or_never(&mut run).is_none(), "the writer waits for an io-pty thread");
    drop(release);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), run).await.expect("the log is written once the thread frees");
    assert_eq!(std::fs::read_to_string(&logs[0]).unwrap(), "kept\n");
}

/// Real executors and processes: this test needs a process of its own (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn output_written_while_the_log_creation_is_held_is_not_lost() {
    const BYTES: usize = 192 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let (exited, exit_seen) = std::sync::mpsc::channel();
    let config = mixdog_spawn::ProcessConfig { ring_bytes: 16 * 1024, ..mixdog_spawn::ProcessConfig::default() };
    rig.manager =
        Arc::new(ExitSignal { inner: mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, config), exited: Mutex::new(Some(exited)), hold_caller: false });
    let gate = super::super::spill::write_gate::arm(&rig.dir.path().join("l"));
    let (command, expected) =
        if cfg!(windows) { (format!("[Console]::Out.Write('x' * {BYTES})"), "x".repeat(BYTES)) } else { (format!("printf '%0{BYTES}d' 0"), "0".repeat(BYTES)) };
    // The creation is held until the child has exited; the waiting is on a thread of its own.
    let opener = std::thread::spawn(move || {
        gate.wait_reached(1);
        exit_seen.recv_timeout(std::time::Duration::from_secs(60)).expect("the child wrote everything and exited");
        gate.open();
    });
    let outcome = mixdog_rt::time::timeout(std::time::Duration::from_secs(120), rig.shell.call(&ctx(&rig, "ring"), serde_json::json!({ "command": command })))
        .await
        .expect("the call ends");
    opener.join().unwrap();
    let text = body(outcome);
    assert!(text.starts_with("[exit code: 0]"), "{}", &text[..text.len().min(300)]);
    let log = std::fs::read_to_string(rig.dir.path().join("l").join("task-ring.stdout.log")).unwrap();
    assert!(log == expected, "the log holds all {BYTES} bytes in order ({} read)", log.len());
}

/// The job's task is held after the spawn until the child has written more than its replay ring
/// holds (or exited): no schedule loses the start of the output, because the job's subscription
/// exists before the child's first byte. Real executors and processes (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn output_written_before_the_job_is_scheduled_is_not_lost() {
    const BYTES: usize = 192 * 1024;
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let mut rig = rig_on(tokens, Arc::new(OsPromptElevation), None);
    let config = mixdog_spawn::ProcessConfig { ring_bytes: 16 * 1024, ..mixdog_spawn::ProcessConfig::default() };
    rig.manager = Arc::new(ExitSignal { inner: mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, config), exited: Mutex::new(None), hold_caller: true });
    let (command, expected) =
        if cfg!(windows) { (format!("[Console]::Out.Write('x' * {BYTES})"), "x".repeat(BYTES)) } else { (format!("printf '%0{BYTES}d' 0"), "0".repeat(BYTES)) };
    let outcome = mixdog_rt::time::timeout(std::time::Duration::from_secs(120), rig.shell.call(&ctx(&rig, "late"), serde_json::json!({ "command": command })))
        .await
        .expect("the call ends");
    let text = body(outcome);
    assert!(text.starts_with("[exit code: 0]"), "{}", &text[..text.len().min(300)]);
    let log = std::fs::read_to_string(rig.dir.path().join("l").join("task-late.stdout.log")).unwrap();
    assert!(log == expected, "the log holds all {BYTES} bytes in order ({} read)", log.len());
}

/// A log drain is held inside a write (a stalled disk) when the job ends: closing the writer
/// returns at its deadline instead of waiting for the write, names the outcome, and records that
/// the stdout log lacks the output from its first byte. Real io-pty thread (nextest).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn closing_a_stalled_log_writer_returns_at_its_deadline_and_names_the_missing_bytes() {
    let (_executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("the executors");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("c.stdout.log"), dir.path().join("c.stderr.log")];
    let gate = super::super::spill::write_gate::arm(dir.path());
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.push(0, b"held\n".to_vec())).await.expect("the drain starts");
    let reached = gate.clone();
    tokio::task::spawn_blocking(move || reached.wait_reached(1)).await.unwrap();
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.close(std::time::Duration::ZERO))
        .await
        .expect("closing returns while the write is held");
    assert_eq!(closed, super::super::spill::LogsClosed::Incomplete);
    assert_eq!(writer.gaps(), [Some(0), None]);
    gate.open();
}

/// Every io-pty thread is taken, so the job's drain waits in the lane's queue; the job is then
/// given up (its close passes the deadline): the waiting drain leaves the queue unrun, the close
/// returns, and nothing is written to the log afterwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_log_drain_waiting_for_a_thread_leaves_the_queue_when_the_writer_is_given_up() {
    use mixdog_rt::LaneToken;
    let mut config = mixdog_rt::exec::RtConfig::for_cores(4);
    config.pty_max_live = 1;
    let (executors, tokens) = mixdog_rt::exec::boot(config).expect("the executors");
    let (started, held_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let holder = tokens
        .pty_io
        .submit(&CancellationToken::new(), move |_| {
            started.send(()).unwrap();
            let _ = held.recv_timeout(std::time::Duration::from_secs(60));
        })
        .expect("io-pty takes the holder");
    held_started.recv_timeout(std::time::Duration::from_secs(60)).expect("the only io-pty thread is held");
    let dir = tempfile::tempdir().unwrap();
    let logs = [dir.path().join("w.stdout.log"), dir.path().join("w.stderr.log")];
    for log in &logs {
        std::fs::write(log, b"").unwrap();
    }
    let writer = super::super::spill::LogWriter::new(tokens.pty_io, &logs[0], &logs[1]);
    let pty_queue = || executors.diagnostics().lanes.into_iter().find(|l| l.kind == mixdog_rt::LaneKind::PtyIo).unwrap().queue_depth;
    let mut push = Box::pin(writer.push(0, b"never\n".to_vec()));
    assert!(futures::FutureExt::now_or_never(&mut push).is_none(), "the drain waits for an io-pty thread");
    assert_eq!(pty_queue(), 1);
    let closed = mixdog_rt::time::timeout(std::time::Duration::from_secs(60), writer.close(std::time::Duration::ZERO))
        .await
        .expect("closing returns while the drain waits");
    assert_eq!(closed, super::super::spill::LogsClosed::Incomplete);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), push).await.expect("the waiting drain is withdrawn");
    assert_eq!(pty_queue(), 0, "the drain left the lane's queue");
    assert_eq!(writer.gaps(), [Some(0), None]);
    drop(release);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), holder).await.expect("the holder ends").unwrap();
    assert_eq!(std::fs::read_to_string(&logs[0]).unwrap(), "", "nothing is written after the writer was given up");
}

#[tokio::test]
async fn a_real_non_zero_exit_keeps_its_code() {
    let rig = real_rig();
    let text = body(rig.shell.call(&ctx(&rig, "r2"), serde_json::json!({"command": "exit 3"})).await);
    assert_eq!(text, "[exit code: 3]\n\n(no output)");
}

#[tokio::test]
async fn a_real_command_over_its_time_limit_is_killed_with_nodes_text() {
    let rig = real_rig();
    let err = rig.shell.call(&ctx(&rig, "r3"), serde_json::json!({"command": format!("echo begin; {LONG_SLEEP}"), "timeout_ms": 1000})).await.unwrap_err();
    assert!(matches!(err.code, ToolErrorCode::DeadlineExceeded { partial: true }));
    // How much output a slow shell start got in before the kill varies; the status text does not.
    assert!(
        err.message_for_model
            .starts_with("Error: [shell-run-failed] [timeout: 1000ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\n"),
        "{}",
        err.message_for_model
    );
}

#[tokio::test]
async fn a_real_background_command_is_cancelled_through_the_task_tool() {
    let rig = real_rig();
    let started = body(rig.shell.call(&ctx(&rig, "r4"), serde_json::json!({"command": LONG_SLEEP, "background": true})).await);
    assert!(started.ends_with("\nstarted in the background"), "{started}");
    let c = ctx(&rig, "r5");
    let cancelled = body(rig.task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-r4"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-r4\ncancelled: shell/shell");
    let read = body(rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-r4"})).await);
    assert!(read.contains("status: cancelled\nexit_code: 137\n"), "{read}");
}
