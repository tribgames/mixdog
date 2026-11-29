use super::*;
use crate::memory::tests::awaiting::{awaiting, awaiting_for};
use crate::memory::tests::fakes::{Fake, dead_pid, pid_file};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
    let held = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = held.local_addr().unwrap().port();
    let chosen = free_port(port).await.expect("a free port above the held one");
    assert_ne!(chosen, port, "the held port is not chosen");
    assert!(chosen > port && chosen <= port.saturating_add(PORT_SPAN), "{chosen} lies in the scanned span above {port}");
    drop(held);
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
    let ready = healthcheck(port).await;
    server.abort();
    let _ = server.await;
    assert!(connected, "the port takes connections");
    assert!(!ready, "a refused session is not readiness");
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
        let start = Start { health: probe, recovery_wait, lock_wait, before_spawn: None };
        PgCluster::ensure(PgRuntime::new(dir.join("no-runtime")), &dir, 55_900, lane, Processes::for_tests(), &cancel, &start, &|| true).await
    })
}
/// A start that is waiting for an alive, silent postmaster: the two reuse checks and the first question of the recovery wait are in.
async fn waiting_start(dir: &Path, port: u16) -> (Fake, Arc<Probe>, tokio::sync::mpsc::UnboundedReceiver<()>, CancellationToken, Starting) {
    let postmaster = Fake::new(dir, "postgres");
    pid_file(&pgdata(dir), postmaster.id(), port);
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
/// `waitForPostmasterReady` (`supervisor.mjs:342-352`), through the start, on a clock the test moves a quarter second at a time. The wait began (the probe's
/// third question), the start is still waiting at 29.75 s, and at 30.0 s, after the question made at that instant, it refuses with Node's text.
#[tokio::test(start_paused = true)]
async fn a_start_waits_thirty_seconds_for_an_alive_postmaster_and_then_refuses() {
    let dir = tempfile::tempdir().unwrap();
    let (postmaster, probe, mut seen, _cancel, starting) = waiting_start(dir.path(), 55_901).await;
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
        format!("postgres runtime: [supervisor-pg] existing postmaster PID {} remains alive but unhealthy; refusing concurrent start", postmaster.id())
    );
    assert!(dir.path().join("pgdata").join("postmaster.pid").exists(), "the file of an alive postmaster stays");
}
/// The same wait, the postmaster coming up at 10 s: the next question attaches to it and the start starts nothing.
#[tokio::test(start_paused = true)]
async fn a_start_attaches_to_a_postmaster_that_comes_up_while_it_is_waited_for() {
    let dir = tempfile::tempdir().unwrap();
    let (_postmaster, probe, mut seen, _cancel, starting) = waiting_start(dir.path(), 55_902).await;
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
    let (_postmaster, probe, _seen, cancel, starting) = waiting_start(dir.path(), 55_906).await;
    cancel.cancel();
    let ended = awaiting_for(Duration::from_secs(5), "the cancelled wait to end", starting).await.unwrap().err().expect("cancelled");
    assert_eq!(ended.message(), "postgres runtime: the start was cancelled before postgres was ready");
    assert_eq!(probe.calls(), 3, "no question after the cancel");
    assert!(dir.path().join("pgdata").join("postmaster.pid").exists(), "a postmaster that is not ours is left alone");
}
/// A killed core's postmaster is gone and leaves its file: Node removes it and starts a postmaster of its own (here the start gets as far as `pg_ctl`, which the
/// empty runtime lacks).
#[tokio::test]
async fn a_start_removes_the_pid_file_of_a_dead_postmaster_and_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    pid_file(&pgdata(dir.path()), dead_pid(dir.path()), 55_903);
    let (probe, _seen) = Probe::new();
    let starting = start_in(dir.path(), &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &CancellationToken::new());
    let failed = awaiting("the start to fail at pg_ctl", starting).await.unwrap().err().expect("no runtime to start");
    assert!(failed.message().contains("pg_ctl"), "the start reached pg_ctl: {}", failed.message());
    assert!(!dir.path().join("pgdata").join("postmaster.pid").exists(), "the stale file is removed");
}
/// A pid a reboot handed to another program is not a postmaster (`isPostgresPid`): its file is stale too.
#[tokio::test]
async fn a_pid_file_naming_a_live_process_that_is_not_postgres_is_stale() {
    let dir = tempfile::tempdir().unwrap();
    let other = Fake::new(dir.path(), "notapostmaster");
    pid_file(&pgdata(dir.path()), other.id(), 55_904);
    let (probe, _seen) = Probe::new();
    let starting = start_in(dir.path(), &probe, RECOVERY_WAIT, SPAWN_LOCK_WAIT, &CancellationToken::new());
    let failed = awaiting("the start to fail at pg_ctl", starting).await.unwrap().err().expect("no runtime to start");
    assert!(failed.message().contains("pg_ctl"), "{}", failed.message());
    assert!(!dir.path().join("pgdata").join("postmaster.pid").exists());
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
    pid_file(&pgdata(dir.path()), dead_pid(dir.path()), 55_907);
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
    let (source, args): (&str, &[&str]) = if cfg!(windows) { (r"C:\Windows\System32\PING.EXE", &["-n", "3", "127.0.0.1"]) } else { ("/bin/sleep", &["2"]) };
    std::fs::copy(source, &image).unwrap();
    let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
    let (run, _output) = spawn_start(&runtime, &args).unwrap();
    let pid = SPAWNED_START.with(std::cell::Cell::get).expect("pg_ctl was spawned");
    assert!(crate::memory::tests::fakes::below_normal(pid));
    awaiting_for(Duration::from_secs(30), "the stand-in pg_ctl to end", run).await.unwrap().unwrap();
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
    let start = Start { health: probe, recovery_wait: RECOVERY_WAIT, lock_wait: SPAWN_LOCK_WAIT, before_spawn: None };
    let processes = Processes::new(fake.clone(), lane);
    PgCluster::ensure_inner(PgRuntime::new(&runtime_dir), dir, 55_910, lane, processes, &CancellationToken::new(), &start, &|| true, linux, macos).await
}

