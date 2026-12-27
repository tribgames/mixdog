use super::*;
use crate::memory::tests::awaiting::{awaiting, awaiting_for};
use crate::memory::tests::fakes::{Fake, as_postgres_names, dead_pid, pid_file, pid_file_started, serve_data_directory};
use crate::memory::tests::support::preferred_port;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// A postmaster that is starting up: it reads the startup packet and answers it with
/// `FATAL: the database system is starting up` (57P03).
async fn refuse_startup(mut socket: tokio::net::TcpStream) -> std::io::Result<()> {
    let len = socket.read_u32().await?;
    let mut rest = vec![0_u8; usize::try_from(len).unwrap() - 4];
    socket.read_exact(&mut rest).await?;
    let mut body = Vec::new();
    for (code, text) in [(b'S', "FATAL"), (b'V', "FATAL"), (b'C', "57P03"), (b'M', "the database system is starting up")] {
        body.push(code);
        body.extend_from_slice(text.as_bytes());
        body.push(0);
    }
    body.push(0);
    let mut reply = vec![b'E'];
    reply.extend_from_slice(&u32::try_from(body.len() + 4).unwrap().to_be_bytes());
    reply.extend_from_slice(&body);
    socket.write_all(&reply).await?;
    socket.shutdown().await
}

/// The port the start asks `healthcheckPg` through: a postmaster that answers once `up` is set. Every question is counted and announced on `seen`, so a test knows
/// the step the start has reached (the two reuse checks, then the first question of the recovery wait) without any wait of its own.
struct Probe {
    up: AtomicBool,
    calls: AtomicUsize,
    seen: tokio::sync::mpsc::UnboundedSender<()>,
}

impl Health for Probe {
    fn healthy(&self, _port: u16) -> futures::future::BoxFuture<'static, bool> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let _ = self.seen.send(());
        let answer = self.up.load(Ordering::SeqCst);
        Box::pin(async move { answer })
    }
}

impl Probe {
    fn new() -> (Arc<Self>, tokio::sync::mpsc::UnboundedReceiver<()>) {
        let (seen, questions) = tokio::sync::mpsc::unbounded_channel();
        (Arc::new(Self { up: AtomicBool::new(false), calls: AtomicUsize::new(0), seen }), questions)
    }

    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

/// `n` questions of the probe, under one deadline that names what is awaited.
async fn questions(seen: &mut tokio::sync::mpsc::UnboundedReceiver<()>, n: usize, what: &str) {
    for _ in 0..n {
        awaiting_for(Duration::from_secs(10), what, seen.recv()).await.expect("the probe is alive");
    }
}

type Starting = tokio::task::JoinHandle<Result<PgCluster>>;

/// The cluster directory of the profile `dir`, created.
fn pgdata(dir: &Path) -> PathBuf {
    let pgdata = dir.join("pgdata");
    std::fs::create_dir_all(&pgdata).unwrap();
    pgdata
}

/// A port another process holds is never chosen: the scan goes on above it, as Node's `findFreePort` does (each port probed by a
/// listener on 127.0.0.1, `pg/process.mjs:59,101`; `allocatePort`, `pg/supervisor.mjs:75,84`).
#[tokio::test]
async fn a_held_port_is_skipped_for_the_next_one() {
    let mut skipped = Vec::new();
    let (held, port) = loop {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        if port < u16::MAX {
            break (listener, port);
        }
        skipped.push(listener);
    };
    drop(skipped);
    let chosen = free_port_with(
        port,
        |candidate| async move { if candidate == port { probe_port(candidate).await } else { PortProbe::Free } },
        || async { panic!("fallback must not run when held + 1 is free") },
    )
    .await
    .expect("a free port above the held one");
    assert_eq!(chosen, port + 1, "the held port {port} is skipped for the next one");
    drop(held);
}

#[tokio::test]
async fn an_excluded_port_span_falls_back_to_an_os_assigned_port() {
    const FALLBACK_PORT: u16 = 61_234;
    let chosen = free_port_with(
        DEFAULT_PORT,
        |_| async { PortProbe::Unavailable(std::io::Error::from(std::io::ErrorKind::PermissionDenied).to_string()) },
        || async { Ok(FALLBACK_PORT) },
    )
    .await
    .expect("OS-assigned fallback port when preferred span is excluded");
    assert_eq!(chosen, FALLBACK_PORT);
}

#[tokio::test]
async fn a_non_port_bind_error_is_surfaced_without_misreporting_no_free_port() {
    let err = free_port_with(
        DEFAULT_PORT,
        |_| async { PortProbe::Error(std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "loopback down")) },
        || async { panic!("fallback must not run after a non-port bind error") },
    )
    .await
    .expect_err("non-port bind error fails immediately");
    assert!(err.message().contains("loopback down"), "OS error must be preserved: {}", err.message());
    assert!(err.message().contains(&DEFAULT_PORT.to_string()), "failing port must be named: {}", err.message());
}

#[tokio::test]
async fn an_exhausted_span_with_failed_fallback_reports_both_causes() {
    let err = free_port_with(
        DEFAULT_PORT,
        |_| async { PortProbe::Unavailable("permission denied (os error 10013)".to_owned()) },
        || async { Err(std::io::Error::new(std::io::ErrorKind::OutOfMemory, "no buffer space")) },
    )
    .await
    .expect_err("exhausted span and failed fallback returns an error");
    assert!(err.message().contains("55432-55632"), "{}", err.message());
    assert!(err.message().contains("os error 10013"), "{}", err.message());
    assert!(err.message().contains("no buffer space"), "{}", err.message());
}

#[tokio::test]
async fn a_postmaster_still_starting_up_is_not_ready() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let _ = refuse_startup(socket).await;
        }
    });
    let connected = tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok();
    let probed = serving(port, Path::new("pgdata"), mixdog_rt::testing::tokens().durability_io).await;
    server.abort();
    let _ = server.await;
    assert!(connected, "the port takes connections");
    assert!(probed.as_ref().is_err_and(|refused| refused.contains("the database system is starting up")), "a refused session is not readiness: {probed:?}");
}

/// `pg_ctl start`'s output is kept whole at the size a start writes (Node keeps all of it, `process.mjs:401-406`, so its failure text is the same), and
/// only the last `OUTPUT_TAIL` bytes of a postmaster that keeps writing into the inherited pipe.
#[test]
fn the_start_output_keeps_a_failure_whole_and_only_the_tail_of_a_flood() {
    let failure = b"pg_ctl: another server might be running; trying to start server anyway\n";
    let mut kept = Vec::new();
    keep_tail(&mut kept, failure);
    assert_eq!(kept, failure);
    for _ in 0..(2 * OUTPUT_TAIL / failure.len()) {
        keep_tail(&mut kept, failure);
    }
    keep_tail(&mut kept, b"the last line");
    assert_eq!(kept.len(), OUTPUT_TAIL);
    assert!(kept.ends_with(b"the last line"));
}

/// A Linux runtime child gets no `LD_LIBRARY_PATH`: the `/bin/sh` that `pg_ctl` starts would load the bundled `libreadline` (#642).
#[cfg(target_os = "linux")]
#[test]
fn the_linux_runtime_env_sets_no_library_path() {
    assert!(!PgRuntime::new("/runtime").env().contains_key("LD_LIBRARY_PATH"));
}

/// The start failure's output text is Node's `r.stderr || r.stdout` trimmed after the choice (`process.mjs:459-467`): a stderr of only whitespace is
/// chosen, so stdout is not shown; an empty stderr falls back to stdout.
#[test]
fn the_start_output_chooses_stderr_before_trimming_as_node() {
    let output = StartOutput::default();
    output.stderr.lock().unwrap().extend_from_slice(b" \r\n");
    output.stdout.lock().unwrap().extend_from_slice(b"waiting for server to start....\n");
    assert_eq!(output.text(), None);
    output.stderr.lock().unwrap().clear();
    assert_eq!(output.text().as_deref(), Some("waiting for server to start...."));
}

/// A test run's clusters are made without initdb's flushes (the sixteen-at-once start of the suites queued on the disk for minutes);
/// a production start keeps them.
#[test]
fn initdb_skips_its_flushes_exactly_where_this_process_elides_its_own() {
    let data = Path::new("pgdata");
    assert!(initdb_args(data, None, true).contains(&"--no-sync".to_owned()));
    assert!(!initdb_args(data, None, false).contains(&"--no-sync".to_owned()));
    assert_eq!(initdb_args(data, Some(Path::new("share")), false)[..4], ["-D", "pgdata", "-L", "share"]);
}

/// A start over the profile `dir` (whose cluster exists and which holds no runtime: a start that gets as far as running `pg_ctl` fails there), run as a task.
fn start_in(dir: &Path, probe: &Arc<Probe>, recovery_wait: Duration, lock_wait: Duration, cancel: &CancellationToken) -> Starting {
    std::fs::write(pgdata(dir).join("PG_VERSION"), "16\n").unwrap();
    let (dir, probe, cancel) = (dir.to_owned(), probe.clone(), cancel.clone());
    tokio::spawn(async move {
        let lane = mixdog_rt::testing::tokens().durability_io;
        let start = Start { health: Some(probe), recovery_wait, lock_wait, before_spawn: None };
        PgCluster::ensure(PgRuntime::new(dir.join("no-runtime")), &dir, preferred_port(), lane, Processes::for_tests(), &cancel, &start, &|| true).await
    })
}
/// `postmaster.pid` whole, its writer `pid`, which recorded its start now (a process already running is its writer), its eighth line the
/// postmaster's own word on its state (`starting` until it accepts sessions, then `ready`).
fn pid_file_saying(data: &Path, pid: u32, port: u16, status: &str) {
    pid_file_started_saying(data, pid, crate::memory::tests::fakes::now_seconds(), port, status);
}

/// The same file, its writer's recorded start `started` (Unix seconds).
fn pid_file_started_saying(data: &Path, pid: u32, started: u64, port: u16, status: &str) {
    std::fs::write(data.join("postmaster.pid"), format!("{pid}\n{}\n{started}\n{port}\n\n127.0.0.1\n0\n{status}\n", data.display())).unwrap();
}

/// A recorded start an hour before now: a process running now that holds the file's pid started after it, and is not its writer.
fn an_hour_ago() -> u64 {
    crate::memory::tests::fakes::now_seconds() - 3600
}
/// A start that is waiting for an alive, silent postmaster whose file says `status`: the two reuse checks and the first question of the
/// recovery wait are in.
async fn waiting_start(dir: &Path, port: u16, status: &str) -> (Fake, Arc<Probe>, tokio::sync::mpsc::UnboundedReceiver<()>, CancellationToken, Starting) {
    let postmaster = Fake::postmaster(dir, &pgdata(dir));
    pid_file_saying(&pgdata(dir), postmaster.id(), port, status);
    let (probe, mut seen) = Probe::new();
    let cancel = CancellationToken::new();
    let starting = start_in(dir, &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &cancel);
    questions(&mut seen, 3, "the start to reach the recovery wait (two reuse checks, then the first question of the wait)").await;
    assert_eq!(probe.calls(), 3);
    (postmaster, probe, seen, cancel, starting)
}
/// One explicit quarter second of the held clock, and the probe question that follows it.
async fn step(seen: &mut tokio::sync::mpsc::UnboundedReceiver<()>) {
    tokio::time::advance(READY_POLL).await;
    questions(seen, 1, "the next question of the recovery wait after a quarter second").await;
}
/// `waitForPostmasterReady` (`supervisor.mjs:342-352`), through the start, on a clock the test moves a quarter second at a time, for a postmaster
/// that says it is ready and refuses every session (all its connections taken, say). The wait began (the probe's third question), the start is
/// still waiting at 29.75 s, and at 30.0 s, after the question made at that instant, it refuses, naming the session's refusal.
#[tokio::test(start_paused = true)]
async fn a_start_waits_thirty_seconds_for_a_ready_postmaster_that_refuses_sessions_and_then_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let (postmaster, probe, mut seen, _cancel, starting) = waiting_start(dir.path(), 55_901, "ready").await;
    let written = std::fs::read(dir.path().join("pgdata").join("postmaster.pid")).unwrap();
    for taken in 1..=119 {
        step(&mut seen).await;
        assert_eq!(probe.calls(), 3 + taken, "one question per quarter second");
        assert!(!starting.is_finished(), "still waiting at {} ms", taken * 250);
    }
    step(&mut seen).await;
    assert_eq!(probe.calls(), 123, "the last question is the one at 30 s");
    let refused = awaiting("the refusal at 30 s", starting).await.unwrap().err().expect("refused");
    assert_eq!(
        refused.message(),
        format!(
            "postgres runtime: [supervisor-pg] existing postmaster PID {} remains alive but unhealthy (the test's probe refused the session); refusing concurrent start",
            postmaster.id()
        )
    );
    assert_eq!(std::fs::read(dir.path().join("pgdata").join("postmaster.pid")).unwrap(), written, "the file of a proven live writer is never removed");
}
/// A postmaster that says it is still starting (its redo after an unclean shutdown) is waited for past the 30 s, here 45 s, and attached to once it
/// answers: a start neither refuses it nor starts another beside it.
#[tokio::test(start_paused = true)]
async fn a_start_waits_past_thirty_seconds_for_a_postmaster_still_recovering_and_attaches() {
    let dir = tempfile::tempdir().unwrap();
    let (_postmaster, probe, mut seen, _cancel, starting) = waiting_start(dir.path(), 55_908, "starting").await;
    for taken in 1..=180 {
        step(&mut seen).await;
        assert!(!starting.is_finished(), "still waiting at {} ms", taken * 250);
    }
    probe.up.store(true, Ordering::SeqCst);
    step(&mut seen).await;
    let cluster = awaiting("the attach", starting).await.unwrap().expect("attached");
    assert_eq!(cluster.port(), 55_908);
}
/// The same wait, the postmaster coming up at 10 s: the next question attaches to it and the start starts nothing.
#[tokio::test(start_paused = true)]
async fn a_start_attaches_to_a_postmaster_that_comes_up_while_it_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let (_postmaster, probe, mut seen, _cancel, starting) = waiting_start(dir.path(), 55_902, "ready").await;
    for _ in 1..=40 {
        step(&mut seen).await;
        assert!(!starting.is_finished());
    }
    probe.up.store(true, Ordering::SeqCst);
    step(&mut seen).await;
    let cluster = awaiting("the attach", starting).await.unwrap().expect("attached");
    assert_eq!(probe.calls(), 3 + 41);
    assert_eq!(cluster.port(), 55_902);
    assert!(dir.path().join("pgdata").join("postmaster.pid").exists());
}
/// A stop (the start's cancel) ends the wait at once, with no quarter second passing and no further question.
#[tokio::test(start_paused = true)]
async fn a_stop_ends_the_wait_for_an_alive_postmaster() {
    let dir = tempfile::tempdir().unwrap();
    let (_postmaster, probe, _seen, cancel, starting) = waiting_start(dir.path(), 55_906, "starting").await;
    cancel.cancel();
    let ended = awaiting_for(Duration::from_secs(5), "the cancelled wait to end", starting).await.unwrap().err().expect("cancelled");
    assert_eq!(ended.message(), "postgres runtime: the start was cancelled before postgres was ready");
    assert_eq!(probe.calls(), 3, "no question after the cancel");
    assert!(dir.path().join("pgdata").join("postmaster.pid").exists(), "a postmaster that is not ours is left alone");
}
/// A killed core's postmaster is gone and leaves its file: no process has its pid, so its writer is proven gone, and the start removes the
/// leftover as PostgreSQL removes the file of a dead pid, then goes on to its own postmaster (here as far as `pg_ctl`, which the empty runtime
/// lacks).
#[tokio::test]
async fn a_start_removes_the_pid_file_a_dead_postmaster_left() {
    let dir = tempfile::tempdir().unwrap();
    let file = pgdata(dir.path()).join("postmaster.pid");
    pid_file_started(&pgdata(dir.path()), dead_pid(dir.path()), an_hour_ago(), 55_903);
    let (probe, _seen) = Probe::new();
    let starting = start_in(dir.path(), &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &CancellationToken::new());
    let failed = awaiting("the start to fail at pg_ctl", starting).await.unwrap().err().expect("no runtime to start");
    assert!(failed.message().contains("pg_ctl"), "the start reached pg_ctl: {}", failed.message());
    assert!(!file.exists(), "the leftover was removed before the start");
}
/// After a reboot (or once its writer died) a file's pid can name another live process, a postgres or not: one that started after the start
/// the file records is not its writer, whatever its name. Its file is a leftover, removed before the start, and the start goes on to its own
/// postmaster; a `starting` in it is no reason to wait.
#[tokio::test]
async fn a_leftover_pid_file_whose_pid_a_later_process_holds_is_removed_and_the_start_goes_on() {
    for (image, status) in [("notapostmaster", "ready"), ("postgres", "starting")] {
        let dir = tempfile::tempdir().unwrap();
        let other = Fake::new(dir.path(), image);
        let file = pgdata(dir.path()).join("postmaster.pid");
        pid_file_started_saying(&pgdata(dir.path()), other.id(), an_hour_ago(), 55_904, status);
        let (probe, _seen) = Probe::new();
        let starting = start_in(dir.path(), &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &CancellationToken::new());
        let failed = awaiting("the start to fail at pg_ctl", starting).await.unwrap().err().expect("no runtime to start");
        assert!(failed.message().contains("pg_ctl"), "{image}: {}", failed.message());
        assert!(!file.exists(), "{image}: the leftover was removed");
        assert!(mixdog_statefile::process_exists(other.id()), "{image}: the process that holds its pid was left alone");
    }
}
/// A file speaks for its writer only when the process holding its pid was already running at the start the file records (`pg_ctl`'s 2 s
/// allowance between the two included); one that started later, or no process at all, proves the writer gone, and a holder whose start cannot be
/// read, or a file with no start, proves nothing: such a file is neither followed, nor signalled, nor removed.
#[test]
fn a_pid_file_speaks_for_its_writer_only_when_its_pid_s_holder_ran_at_its_recorded_start() {
    let alive = |started| Writer::Alive(Postmaster { pid: 7, started });
    #[cfg(not(target_os = "linux"))]
    {
        assert_eq!(judge(Some(100), 7, Holder::Started(90)), alive(100));
        assert_eq!(judge(Some(100), 7, Holder::Started(102)), alive(100), "within pg_ctl's allowance");
        assert_eq!(judge(Some(100), 7, Holder::Started(103)), Writer::Gone(7));
        assert_eq!(judge(None, 7, Holder::Started(90)), Writer::Unproven(7));
    }
    // Linux tells where the holder works instead of when it started.
    #[cfg(target_os = "linux")]
    {
        assert_eq!(judge(Some(100), 7, Holder::Here), alive(100));
        assert_eq!(judge(Some(100), 7, Holder::Elsewhere), Writer::Gone(7));
        assert_eq!(judge(None, 7, Holder::Here), Writer::Unproven(7));
    }
    assert_eq!(judge(Some(100), 7, Holder::None), Writer::Gone(7));
    assert_eq!(judge(None, 7, Holder::None), Writer::Gone(7), "a dead pid proves its writer gone without a start");
    assert_eq!(judge(Some(100), 7, Holder::Unreadable), Writer::Unproven(7));
    assert_eq!(signalled(Writer::Unproven(7), StopDispatch::AlreadyAbsent).map_err(|outcome| matches!(outcome, StopDispatch::Failed(_))), Err(true));
}
/// A stop signals only the proven writer of the file: a process that took the pid of a file's writer after it ended is never signalled, and
/// the stop reports the postmaster absent.
#[tokio::test]
async fn a_stop_never_signals_a_process_that_took_a_leftover_s_pid() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    let other = Fake::new(dir.path(), "postgres");
    pid_file_started_saying(&data, other.id(), an_hour_ago(), 55_926, "ready");
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let dispatched = dispatch_fast_stop(&runtime, &Processes::for_tests(), lane, &data, None, StopDispatch::ExternalStartUnresolved).await;
    assert_eq!(dispatched, StopDispatch::AlreadyAbsent);
    assert_eq!(initiate_fast_stop(&runtime, &data, None).collect().await, StopDispatch::AlreadyAbsent, "so does a stop started late");
    assert!(mixdog_statefile::process_exists(other.id()), "the process was not signalled");
}
/// The step a live postmaster is at is named from its own records (`DBState`, `pg_control.h`: 1 shut down, 4 in crash recovery): a pid file
/// that says `starting` over a control file in crash recovery is a replay after an unclean shutdown; one that says `starting` over any other
/// state (a normal start another process began, or no control file yet) and one that says `ready` are a start, never crash recovery.
#[tokio::test]
async fn a_live_postmaster_s_step_is_named_from_its_pid_file_and_its_control_file() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    let global = data.join("global");
    std::fs::create_dir_all(&global).unwrap();
    let control = |state: u32| {
        let mut bytes = vec![0_u8; 32];
        bytes[16..20].copy_from_slice(&state.to_ne_bytes());
        std::fs::write(global.join("pg_control"), bytes).unwrap();
    };
    let says = |status: &str| PostmasterRecord { pid: Some(1), started: None, port: Some(5432), status: Some(status.to_owned()) };
    control(4);
    assert_eq!(postmaster_phase(lane, &data, &says("starting")).await, OpeningPhase::Recovering);
    assert_eq!(postmaster_phase(lane, &data, &says("ready")).await, OpeningPhase::Starting, "a file that says ready");
    control(1);
    assert_eq!(postmaster_phase(lane, &data, &says("starting")).await, OpeningPhase::Starting, "a clean start another process began");
    std::fs::remove_file(global.join("pg_control")).unwrap();
    assert_eq!(postmaster_phase(lane, &data, &says("starting")).await, OpeningPhase::Starting, "no control file");
}
/// What a start reported to its owner: the steps it named and the clusters it handed over.
#[derive(Default)]
struct Reported {
    phases: std::sync::Mutex<Vec<OpeningPhase>>,
    handed: AtomicUsize,
}