/// A `postgresql.conf` a crash left holding only NULs and whitespace (`holdsNoData`, JS `\s`: U+FEFF is whitespace, U+0085 is
/// not) is rewritten to the blocks 1.4.5 appended to an empty file (`process.mjs:181-204`), then V5, and a file taken for damaged
/// never replaces the last good `.bak`; a healthy file is not written.
#[tokio::test]
async fn a_crash_damaged_postgresql_conf_is_rewritten_cleanly() {
    let lane = mixdog_rt::testing::tokens().durability_io;
    for (linux, v2) in [(false, V2_145), (true, V2_145_LINUX)] {
        let expected = format!("{v2}{V3_145}{V4_145}{V5_150}");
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
    pid_file(&data, std::process::id(), 55_910);
    let conf = data.join("postgresql.conf");
    let bak = data.join("postgresql.conf.bak");
    let fake = FakePgProcesses::new(dir.path());

    std::fs::write(&conf, vec![0u8; 64]).unwrap();
    assert_eq!(ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches").port(), 55_910);
    assert_eq!(std::fs::read_to_string(&conf).unwrap(), format!("{V2_145}{V3_145}{V4_145}{V5_150}"));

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

/// A conf that cannot be reconciled (here not UTF-8, so it cannot be read as text) does not fail an attach to a live server:
/// it is logged and the attach goes on, as 1.4.5's supervisor did (`supervisor.mjs:488-500`). A cold start still fails on it.
#[tokio::test]
async fn a_conf_that_cannot_be_reconciled_fails_a_cold_start_but_not_an_attach() {
    let dir = tempfile::tempdir().unwrap();
    let data = pgdata(dir.path());
    std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
    let conf = data.join("postgresql.conf");
    std::fs::write(&conf, b"shared_buffers = 32MB # \xff\n").unwrap();
    let fake = FakePgProcesses::new(dir.path());

    let failed = ensure_with(dir.path(), &fake, false, false, false).await.err().expect("a cold start fails");
    assert!(failed.message().contains("valid UTF-8"), "the conf's error fails the start: {}", failed.message());

    pid_file(&data, std::process::id(), 55_910);
    assert_eq!(ensure_with(dir.path(), &fake, true, false, false).await.expect("attaches").port(), 55_910);
    assert_eq!(std::fs::read(&conf).unwrap(), b"shared_buffers = 32MB # \xff\n");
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
    for linux in [false, true] {
        for kept in [&made_by_150, &edited_after_150, &older_started_by_150] {
            let dir = tempfile::tempdir().unwrap();
            let data = pgdata(dir.path());
            std::fs::write(data.join("PG_VERSION"), "17\n").unwrap();
            std::fs::write(data.join("postgresql.conf"), kept).unwrap();
            let failed = ensure_with(dir.path(), &FakePgProcesses::new(dir.path()), false, linux, false).await.err().expect("no pg_ctl to start");
            assert!(failed.message().contains("pg_ctl start failed"), "the start got past the reconcile: {}", failed.message());
            assert_eq!(&std::fs::read_to_string(data.join("postgresql.conf")).unwrap(), kept, "linux={linux}");
            assert!(!data.join("postgresql.conf.bak").exists(), "linux={linux}: not rewritten");
        }
    }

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