impl Launch for Reported {
    fn admit(&self) -> bool {
        true
    }

    fn established(&self, cluster: PgCluster) -> PgCluster {
        self.handed.fetch_add(1, Ordering::SeqCst);
        cluster
    }

    fn phase(&self, phase: OpeningPhase) {
        self.phases.lock().unwrap().push(phase);
    }
}
/// A second core that finds the first one's start under way, the spawn lock held while the first one's postmaster replays its log after an
/// unclean shutdown, follows it however long that takes: each of its lock waits that runs out is no error, it names the step the winner's
/// postmaster is at, and it attaches once that postmaster answers, never taking the lock or starting a postmaster of its own.
#[tokio::test]
async fn a_second_starter_follows_the_winner_through_its_recovery_and_attaches() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    // The winner is another process: its record in the lock (`<pid> <ms> <token>`, as Node writes it) names a live pid.
    let winner = Fake::new(dir.path(), "winner");
    let lock_file = dir.path().join("pg-spawn.lock");
    let record = format!("{} {} winner-token\n", winner.id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
    std::fs::write(&lock_file, &record).unwrap();
    let postmaster = Fake::postmaster(dir.path(), &data);
    pid_file_saying(&data, postmaster.id(), 55_919, "starting");
    let mut control = vec![0_u8; 32];
    control[16..20].copy_from_slice(&4_u32.to_ne_bytes());
    std::fs::create_dir_all(data.join("global")).unwrap();
    std::fs::write(data.join("global").join("pg_control"), control).unwrap();
    let (probe, mut seen) = Probe::new();
    let reported = Arc::new(Reported::default());
    let starting = {
        let (profile, probe, reported) = (dir.path().to_owned(), probe.clone(), reported.clone());
        tokio::spawn(async move {
            let lane = mixdog_rt::testing::tokens().durability_io;
            let start = Start { health: Some(probe), recovery_wait: RECOVERY_WAIT, lock_wait: Duration::from_millis(20), before_spawn: None };
            let runtime = PgRuntime::new(profile.join("no-runtime"));
            PgCluster::ensure(runtime, &profile, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &*reported).await
        })
    };
    questions(&mut seen, 4, "the check before the lock, then the check after each of three lock waits that ran out").await;
    assert!(!starting.is_finished(), "a winner still recovering is followed, not an error");
    assert!(reported.phases.lock().unwrap().iter().all(|phase| *phase == OpeningPhase::Recovering), "the winner's step is the follower's");
    assert!(!reported.phases.lock().unwrap().is_empty());
    probe.up.store(true, Ordering::SeqCst);
    let cluster = awaiting("the attach", starting).await.unwrap().expect("attached to the winner's postmaster");
    assert_eq!(cluster.port(), 55_919);
    assert_eq!(reported.handed.load(Ordering::SeqCst), 1);
    assert_eq!(std::fs::read_to_string(&lock_file).unwrap(), record, "the follower never took the winner's lock");
}
/// After a crash another profile's postmaster can hold the port this profile's `postmaster.pid` records, and it answers a session: the start
/// attaches only to a server that names this data directory as its own, and starts its own postmaster otherwise (#437).
#[tokio::test]
async fn only_a_server_that_serves_this_data_directory_is_attached() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let (ours, theirs) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let (data, other) = (pgdata(ours.path()), pgdata(theirs.path()));
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let named = Arc::new(std::sync::Mutex::new(as_postgres_names(&other)));
    let server = tokio::spawn(serve_data_directory(listener, named.clone()));
    pid_file_started(&data, dead_pid(ours.path()), an_hour_ago(), port);
    let start = Start { health: None, recovery_wait: RECOVERY_WAIT, lock_wait: SPAWN_LOCK_WAIT, before_spawn: None };
    let ensure = || {
        let (profile, start) = (ours.path().to_owned(), start.clone());
        async move {
            let runtime = PgRuntime::new(profile.join("no-runtime"));
            PgCluster::ensure(runtime, &profile, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true).await
        }
    };

    let refused = serving(port, &data, lane).await.expect_err("another profile's server");
    assert!(refused.contains("serves another data directory"), "{refused}");
    let failed = ensure().await.err().expect("not attached to another profile's server");
    assert!(failed.message().contains("pg_ctl start failed"), "the start went on to a postmaster of its own: {}", failed.message());

    assert!(!data.join("postmaster.pid").exists(), "the file its dead writer left was removed before that start");

    *named.lock().unwrap() = as_postgres_names(&data);
    pid_file_started(&data, dead_pid(ours.path()), an_hour_ago(), port);
    serving(port, &data, lane).await.expect("this profile's server");
    assert_eq!(ensure().await.expect("attached").port(), port);
    server.abort();
}
/// A `postmaster.pid` that says `starting` under a pid another postgres holds, one that started after the start the file records (a pid handed
/// out again), is not waited on: only its proven writer is waited for past the start's deadline, so the failed `pg_ctl` ends the start with its
/// cause.
#[tokio::test]
async fn a_start_does_not_wait_on_a_starting_pid_file_whose_pid_a_later_postgres_holds() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let other = Fake::new(dir.path(), "postgres");
    let (probe, _seen) = Probe::new();
    let (written, pid) = (data.clone(), other.id());
    let start = Start {
        health: Some(probe),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |port: u16| -> futures::future::BoxFuture<'static, ()> {
            pid_file_started_saying(&written, pid, an_hour_ago(), port, "starting");
            Box::pin(async {})
        })),
    };
    let profile = dir.path().to_owned();
    let starting = tokio::spawn(async move {
        PgCluster::ensure(runtime, &profile, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true).await
    });
    let failed = awaiting("the start to end with pg_ctl's failure", starting).await.unwrap().err().expect("not waited on");
    assert!(failed.message().contains("pg_ctl start failed"), "{}", failed.message());
}
/// A stop during the wait for a postmaster this start spawned ends the wait at once: the start hands that postmaster to the stop's record (its
/// file names it alive, so the stop can reach it) and ends with the cancel, without waiting for it to come up.
#[tokio::test]
async fn a_stop_ends_the_wait_for_a_postmaster_this_start_spawned_and_hands_it_over() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let postmaster = Fake::postmaster(dir.path(), &data);
    let (probe, mut seen) = Probe::new();
    let (written, pid) = (data.clone(), postmaster.id());
    let start = Start {
        health: Some(probe.clone()),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |port: u16| -> futures::future::BoxFuture<'static, ()> {
            pid_file_saying(&written, pid, port, "starting");
            Box::pin(async {})
        })),
    };
    let (cancel, reported) = (CancellationToken::new(), Arc::new(Reported::default()));
    let starting = {
        let (profile, cancel, reported) = (dir.path().to_owned(), cancel.clone(), reported.clone());
        tokio::spawn(async move { PgCluster::ensure(runtime, &profile, preferred_port(), lane, Processes::for_tests(), &cancel, &start, &*reported).await })
    };
    questions(&mut seen, 1, "the first readiness question after the spawn").await;
    cancel.cancel();
    let ended = awaiting("the cancelled start", starting).await.unwrap().err().expect("cancelled");
    assert_eq!(ended.message(), "postgres runtime: the start was cancelled before postgres was ready");
    assert_eq!(reported.handed.load(Ordering::SeqCst), 1, "the spawned postmaster went to the stop's record");
    assert_eq!(probe.calls(), 1, "no question after the cancel");
}
/// The only path PostgreSQL's tools put in a shell command is the runtime's: a runtime folder that shell would rewrite is refused before
/// anything is made, once, with what the user can do (the remedies the memory pane names). The profile reaches PostgreSQL with no shell in
/// between, so what a shell would rewrite there is kept; a name outside ASCII that the system carries reaches it as it is.
#[tokio::test]
async fn a_folder_postgres_cannot_be_handed_is_refused_with_what_to_do() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    // `cmd.exe` replaces `%PATH%`; `/bin/sh` inside double quotes replaces `$b`.
    let held = if cfg!(windows) { "a%PATH%b" } else { "a$b" };
    let profile = dir.path().join("profile");
    let runtime_dir = dir.path().join(held);
    let (probe, _seen) = Probe::new();
    let start = Start { health: Some(probe), recovery_wait: RECOVERY_WAIT, lock_wait: SPAWN_LOCK_WAIT, before_spawn: None };
    let refused =
        PgCluster::ensure(PgRuntime::new(&runtime_dir), &profile, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true)
            .await
            .err()
            .expect("refused");
    assert!(matches!(refused, MemoryError::UnsupportedPath(_)), "{}", refused.message());
    let told = refused.message();
    assert!(told.contains(runtime_dir.to_str().unwrap()) && told.contains("set MIXDOG_DATA_DIR") && told.contains("empty memory"), "{told}");
    assert!(told.ends_with("then restart Mixdog."), "{told}");
    assert!(!profile.exists(), "nothing was made");
    assert_eq!(unusable_path(&dir.path().join(held), false), None, "a profile is never in a shell command");

    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{CP_UTF8, GetACP};
        assert!(unusable_path(Path::new("C:/a%NOT_SET%b"), true).is_some(), "whether a name is set is not known until the command runs");
        assert_eq!(unusable_path(Path::new("C:/a%b"), true), None, "one % opens nothing");
        // No ANSI code page holds a character outside the Basic Multilingual Plane.
        // SAFETY: a plain query.
        let utf8 = unsafe { GetACP() } == CP_UTF8;
        let emoji = unusable_path(Path::new("C:/Users/\u{1f600}"), false);
        assert_eq!(emoji.is_some(), !utf8, "{emoji:?}");
        assert!(emoji.is_none_or(|why| why.contains('\u{1f600}') && why.contains("system code page")));
    }
    #[cfg(unix)]
    {
        assert_eq!(unusable_path(Path::new("/home/\u{AE40}\u{D604}\u{CCA0}/.mixdog"), true), None, "a name outside ASCII reaches PostgreSQL as its bytes");
        for kept in ["/a\\b", "/a!b", "/a'b"] {
            assert_eq!(unusable_path(Path::new(kept), true), None, "{kept:?} stands for itself inside double quotes");
        }
        for rewritten in ["/a\"b", "/a`b", "/a$b", "/a\\$b", "/a\\\\b"] {
            assert!(unusable_path(Path::new(rewritten), true).is_some(), "{rewritten:?}");
        }
        assert!(unusable_path(Path::new("/a\nb"), false).is_some(), "postmaster.pid holds the data folder on one line");
    }
}
/// The data folder `C:/Users/김현철/.mixdog/data/pgdata` in code page 949, as PostgreSQL on a Korean Windows writes it into its files.
const FOLDER_IN_CODE_PAGE: &[u8] = b"C:/Users/\xb1\xe8\xc7\xf6\xc3\xb6/.mixdog/data/pgdata";

/// `postmaster.pid` of a postmaster whose data folder is named outside ASCII: line two holds the folder in the system code page.
fn pid_file_in_code_page(data: &Path, pid: u32, started: u64, port: u16) {
    let bytes = [format!("{pid}\n").as_bytes(), FOLDER_IN_CODE_PAGE, format!("\n{started}\n{port}\n").as_bytes()].concat();
    std::fs::write(data.join("postmaster.pid"), bytes).unwrap();
}

/// A runtime whose `pg_ctl` is a stand-in that takes none of its arguments and exits at once with an error.
/// `choice` refuses the arguments at once; `ping` would first ask the network for a host named `start`.
fn runtime_with_failing_pg_ctl(dir: &Path) -> PgRuntime {
    let runtime = PgRuntime::new(dir.join("runtime"));
    let image = runtime.bin("pg_ctl");
    std::fs::create_dir_all(image.parent().unwrap()).unwrap();
    std::fs::copy(if cfg!(windows) { r"C:\Windows\System32\choice.exe" } else { "/bin/sleep" }, &image).unwrap();
    runtime
}

/// A profile under a Korean user name leaves bytes that are not UTF-8 on line two of `postmaster.pid` (#437): the start still sees the
/// postmaster it started ready on its port, a later start attaches to it, and the stop still reads the pid it signals.
#[tokio::test]
async fn a_pid_file_naming_the_data_folder_in_the_system_code_page_still_gives_pid_and_port() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let postmaster = Fake::postmaster(dir.path(), &data);
    let (probe, _seen) = Probe::new();
    probe.up.store(true, Ordering::SeqCst);
    let chosen = Arc::new(AtomicU16::new(0));
    let (written, told, pid) = (data.clone(), chosen.clone(), postmaster.id());
    let start = Start {
        health: Some(probe),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |port: u16| -> futures::future::BoxFuture<'static, ()> {
            told.store(port, Ordering::SeqCst);
            pid_file_in_code_page(&written, pid, crate::memory::tests::fakes::now_seconds(), port);
            Box::pin(async {})
        })),
    };
    let ensure = |start: &Start| {
        let (runtime, dir, start) = (runtime.clone(), dir.path().to_owned(), start.clone());
        async move { PgCluster::ensure(runtime, &dir, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true).await }
    };

    let started = ensure(&start).await.expect("the start sees its postmaster ready");
    assert_eq!(started.port(), chosen.load(Ordering::SeqCst));
    let attached = ensure(&Start { before_spawn: None, ..start }).await.expect("a later start attaches to the running postmaster");
    assert_eq!(attached.port(), started.port());
    assert_eq!(recorded_postmaster(lane, &data).await.unwrap().map(|postmaster| postmaster.pid), Some(pid), "the stop's record reads its writer");

    let gone = dir.path().join("gone");
    std::fs::create_dir_all(&gone).unwrap();
    pid_file_in_code_page(&data, dead_pid(&gone), an_hour_ago(), started.port());
    let dispatched = dispatch_fast_stop(&runtime, &Processes::for_tests(), lane, &data, None, StopDispatch::ExternalStartUnresolved).await;
    assert_eq!(dispatched, StopDispatch::AlreadyAbsent, "the stop reads the pid and finds it gone");
    assert_eq!(initiate_fast_stop(&runtime, &data, None).collect().await, StopDispatch::AlreadyAbsent, "so does a stop started late");
}

/// `text` as PostgreSQL writes it on this system: in the system code page on Windows (`None` when that code page lacks one of its characters),
/// as its UTF-8 bytes elsewhere.
fn in_system_encoding(text: &str) -> Option<Vec<u8>> {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Globalization::{CP_ACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
        let wide: Vec<u16> = text.encode_utf16().collect();
        let (mut bytes, mut defaulted) = (vec![0u8; wide.len() * 4], 0);
        // SAFETY: `wide` and `bytes` are this function's own, with their lengths; `defaulted` is an out-parameter.
        let written = unsafe {
            WideCharToMultiByte(
                CP_ACP,
                WC_NO_BEST_FIT_CHARS,
                wide.as_ptr(),
                wide.len() as i32,
                bytes.as_mut_ptr(),
                bytes.len() as i32,
                std::ptr::null(),
                &mut defaulted,
            )
        };
        bytes.truncate(usize::try_from(written).unwrap());
        (written > 0 && defaulted == 0).then_some(bytes)
    }
    #[cfg(unix)]
    Some(text.as_bytes().to_vec())
}

/// A start that fails names its cause: the session refusal it saw last, and what this attempt wrote to the server log, each message once (a
/// postmaster that is not ready logs the same refusal for every probe), decoded as it was written, so the data folder the log names reads as the
/// user's folder (#437: `김현철`, written in the system code page). What earlier starts wrote to the log is theirs, not this failure's.
/// PostgreSQL's own refusal of a `postmaster.pid` whose pid another process holds reaches the user whole, its hint included, and only the line
/// prefix the core's conf sets is removed: a line without it is kept whole wherever it holds `]: `.
#[tokio::test]
async fn a_failed_start_names_the_last_refusal_and_only_what_its_attempt_logged() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(pgdata(dir.path()).join("PG_VERSION"), "16\n").unwrap();
    let log = dir.path().join("pg.log");
    std::fs::write(&log, "2026-01-01 00:00:00 UTC [41]: FATAL:  an earlier start's cause\n").unwrap();
    let refusal = |second: u8| format!("2026-01-01 00:00:0{second} KST [4{second}]: FATAL:  the database system is starting up\n").into_bytes();
    // The reporter's user name, or the first of these the system code page has where it lacks Hangul.
    let (folder, written) = ["김현철", "Zoë", "Δήμητρα", "Дмитрий", "田中"]
        .into_iter()
        .map(|name| format!("C:/Users/{name}/.mixdog/data/pgdata"))
        .find_map(|folder| in_system_encoding(&folder).map(|bytes| (folder, bytes)))
        .expect("a name the system code page has");
    // `CreateLockFile`'s refusal of a live pid (`miscinit.c`, REL_16_4).
    let cause = [
        b"2026-01-01 00:00:03 UTC [42]: FATAL:  lock file \"postmaster.pid\" already exists\n".as_slice(),
        b"2026-01-01 00:00:03 UTC [42]: HINT:  Is another postmaster (PID 4242) running in data directory \"".as_slice(),
        written.as_slice(),
        b"\"?\n".as_slice(),
        b"\tthe statement [7]: kept whole\n".as_slice(),
    ]
    .concat();
    let attempt = [refusal(1), refusal(2), cause].concat();
    let (probe, _seen) = Probe::new();
    // The attempt's lines reach the log once the start has taken its offset, as the postmaster it spawns writes them.
    let start = Start {
        health: Some(probe),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |_port: u16| -> futures::future::BoxFuture<'static, ()> {
            use std::io::Write as _;
            std::fs::OpenOptions::new().append(true).open(&log).unwrap().write_all(&attempt).unwrap();
            Box::pin(async {})
        })),
    };
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let failed = PgCluster::ensure(runtime, dir.path(), preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true)
        .await
        .err()
        .expect("the stand-in pg_ctl fails the start");
    let message = failed.message();
    assert!(message.contains("last session refusal: the test's probe refused the session"), "{message}");
    assert!(message.contains("postgres log:") && message.contains("FATAL:  lock file \"postmaster.pid\" already exists"), "{message}");
    assert!(message.contains(&format!("\nHINT:  Is another postmaster (PID 4242) running in data directory \"{folder}\"?\n")), "{message}");
    assert!(message.contains("\n\tthe statement [7]: kept whole"), "{message}");
    assert_eq!(message.matches("the database system is starting up").count(), 1, "{message}");
    assert!(!message.contains("an earlier start's cause"), "{message}");
}
/// A port another process takes between the start's choice and the postmaster's bind moves the start to the next port whatever language the
/// server logged its bind failure in (a cluster an older build made takes its messages' language from the environment): the port is asked,
/// not the log. A failure on a port nothing holds ends the start.
#[tokio::test]
async fn a_port_taken_before_the_bind_moves_the_start_on_in_any_log_language() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(pgdata(dir.path()).join("PG_VERSION"), "16\n").unwrap();
    let log = dir.path().join("pg.log");
    let tried = Arc::new(std::sync::Mutex::new(Vec::<(u16, Option<std::net::TcpListener>)>::new()));
    let seen = tried.clone();
    let (probe, _seen) = Probe::new();
    let start = Start {
        health: Some(probe),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |port: u16| -> futures::future::BoxFuture<'static, ()> {
            let mut tried = seen.lock().unwrap();
            let held = tried.is_empty().then(|| {
                use std::io::Write as _;
                let bind_failure = "2026-01-01 00:00:01 UTC [42]: 치명적오류:  TCP/IP 소켓을 만들 수 없음\n";
                std::fs::OpenOptions::new().create(true).append(true).open(&log).unwrap().write_all(bind_failure.as_bytes()).unwrap();
                std::net::TcpListener::bind(("127.0.0.1", port)).unwrap()
            });
            tried.push((port, held));
            Box::pin(async {})
        })),
    };
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let failed = PgCluster::ensure(runtime, dir.path(), preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true)
        .await
        .err()
        .expect("the stand-in pg_ctl fails on a free port too");
    let ports: Vec<u16> = tried.lock().unwrap().iter().map(|(port, _)| *port).collect();
    assert_eq!(ports.len(), 2, "one more attempt, on another port: {ports:?} ({})", failed.message());
    assert_ne!(ports[1], ports[0], "{ports:?}");
    assert!(failed.message().contains("pg_ctl start failed"), "{}", failed.message());
}
/// A postmaster this start spawned that is still in its redo after an unclean shutdown when `pg_ctl` exits and the start's 30 s pass (here 45 s)
/// is neither given up on nor stopped: the start waits while it says it is starting, and gets it once it answers.
#[tokio::test(start_paused = true)]
async fn a_started_postmaster_still_recovering_past_the_start_deadline_is_waited_for() {
    started_postmaster_waited_for_past_the_deadline(|data, pid, port| pid_file_saying(data, pid, port, "starting")).await;
}
/// A live postmaster this start spawned whose file has no word on its state yet (PostgreSQL writes `starting` only after its sockets, its
/// temporary files and its authentication files) is not stopped at the start's deadline either: an incomplete record is a start under way.
#[tokio::test(start_paused = true)]
async fn a_started_postmaster_that_has_not_written_its_state_is_not_stopped_at_the_deadline() {
    started_postmaster_waited_for_past_the_deadline(|data, pid, port| pid_file(data, pid, port)).await;
}
/// A start whose stand-in `pg_ctl` fails at once while the live postmaster `write` records keeps refusing sessions for 45 s, then answers.
async fn started_postmaster_waited_for_past_the_deadline(write: fn(&Path, u32, u16)) {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "16\n").unwrap();
    let runtime = runtime_with_failing_pg_ctl(dir.path());
    let postmaster = Fake::postmaster(dir.path(), &data);
    let (probe, mut seen) = Probe::new();
    let chosen = Arc::new(AtomicU16::new(0));
    let (written, told, pid) = (data.clone(), chosen.clone(), postmaster.id());
    let start = Start {
        health: Some(probe.clone()),
        recovery_wait: RECOVERY_WAIT,
        lock_wait: SPAWN_LOCK_WAIT,
        before_spawn: Some(Arc::new(move |port: u16| -> futures::future::BoxFuture<'static, ()> {
            told.store(port, Ordering::SeqCst);
            write(&written, pid, port);
            Box::pin(async {})
        })),
    };
    let profile = dir.path().to_owned();
    let starting = tokio::spawn(async move {
        PgCluster::ensure(runtime, &profile, preferred_port(), lane, Processes::for_tests(), &CancellationToken::new(), &start, &|| true).await
    });
    questions(&mut seen, 1, "the first readiness question after the spawn").await;
    for taken in 1..=180 {
        step(&mut seen).await;
        assert!(!starting.is_finished(), "still waiting at {} ms", taken * 250);
    }
    probe.up.store(true, Ordering::SeqCst);
    step(&mut seen).await;
    let cluster = awaiting("the start", starting).await.unwrap().expect("the recovered postmaster");
    assert_eq!(cluster.port(), chosen.load(Ordering::SeqCst));
    assert_eq!(read_postmaster_pid(lane, &data).await, Some(pid), "the postmaster it waited for is the one it got");
}
/// The bundled runtime a test of a real cluster runs (`MIXDOG_PG_RUNTIME`).
fn pg_runtime() -> PgRuntime {
    PgRuntime::new(std::env::var_os("MIXDOG_PG_RUNTIME").expect("MIXDOG_PG_RUNTIME names a bundled postgres runtime dir"))
}

/// A real cluster of `profile`, started or attached to as the memory stack does it.
async fn real_cluster(profile: &Path, preferred: u16) -> Result<PgCluster> {
    let lane = mixdog_rt::testing::tokens().durability_io;
    PgCluster::ensure(pg_runtime(), profile, preferred, lane, Processes::for_tests(), &CancellationToken::new(), &Start::node(), &|| true).await
}

/// One `probe` table in the cluster's memory schema, holding `owner`.
async fn marked(db: &db::Db, owner: &str) {
    db.batch("CREATE TABLE IF NOT EXISTS probe (owner text)").await.expect("the probe table");
    db.execute("INSERT INTO probe (owner) VALUES ($1)", &[&owner]).await.expect("the probe row");
}

/// Two profiles' real clusters, one after the other on one port: once the first's postmaster has stopped and the second's holds its port, with the
/// same database and the same table, a use of the first's pool opens a new connection there and is refused before it reads the second's rows.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_pool_reconnect_after_another_profile_takes_the_port_never_reaches_its_database() {
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let first = real_cluster(a.path(), 56_100).await.expect("the first profile's cluster");
    let ours = db::Db::open(&first, db::Schema::Memory, crate::memory::lifecycle::Scope::new()).await.expect("the first profile's database");
    marked(&ours, "first").await;
    first.stop(Duration::from_secs(15)).await.expect("the first postmaster stops");

    let second = real_cluster(b.path(), first.port()).await.expect("the second profile's cluster");
    assert_eq!(second.port(), first.port(), "the second postmaster took the first one's port");
    let theirs = db::Db::open(&second, db::Schema::Memory, crate::memory::lifecycle::Scope::new()).await.expect("the second profile's database");
    marked(&theirs, "second").await;

    let refused = ours.query("SELECT owner FROM probe", &[]).await.expect_err("the second profile's rows are never read through the first's pool");
    assert!(refused.message().contains(&format!("the server on port {} serves another data directory", first.port())), "{}", refused.message());
    let rows = theirs.query("SELECT owner FROM probe", &[]).await.expect("the second profile's own pool");
    assert_eq!(rows.iter().map(|row| row.get::<_, String>(0)).collect::<Vec<_>>(), ["second"]);
    theirs.close();
    second.stop(Duration::from_secs(15)).await.expect("the second postmaster stops");
}

/// The #437 reporter's profile, under a user name outside ASCII that the system code page writes as bytes that are not UTF-8 (`김현철` in code page
/// 949), with the real bundled server: the cluster is made and started there, answers a query, is attached to while it runs, stops, and is
/// started again over the same data. A system whose code page lacks those letters refuses that folder once, with what to do.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn the_reporters_korean_profile_starts_answers_stops_and_starts_again_with_the_bundled_server() {
    let dir = tempfile::tempdir().unwrap();
    let profile = dir.path().join("김현철").join(".mixdog");
    if in_system_encoding(profile.to_str().unwrap()).is_none() {
        let refused = real_cluster(&profile, 56_110).await.err().expect("a folder the system code page lacks letters of");
        assert!(matches!(refused, MemoryError::UnsupportedPath(_)), "{}", refused.message());
        return;
    }
    let started = real_cluster(&profile, 56_110).await.expect("the cluster starts in the Korean profile");
    let db = db::Db::open(&started, db::Schema::Memory, crate::memory::lifecycle::Scope::new()).await.expect("its database");
    marked(&db, "김현철").await;
    let attached = real_cluster(&profile, 56_110).await.expect("a second start attaches while it runs");
    assert_eq!(attached.port(), started.port());
    db.close();
    started.stop(Duration::from_secs(15)).await.expect("it stops");

    let again = real_cluster(&profile, 56_110).await.expect("it starts again over the same data");
    let reopened = db::Db::open(&again, db::Schema::Memory, crate::memory::lifecycle::Scope::new()).await.expect("its database again");
    let rows = reopened.query("SELECT owner FROM probe", &[]).await.expect("the row written before the stop");
    assert_eq!(rows.iter().map(|row| row.get::<_, String>(0)).collect::<Vec<_>>(), ["김현철"]);
    reopened.close();
    again.stop(Duration::from_secs(15)).await.expect("it stops again");
}
/// Two starters on one data directory (`withFileLock(join(dataDir, 'pg-spawn.lock'), …)`, `supervisor.mjs:618`): while a holder has the lock, a starter that
/// does not wait is refused before it touches the directory; once the holder releases, the next one goes through to `pg_ctl`.
#[tokio::test]
async fn a_second_starter_is_refused_while_the_spawn_lock_is_held() {
    let dir = tempfile::tempdir().unwrap();
    let lock_file = dir.path().join("pg-spawn.lock");
    let (taken, held) = tokio::sync::oneshot::channel();
    let hold = mixdog_statefile::hold_lock(&lock_file, &mixdog_statefile::LockOpts::default(), move |outcome| {
        let _ = taken.send(outcome);
    });
    awaiting("the holder to take the spawn lock", held).await.unwrap().expect("the lock is taken");
    assert!(lock_file.exists(), "the lock is Node's file: <dataDir>/pg-spawn.lock");
    pid_file_started(&pgdata(dir.path()), dead_pid(dir.path()), an_hour_ago(), 55_907);
    let (probe, _seen) = Probe::new();
    let refused = awaiting("the refused start", start_in(dir.path(), &probe, RECOVERY_WAIT, Duration::ZERO, &CancellationToken::new()))
        .await
        .unwrap()
        .err()
        .expect("refused");
    assert!(refused.message().contains("atomic lock contended (try-once)"), "{}", refused.message());
    assert!(dir.path().join("pgdata").join("postmaster.pid").exists(), "the refused starter did not touch the directory");
    assert_eq!(probe.calls(), 1, "only the check before the lock ran");
    hold.release_and_wait();
    assert!(!lock_file.exists(), "released");
    let starting = start_in(dir.path(), &probe, RECOVERY_WAIT, Duration::ZERO, &CancellationToken::new());
    let failed = awaiting("the start to fail at pg_ctl", starting).await.unwrap().err().expect("no runtime to start");
    assert!(failed.message().contains("pg_ctl"), "{}", failed.message());
    assert!(!lock_file.exists(), "a start releases the lock when it ends");
}
/// `rotateLogIfNeeded` before a fresh start (`supervisor.mjs:92-108`, `:359`): a log of more than 10 MB becomes `pg.log.1`, replacing the older archive, and a
/// log of exactly 10 MB stays where it is.
#[tokio::test]
async fn a_fresh_start_rotates_a_log_over_ten_megabytes_into_the_one_archive() {
    const LIMIT: usize = 10 * 1024 * 1024;
    for (size, rotated) in [(LIMIT + 1, true), (LIMIT, false)] {
        let dir = tempfile::tempdir().unwrap();
        let (log, archive) = (dir.path().join("pg.log"), dir.path().join("pg.log.1"));
        let content = vec![b'x'; size];
        std::fs::write(&log, &content).unwrap();
        std::fs::write(&archive, b"the older archive").unwrap();
        let (probe, _seen) = Probe::new();
        let failed = awaiting("the start to fail at pg_ctl", start_in(dir.path(), &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &CancellationToken::new()))
            .await
            .unwrap()
            .err()
            .expect("no runtime to start");
        assert!(failed.message().contains("pg_ctl"), "{}", failed.message());
        if rotated {
            assert!(!log.exists(), "a log over 10 MB is moved aside");
            assert_eq!(std::fs::read(&archive).unwrap(), content, "it is the one archive");
        } else {
            assert_eq!(std::fs::read(&log).unwrap(), content, "a log of 10 MB stays");
            assert_eq!(std::fs::read(&archive).unwrap(), b"the older archive");
        }
    }
}
/// A data directory without `PG_VERSION` that holds something is kept under another name (never deleted) so a new cluster can be made; an empty one is removed
/// and a missing one is left (A-18: Node's `initdb` refuses the non-empty one for good).
#[tokio::test]
async fn a_data_dir_without_a_cluster_is_moved_aside_not_deleted() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    quarantine_without_cluster(lane, &dir.path().join("pgdata")).await.unwrap();
    let data = pgdata(dir.path());
    quarantine_without_cluster(lane, &data).await.unwrap();
    assert!(!data.exists(), "an empty one is removed");
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("half"), "x").unwrap();
    quarantine_without_cluster(lane, &data).await.unwrap();
    assert!(!data.exists(), "the way for a new cluster is clear");
    let kept: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|entry| entry.unwrap().path()).collect();
    assert_eq!(kept.len(), 1);
    assert!(kept[0].file_name().unwrap().to_string_lossy().starts_with("pgdata.broken-"));
    assert_eq!(std::fs::read_to_string(kept[0].join("half")).unwrap(), "x", "its content is kept");
}
/// `pg_ctl start` is spawned below normal priority, which the postmaster it starts and every backend inherit (Node's memory process, and so its PostgreSQL, ran at
/// `PRIORITY_BELOW_NORMAL`).
#[tokio::test]
async fn pg_ctl_start_is_spawned_below_normal_priority() {
    // The product runs under its installed executors; the test installs the inline ones.
    mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let runtime = PgRuntime::new(dir.path());
    let image = runtime.bin("pg_ctl");
    std::fs::create_dir_all(image.parent().unwrap()).unwrap();
    // The stand-in. Elsewhere than Windows a script that becomes the system's `sleep`: macOS ends a copy of a system program
    // the moment it starts (a system program runs only from where the system put it).
    #[cfg(windows)]
    let args = {
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &image).unwrap();
        ["-n", "60", "127.0.0.1"]
    };
    #[cfg(unix)]
    let args = {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::write(&image, "#!/bin/sh\nexec /bin/sleep \"$@\"\n").unwrap();
        std::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o755)).unwrap();
        ["60"]
    };
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let (run, _output) = spawn_start(&runtime, dir.path(), &args).unwrap();
    let pid = SPAWNED_START.with(std::cell::Cell::get).expect("pg_ctl was spawned");
    let below = crate::memory::tests::fakes::below_normal(pid);
    let report = if below { String::new() } else { crate::memory::tests::fakes::priority_report(pid) };
    crate::memory::tests::fakes::kill_pid(pid);
    let _ = awaiting_for(Duration::from_secs(30), "the stand-in pg_ctl to end", run).await.unwrap();
    assert!(below, "{report}");
}

/// Minimal fake `ProcessManager` for `PgCluster::ensure_inner` tests: handles `initdb` (creating
/// `PG_VERSION` and a minimal `postgresql.conf`, asserting `.metadata_never_index` is absent when
/// `initdb` runs) and records `pg_ctl reload` calls.
struct FakePgProcesses {
    profile: PathBuf,
    invocations: std::sync::Mutex<Vec<(String, Vec<String>)>>,
    initdb_saw_marker: AtomicBool,
    receivers: std::sync::Mutex<HashMap<mixdog_protocol::ProcessHandle, tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>>>,
}

impl FakePgProcesses {
    fn new(profile: &Path) -> Arc<Self> {
        Arc::new(Self {
            profile: profile.to_owned(),
            invocations: std::sync::Mutex::new(Vec::new()),
            initdb_saw_marker: AtomicBool::new(false),
            receivers: std::sync::Mutex::new(HashMap::new()),
        })
    }

    fn reload_count(&self) -> usize {
        self.invocations.lock().unwrap().iter().filter(|(prog, args)| prog.contains("pg_ctl") && args.first().map(String::as_str) == Some("reload")).count()
    }
}

struct FakePgEvents(tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>);

#[async_trait::async_trait]
impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for FakePgEvents {
    async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
        self.0.recv().await
    }
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for FakePgProcesses {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> std::result::Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        use mixdog_core_api::domain::process::{CommandSpec, ExitStatus, ProcessEvent, ProcessExit, SpawnedProcess};
        let (program, args) = match &request.command {
            CommandSpec::Argv { program, args } => (program.clone(), args.clone()),
            CommandSpec::Shell { script, .. } => (script.clone(), Vec::new()),
        };
        let stem = Path::new(&program).file_stem().and_then(|s| s.to_str()).unwrap_or(&program).to_owned();
        self.invocations.lock().unwrap().push((stem.clone(), args.clone()));
        let code = if stem == "initdb" {
            let dir_idx = args.iter().position(|a| a == "-D").expect("initdb -D");
            let target = PathBuf::from(&args[dir_idx + 1]);
            if target.join(".metadata_never_index").exists() || self.profile.join("pgdata").join(".metadata_never_index").exists() {
                self.initdb_saw_marker.store(true, Ordering::SeqCst);
            }
            std::fs::create_dir_all(&target).unwrap();
            std::fs::write(target.join("PG_VERSION"), "17\n").unwrap();
            std::fs::write(target.join("postgresql.conf"), INITDB_CONF).unwrap();
            0
        } else if stem == "pg_ctl" && args.first().map(String::as_str) == Some("reload") {
            0
        } else {
            1
        };
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let _ = tx.send(ProcessEvent::Exited { seq: 0, exit: ProcessExit { status: ExitStatus::Code(code), killed: None } });
        self.receivers.lock().unwrap().insert(request.handle.clone(), rx);
        Ok(SpawnedProcess { handle: request.handle, pid: 4242 })
    }

    fn subscribe(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        _from_seq: Option<u64>,
    ) -> std::result::Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        let rx = self.receivers.lock().unwrap().remove(handle).ok_or(mixdog_core_api::domain::process::ProcessError::UnknownHandle)?;
        Ok(Box::new(FakePgEvents(rx)))
    }

    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> std::result::Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.subscribe(handle, from_seq)
    }

    async fn write_stdin(&self, _: &mixdog_protocol::ProcessHandle, _: Vec<u8>) -> std::result::Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn close_stdin(&self, _: &mixdog_protocol::ProcessHandle) -> std::result::Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn resize_pty(
        &self,
        _: &mixdog_protocol::ProcessHandle,
        _: mixdog_core_api::domain::process::PtySize,
    ) -> std::result::Result<(), mixdog_core_api::domain::process::ProcessError> {
        Err(mixdog_core_api::domain::process::ProcessError::NotPty)
    }

    fn kill(&self, _: &mixdog_protocol::ProcessHandle) -> std::result::Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        Vec::new()
    }
}

/// 1.4.5's override blocks as `buildV2Block`, `buildV3Block` and `buildV4Block` wrote them (`process.mjs:123-168` at `v1.4.5`).
const V2_145: &str =
    "\n# mixdog overrides v2 — bgwriter / checkpoint distribution\ncheckpoint_completion_target = 0.9\nbgwriter_lru_maxpages = 1000\nbgwriter_delay = 50ms\n";
const V2_145_LINUX: &str = "\n# mixdog overrides v2 — bgwriter / checkpoint distribution\ncheckpoint_completion_target = 0.9\nbgwriter_lru_maxpages = 1000\nbgwriter_delay = 50ms\neffective_io_concurrency = 32\n";
const V3_145: &str = "\n# mixdog overrides v3 — bounded local-app resources\nmax_connections = 32\njit = off\n";
const V4_145: &str =
    "\n# mixdog overrides v4 — resident-memory bounds\nshared_buffers = 32MB\nwal_buffers = 1MB\nwork_mem = 4MB\nmaintenance_work_mem = 64MB\n";
/// The block `freshClusterConfAppend` wrote ahead of them (`process.mjs:272-290` at `v1.4.5`).
const BASE_145: &str = "\n# mixdog overrides — appended by pg-process.mjs\ndefault_transaction_isolation = 'read committed'\nlisten_addresses = '127.0.0.1'\nlog_min_messages = warning\nlog_line_prefix = '%t [%p]: '\n\n# Defender/AV latency mitigations\nsynchronous_commit = off\ncheckpoint_timeout = 15min\nmax_wal_size = 2GB\nwal_compression = on\nwal_init_zero = off\nwal_recycle = off\n";
/// 1.5.0's `CLUSTER_CONF` and `SCRUB_CONF` (`cluster.rs` at `v1.5.0`): V2-V4's values without their markers, then V5.
const CLUSTER_CONF_150: &str = "\n# mixdog overrides\ndefault_transaction_isolation = 'read committed'\nlisten_addresses = '127.0.0.1'\nlog_min_messages = warning\nlog_line_prefix = '%t [%p]: '\nsynchronous_commit = off\ncheckpoint_timeout = 15min\nmax_wal_size = 2GB\nwal_compression = on\nwal_init_zero = off\nwal_recycle = off\ncheckpoint_completion_target = 0.9\nbgwriter_lru_maxpages = 1000\nbgwriter_delay = 50ms\nmax_connections = 32\njit = off\nshared_buffers = 32MB\nwal_buffers = 1MB\nwork_mem = 4MB\nmaintenance_work_mem = 64MB\n";
const V5_150: &str = "\n# mixdog overrides v5 — no WAL segment reuse\nwal_recycle = off\n";
/// What the fake `initdb` leaves in `postgresql.conf`.
const INITDB_CONF: &str = "max_connections = 100\nshared_buffers = 128MB\n";

/// One `PgCluster::ensure_inner` over the profile `dir`, its children run by `fake`: with `up` the probe answers, so the
/// postmaster `pid_file` recorded is attached to; without it the start goes on to a `pg_ctl` that does not exist.
async fn ensure_with(dir: &Path, fake: &Arc<FakePgProcesses>, up: bool, linux: bool, macos: bool) -> Result<PgCluster> {
    let lane = mixdog_rt::testing::tokens().durability_io;
    let runtime_dir = dir.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();
    let (probe, _seen) = Probe::new();
    probe.up.store(up, Ordering::SeqCst);
    let start = Start { health: Some(probe), recovery_wait: RECOVERY_WAIT, lock_wait: SPAWN_LOCK_WAIT, before_spawn: None };
    let processes = Processes::new(fake.clone(), lane);
    PgCluster::ensure_inner(PgRuntime::new(&runtime_dir), dir, preferred_port(), lane, processes, &CancellationToken::new(), &start, &|| true, linux, macos)
        .await
}

/// A `postgresql.conf` a crash left holding only NULs and whitespace (`holdsNoData`, JS `\s`: U+FEFF is whitespace, U+0085 is
/// not) is rewritten to the conf a new cluster gets (every setting the core makes, which 1.4.5 lost with the base block), and a file taken for
/// damaged never replaces the last good `.bak`; a healthy file is not written.
#[tokio::test]
async fn a_crash_damaged_postgresql_conf_is_rewritten_cleanly() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    for (linux, v2) in [(false, V2_145), (true, V2_145_LINUX)] {
        let expected = format!("{BASE_145}{v2}{V3_145}{V4_145}{V5_150}");
        let dir = tempfile::tempdir().unwrap();
        let data = pgdata(dir.path());
        let conf = data.join("postgresql.conf");
        let bak = data.join("postgresql.conf.bak");

        std::fs::write(&conf, vec![0u8; 64]).unwrap();
        std::fs::write(&bak, "good backup\n").unwrap();
        assert!(ensure_conf(lane, &data, linux).await.unwrap(), "damaged conf is rewritten");
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), expected);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "good backup\n", "damaged conf must not overwrite .bak");

        std::fs::write(&conf, "\u{feff} \t\r\n\0\u{feff}  ").unwrap();
        assert!(ensure_conf(lane, &data, linux).await.unwrap());
        assert_eq!(std::fs::read_to_string(&conf).unwrap(), expected);
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "good backup\n", "a BOM-led damaged conf must not overwrite .bak");

        std::fs::remove_file(&bak).unwrap();
        assert!(!ensure_conf(lane, &data, linux).await.unwrap(), "healthy conf must not be rewritten");
        assert!(!bak.exists(), "healthy conf must not attempt a backup write");
    }
    assert_eq!(reconcile_conf_text("\u{0085}", false), Some(format!("\u{0085}{V2_145}{V3_145}{V4_145}{V5_150}")), "U+0085 is data");
}

/// An attach to a live server after this start repaired the conf rewrites it once and does not reload it: the server started from
/// the intact file, and a conf repaired from damage has no base block to reload. A healthy conf is neither written nor reloaded.
#[tokio::test]
async fn an_attach_after_a_repair_leaves_the_running_server_unreloaded() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
    let postmaster = Fake::postmaster(dir.path(), &data);
    pid_file(&data, postmaster.id(), 55_910);
    let conf = data.join("postgresql.conf");
    let bak = data.join("postgresql.conf.bak");
    let fake = FakePgProcesses::new(dir.path());

    std::fs::write(&conf, vec![0u8; 64]).unwrap();
    assert_eq!(ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches").port(), 55_910);
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), format!("{BASE_145}{V2_145}{V3_145}{V4_145}{V5_150}"));

    let found = format!("effective_io_concurrency = 32\neffective_io_concurrency = 16\n{INITDB_CONF}{V5_150}");
    std::fs::write(&conf, &found).unwrap();
    ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches");
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), format!("{INITDB_CONF}{V5_150}"));
    assert_eq!(std::fs::read_to_string(&bak).unwrap(), found, "one rewrite: the backup is the file the start found");

    std::fs::remove_file(&bak).unwrap();
    ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches");
    assert!(!bak.exists(), "a healthy conf is not written");
    assert_eq!(fake.reload_count(), 0, "no attach reloads the running server");
}

/// A conf with a line saved in the system code page (not UTF-8; PostgreSQL reads it as bytes) is reconciled byte for byte: a cold start goes on
/// past it, its bytes are kept and the blocks it lacks are appended. The next start finds its own markers in those bytes and writes nothing, so
/// no block is appended twice over the user's later lines.
#[tokio::test]
async fn a_conf_that_is_not_utf8_is_reconciled_byte_for_byte_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
    let conf = data.join("postgresql.conf");
    let found = [b"shared_buffers = 32MB # ".as_slice(), FOLDER_IN_CODE_PAGE, b"\n".as_slice()].concat();
    std::fs::write(&conf, &found).unwrap();
    let fake = FakePgProcesses::new(dir.path());

    let failed = ensure_with(dir.path(), &fake, false, false, false).await.err().expect("no pg_ctl to start");
    assert!(failed.message().contains("pg_ctl start failed"), "the start got past the reconcile: {}", failed.message());
    let reconciled = [found.as_slice(), V2_145.as_bytes(), V3_145.as_bytes(), V4_145.as_bytes(), V5_150.as_bytes()].concat();
    assert_eq!(std::fs::read(&conf).unwrap(), reconciled);
    assert_eq!(std::fs::read(data.join("postgresql.conf.bak")).unwrap(), found);

    let edited = [reconciled.as_slice(), b"work_mem = 16MB\n".as_slice()].concat();
    std::fs::write(&conf, &edited).unwrap();
    ensure_with(dir.path(), &fake, false, false, false).await.err().expect("no pg_ctl to start");
    assert_eq!(std::fs::read(&conf).unwrap(), edited, "the second start writes nothing");
    assert_eq!(std::fs::read(data.join("postgresql.conf.bak")).unwrap(), found, "no second rewrite replaced the backup");
}

/// A conf that cannot be read does not fail an attach to a live server: it is logged and the attach goes on, as 1.4.5's supervisor did
/// (`supervisor.mjs:488-500`). A cold start still fails on it.
#[tokio::test]
async fn a_conf_that_cannot_be_read_fails_a_cold_start_but_not_an_attach() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
    let conf = data.join("postgresql.conf");
    std::fs::create_dir(&conf).unwrap();
    let fake = FakePgProcesses::new(dir.path());

    let failed = ensure_with(dir.path(), &fake, false, false, false).await.err().expect("a cold start fails");
    assert!(failed.message().starts_with("io: "), "the conf's error fails the start: {}", failed.message());

    let postmaster = Fake::postmaster(dir.path(), &data);
    pid_file(&data, postmaster.id(), 55_910);
    assert_eq!(ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches").port(), 55_910);
    assert!(conf.is_dir());
}

/// A conf a crash left partly zeroed (NULs from a page boundary where a write did not reach), which PostgreSQL refuses whole, loses the
/// lines the zeros cut into and keeps every intact one; every setting of the core's that no line from the start of its overrides on assigns
/// any more is put back where the zeros were, and V5's marker when it went. A marker the zeros spared does not stand for the settings they
/// took. The result is final (the next pass writes nothing), and a damaged conf never replaces the last good `.bak`.
#[tokio::test]
async fn a_partly_zeroed_conf_keeps_its_intact_lines_and_gets_back_every_core_setting() {
    let made_by_145 = format!("{INITDB_CONF}{BASE_145}{V2_145}{V3_145}");
    let cut_at_its_end = format!("{made_by_145}# mixdog ov{}", "\0".repeat(40));
    // V4's settings, which this conf never had, and V5's marker; V5's setting is BASE's.
    let v4_settings = V4_145.trim_start_matches('\n').split_once('\n').unwrap().1;
    let restored = format!("{made_by_145}{v4_settings}{SCRUB_CONF_MARKER}\n");
    assert_eq!(reconcile_conf_text(&cut_at_its_end, false), Some(restored.clone()));
    assert_eq!(reconcile_conf_text(&restored, false), None);

    let made_by_150 = format!("{INITDB_CONF}{CLUSTER_CONF_150}{V5_150}");
    let cut_inside = made_by_150.replace("max_connections = 32\njit = off\n", "max_conn\0\0\0\0 = off\n");
    assert_eq!(reconcile_conf_text(&cut_inside, false), Some(made_by_150.clone()), "max_connections = 32 and jit = off are back in their place");

    let lane = mixdog_rt::testing::tokens().durability_io;
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("postgresql.conf"), &cut_inside).unwrap();
    std::fs::write(data.join("postgresql.conf.bak"), "good backup\n").unwrap();
    assert!(ensure_conf(lane, &data, false).await.unwrap(), "the damaged conf is rewritten");
    assert_eq!(std::fs::read_to_string(data.join("postgresql.conf")).unwrap(), made_by_150);
    assert_eq!(std::fs::read_to_string(data.join("postgresql.conf.bak")).unwrap(), "good backup\n", "a damaged conf must not overwrite .bak");
    assert!(!ensure_conf(lane, &data, false).await.unwrap(), "the next pass writes nothing");
}

/// A conf the released Rust core made or started a server on (it carries 1.5.0's V5 marker) keeps every setting through a start,
/// a user's lines after the overrides included: 1.5.0 made its conf with V2-V4's values unmarked, and blocks appended now would
/// override those lines. A conf no Rust core has started gets what 1.4.5 appended to it (`process.mjs:189-200`), then V5.
#[tokio::test]
async fn a_conf_the_rust_core_made_or_started_keeps_its_settings() {
    let made_by_150 = format!("{INITDB_CONF}{CLUSTER_CONF_150}{V5_150}");
    let edited_after_150 = format!("{made_by_150}work_mem = 16MB\n");
    // A Node conf without v3 and v4, a user's line after its v2, and the V5 block 1.5.0 appended at its first start.
    let older_started_by_150 = format!("{INITDB_CONF}{BASE_145}{V2_145}work_mem = 16MB\n{V5_150}");
    // Side by side: Windows takes two seconds to tell each start that its port is free.
    let start = async |linux: bool, kept: &String| {
        let dir = tempfile::tempdir().unwrap();
        let data = pgdata(dir.path());
        std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
        std::fs::write(data.join("postgresql.conf"), kept).unwrap();
        let failed = ensure_with(dir.path(), &FakePgProcesses::new(dir.path()), false, linux, false).await.err().expect("no pg_ctl to start");
        assert!(failed.message().contains("pg_ctl start failed"), "the start got past the reconcile: {}", failed.message());
        assert_eq!(&std::fs::read_to_string(data.join("postgresql.conf")).unwrap(), kept, "linux={linux}");
        assert!(!data.join("postgresql.conf.bak").exists(), "linux={linux}: not rewritten");
    };
    let kept = [&made_by_150, &edited_after_150, &older_started_by_150];
    futures::future::join_all([false, true].into_iter().flat_map(|linux| kept.map(|kept| start(linux, kept)))).await;

    let made_by_145 = format!("{INITDB_CONF}{BASE_145}{V2_145_LINUX}{V3_145}{V4_145}");
    assert_eq!(reconcile_conf_text(&made_by_145, true), Some(format!("{made_by_145}{V5_150}")));
    let older = format!("{INITDB_CONF}{BASE_145}{V2_145}work_mem = 16MB\n");
    assert_eq!(reconcile_conf_text(&older, false), Some(format!("{older}{V3_145}{V4_145}{V5_150}")));
}

/// A cold start off Linux removes every `effective_io_concurrency` assignment in one rewrite before the server starts, so `.bak`
/// holds the file as the start found it.
#[tokio::test]
async fn a_cold_start_reconciles_the_conf_once() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
    let found = format!(
        "effective_io_concurrency = 32\neffective_io_concurrency = 16\nmax_connections = 100\neffective_io_concurrency = 8\nshared_buffers = 128MB\n{V5_150}"
    );
    std::fs::write(data.join("postgresql.conf"), &found).unwrap();
    let failed = ensure_with(dir.path(), &FakePgProcesses::new(dir.path()), false, false, false).await.err().expect("no pg_ctl to start");
    assert!(failed.message().contains("pg_ctl start failed"), "{}", failed.message());
    assert_eq!(std::fs::read_to_string(data.join("postgresql.conf")).unwrap(), format!("{INITDB_CONF}{V5_150}"));
    assert_eq!(std::fs::read_to_string(data.join("postgresql.conf.bak")).unwrap(), found);
}

/// macOS compatibility (`process.mjs:176-178`, `:489-497`): off Linux every match of
/// `/^effective_io_concurrency\s*=\s*\d+\s*\r?\n/m` is removed (its `^` after any JS line terminator, ASCII digits, a newline
/// required), and on macOS the empty `.metadata_never_index` is written at the final `pgdata` after `initdb`, whose conf holds
/// 1.4.5's `freshClusterConfAppend` and V5.
#[tokio::test]
async fn macos_postgres_strips_effective_io_concurrency_and_writes_spotlight_opt_out() {
    let duplicate = format!("#effective_io_concurrency = 1\neffective_io_concurrency = 32\neffective_io_concurrency = 16\n{V5_150}");
    // The trailing `\s*` is greedy, so the last match also takes the blank line that opens V5.
    assert_eq!(reconcile_conf_text(&duplicate, false), Some(format!("#effective_io_concurrency = 1\n{}", &V5_150[1..])));
    assert_eq!(reconcile_conf_text(&duplicate, true), None, "Linux keeps it");
    let after_mid_line = format!("b = 2 effective_io_concurrency = 32\neffective_io_concurrency = 4\nb = 3\n{V5_150}");
    assert_eq!(reconcile_conf_text(&after_mid_line, false), Some(format!("b = 2 effective_io_concurrency = 32\nb = 3\n{V5_150}")));
    for before in ["", "a = 1\n", "a = 1\r\n", "a = 1\r", "a = 1\u{2028}", "a = 1\u{2029}"] {
        let text = format!("{before}effective_io_concurrency\t=\u{a0}8 \r\nb = 2\n{V5_150}");
        assert_eq!(reconcile_conf_text(&text, false), Some(format!("{before}b = 2\n{V5_150}")), "after {before:?}");
    }
    for kept in [
        format!("b = 2\n{V5_150}effective_io_concurrency = 32"),
        format!("effective_io_concurrency = \u{663}\u{662}\n{V5_150}"),
        format!("b = 2 effective_io_concurrency = 32\n{V5_150}"),
    ] {
        assert_eq!(reconcile_conf_text(&kept, false), None, "{kept:?}");
    }

    for (linux, macos, v2) in [(false, true, V2_145), (true, false, V2_145_LINUX)] {
        let dir = tempfile::tempdir().unwrap();
        let fake = FakePgProcesses::new(dir.path());
        let err = ensure_with(dir.path(), &fake, false, linux, macos).await.err().expect("fails at pg_ctl start without a real binary");
        assert!(err.message().contains("pg_ctl start failed"), "initialisation reached pg_ctl start: {}", err.message());
        assert!(!fake.initdb_saw_marker.load(Ordering::SeqCst), "Spotlight marker must not exist during initdb");
        let data = dir.path().join("pgdata");
        let marker = data.join(".metadata_never_index");
        if macos {
            assert_eq!(std::fs::read(&marker).unwrap(), b"", "macOS writes .metadata_never_index at the final pgdata");
        } else {
            assert!(!marker.exists(), "non-macOS initialisation must not write .metadata_never_index");
        }
        assert_eq!(std::fs::read_to_string(data.join("postgresql.conf")).unwrap(), format!("{INITDB_CONF}{BASE_145}{v2}{V3_145}{V4_145}{V5_150}"));
    }
}
