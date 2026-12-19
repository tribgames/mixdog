//! The PostgreSQL cluster behind memory and session search: one bundled
//! runtime (`bin/`, `lib/`, `share/`, pgvector included), one data directory.
//! `PgCluster::ensure` attaches to a postmaster that already serves the data
//! directory, else makes the cluster when the directory holds none (in
//! `pgdata.init`, renamed to `pgdata` once whole) and starts one. The core is the
//! only process of its data dir, so there is no secondary-attach protocol.
//!
//! Every child but `pg_ctl start` (`initdb`, `pg_ctl reload|stop`) runs under the one process
//! manager through [`Processes`], with these limits: `reload` 5 s, `stop` its `-t`
//! seconds plus one; `initdb` has none and is ended by the caller's cancel. `pg_ctl start` is spawned
//! outside the manager and not waited for (the readiness poll, 30 s, is its bound). A quitting core
//! stops it, and on Windows it is put in a kill-on-close job the core holds for its life
//! (`OWNED_SERVERS`), so the server ends with the core even when the core is killed; on Unix the
//! postmaster, once it is ready, is named to the core's warden (`tie_postmaster`), which gives it a fast
//! shutdown when the core ends. A postmaster left by a killed core elsewhere is still attached to through
//! `postmaster.pid`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::{DurabilityIo, LaneToken, TaskClass};
use tokio_postgres::NoTls;
use tokio_util::sync::CancellationToken;

use super::db;
use crate::memory::error::{MemoryError, OpeningPhase, Result};
use crate::model_install::fsio;
use crate::tidy::process::{ProcessResult, Processes, RunOptions};

/// First port tried for a product postmaster, and how many ports above it are scanned.
pub const DEFAULT_PORT: u16 = 55432;
pub(crate) const PORT_SPAN: u16 = 200;
/// How long a postmaster this start spawned has to answer before the start gives up on it and stops it, unless `pg_ctl` still runs or the
/// postmaster has not come up by its own word (crash recovery, which a stop would send back to the start of its redo): that one is waited for as
/// long as it lives.
const START_DEADLINE: Duration = Duration::from_secs(30);
/// The cluster's directory in the profile, and the server log beside it.
const DATA_DIR: &str = "pgdata";
const SERVER_LOG: &str = "pg.log";
/// `await delay(250)` of Node's `startAndWaitReady`.
const READY_POLL: Duration = Duration::from_millis(250);

/// The `-t` of the stop of an abandoned start (`STOP_SECONDS` of the memory stack's own stop).
const STOP_TIMEOUT_SECONDS: u64 = 15;
/// `pg_ctl status` (`timeoutMs: 3_000`).
const STATUS_LIMIT: Duration = Duration::from_secs(3);
/// `pg_ctl reload` (`timeoutMs: 5_000`).
const RELOAD_LIMIT: Duration = Duration::from_secs(5);
/// One readiness probe: `healthcheckPg`'s `connectionTimeoutMillis: 2000`.
const HEALTH_LIMIT: Duration = Duration::from_secs(2);

/// A bundled PostgreSQL runtime directory.
#[derive(Debug, Clone)]
pub struct PgRuntime {
    dir: PathBuf,
}

impl PgRuntime {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    fn bin(&self, name: &str) -> PathBuf {
        let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
        self.dir.join("bin").join(file)
    }

    /// What a child of the runtime gets on top of this process's environment, which it inherits as it is (`libEnv`): the runtime's libraries
    /// reachable. Linux binaries find them through their `$ORIGIN` RUNPATH instead: an `LD_LIBRARY_PATH` would also reach the `/bin/sh`
    /// that `pg_ctl` and `initdb` start, which then loads the bundled, older `libreadline`.
    fn env(&self) -> HashMap<String, String> {
        let lib = self.dir.join("lib").to_string_lossy().into_owned();
        if cfg!(target_os = "linux") {
            HashMap::new()
        } else if cfg!(target_os = "macos") {
            HashMap::from([("DYLD_LIBRARY_PATH".to_owned(), lib)])
        } else {
            // Windows keeps the DLLs beside the executables.
            let path = std::env::var_os("PATH").unwrap_or_default();
            HashMap::from([("PATH".to_owned(), format!("{};{}", self.dir.join("bin").display(), path.to_string_lossy()))])
        }
    }

    /// One child to its end under `limit` (zero: none) and `cancel`; `Err` is the failure text.
    async fn run(&self, processes: &Processes, name: &str, args: &[String], limit: Duration, cancel: Option<&CancellationToken>) -> Result<ProcessResult> {
        let env = self.env();
        let bin = self.bin(name);
        let options = RunOptions { env: Some(&env), inherit_env: true, timeout: limit, cancel, ..RunOptions::new(&self.dir) };
        let done = processes.run(&bin.to_string_lossy(), args, options).await;
        if done.code == 0 && !done.timed_out && done.error.is_empty() {
            return Ok(done);
        }
        let text = [done.stderr.as_str(), done.stdout.as_str(), done.error.as_str()]
            .into_iter()
            .map(str::trim)
            .find(|text| !text.is_empty())
            .map_or_else(|| format!("status {}", done.code), str::to_owned);
        Err(MemoryError::Runtime(format!("{name} failed: {text}")))
    }

    /// `pg_ctl reload -D`: the running server re-reads its configuration, within 5 s.
    pub async fn reload(&self, processes: &Processes, data_dir: &Path) -> Result<()> {
        let args = ["reload".to_owned(), "-D".to_owned(), data_dir.to_string_lossy().into_owned()];
        self.run(processes, "pg_ctl", &args, RELOAD_LIMIT, None).await.map(drop)
    }
}

/// A running postmaster serving one data directory.
#[derive(Clone)]
pub struct PgCluster {
    runtime: PgRuntime,
    data_dir: PathBuf,
    port: u16,
    /// The lane the data directory's files are read and written on.
    lane: DurabilityIo,
    /// The process manager the cluster's children run under.
    processes: Processes,
}

/// Base settings every cluster created here starts with (`freshClusterConfAppend`,
/// `process.mjs:273-294`), followed by the versioned override blocks V2, V3, V4, and V5.
const FRESH_CLUSTER_CONF_BASE: &str = "
# mixdog overrides — appended by pg-process.mjs
default_transaction_isolation = 'read committed'
listen_addresses = '127.0.0.1'
log_min_messages = warning
log_line_prefix = '%t [%p]: '

# Defender/AV latency mitigations
synchronous_commit = off
checkpoint_timeout = 15min
max_wal_size = 2GB
wal_compression = on
wal_init_zero = off
wal_recycle = off
";

const CONF_V2_MARKER: &str = "# mixdog overrides v2 — bgwriter / checkpoint distribution";
const CONF_V3_MARKER: &str = "# mixdog overrides v3 — bounded local-app resources";
const CONF_V4_MARKER: &str = "# mixdog overrides v4 — resident-memory bounds";

fn build_v2_block(linux: bool) -> String {
    let mut block = format!("\n{CONF_V2_MARKER}\ncheckpoint_completion_target = 0.9\nbgwriter_lru_maxpages = 1000\nbgwriter_delay = 50ms\n");
    if linux {
        block.push_str("effective_io_concurrency = 32\n");
    }
    block
}

const CONF_V3_BLOCK: &str = "
# mixdog overrides v3 — bounded local-app resources
max_connections = 32
jit = off
";

const CONF_V4_BLOCK: &str = "
# mixdog overrides v4 — resident-memory bounds
shared_buffers = 32MB
wal_buffers = 1MB
work_mem = 4MB
maintenance_work_mem = 64MB
";

/// The setting a sensitive scrub relies on (`session_search/db.rs` `scrub`): a WAL segment past
/// the redo point is deleted, never renamed for reuse with its old bytes. Appended once to the
/// configuration of a cluster made before it; a cluster made here has it from `init`.
const SCRUB_CONF_MARKER: &str = "# mixdog overrides v5 — no WAL segment reuse";
const SCRUB_CONF: &str = "
# mixdog overrides v5 — no WAL segment reuse
wal_recycle = off
";

fn fresh_cluster_conf_append(linux: bool) -> String {
    let v2 = build_v2_block(linux);
    let mut out = String::with_capacity(FRESH_CLUSTER_CONF_BASE.len() + v2.len() + CONF_V3_BLOCK.len() + CONF_V4_BLOCK.len() + SCRUB_CONF.len());
    out.push_str(FRESH_CLUSTER_CONF_BASE);
    out.push_str(&v2);
    out.push_str(CONF_V3_BLOCK);
    out.push_str(CONF_V4_BLOCK);
    out.push_str(SCRUB_CONF);
    out
}

/// `holdsNoData` of the conf as text (`atomic-file.mjs:330`): JS `/^[\0\s]*$/` (ECMAScript `\s`, where U+0085 is not whitespace
/// and U+FEFF is). It also decides the backup, so a conf taken for damaged never replaces a good `.bak`.
fn conf_holds_no_data(content: &[u8]) -> bool {
    String::from_utf8_lossy(content).chars().all(|c| c == '\0' || mixdog_js::is_js_space(c))
}

/// Migration (`process.mjs:176-178`): an earlier v2 emitted `effective_io_concurrency` on every POSIX platform. Off Linux every
/// match of JS `/^effective_io_concurrency\s*=\s*\d+\s*\r?\n/m` goes in one pass: `^` at the start or after a JS line terminator,
/// `\s` JS whitespace, `\d` ASCII digits. The conf is matched as bytes: a character outside ASCII is matched in UTF-8.
fn strip_platform_invalid_lines(conf: &[u8], linux: bool) -> Vec<u8> {
    if linux {
        return conf.to_owned();
    }
    static INVALID_IO_CONCURRENCY: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        const JS_WS: &str = r"[ \t\n\x0b\x0c\r\u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}]";
        regex::bytes::Regex::new(&format!(r"effective_io_concurrency{JS_WS}*={JS_WS}*[0-9]+{JS_WS}*\r?\n")).expect("static regex")
    });
    let line_ends = |before: &[u8]| ["\n", "\r", "\u{2028}", "\u{2029}"].iter().any(|end| before.ends_with(end.as_bytes()));
    let mut kept = Vec::with_capacity(conf.len());
    let mut from = 0;
    // A match holds no `e` past its name, so one that does not start a line never hides one that does.
    for found in INVALID_IO_CONCURRENCY.find_iter(conf) {
        let before = &conf[..found.start()];
        if before.is_empty() || line_ends(before) {
            kept.extend_from_slice(&conf[from..found.start()]);
            from = found.end();
        }
    }
    kept.extend_from_slice(&conf[from..]);
    kept
}

/// The reconciled conf ([`reconcile_conf`]) of a conf in UTF-8.
#[cfg(test)]
fn reconcile_conf_text(text: &str, linux: bool) -> Option<String> {
    reconcile_conf(text.as_bytes(), linux).map(|conf| String::from_utf8(conf).expect("a conf in UTF-8 stays in UTF-8"))
}

/// The parameter a conf line assigns, in lower case (PostgreSQL's names ignore case): the name that opens the line (after blanks), with a value
/// after it. `None` for a blank line, a comment and an `include` line.
fn assigned(line: &[u8]) -> Option<Vec<u8>> {
    let line = line.trim_ascii_start();
    let end = line.iter().position(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.') || *byte >= 0x80)).unwrap_or(line.len());
    let name = line[..end].to_ascii_lowercase();
    let value = line[end..].trim_ascii_start();
    let value = value.strip_prefix(b"=").unwrap_or(value).trim_ascii();
    let opens = name.first().is_some_and(|first| !first.is_ascii_digit() && *first != b'.');
    let include = matches!(name.as_slice(), b"include" | b"include_if_exists" | b"include_dir");
    (opens && !include && !value.is_empty() && !value.starts_with(b"#")).then_some(name)
}

/// Whether `bytes` holds `part`.
fn holds(bytes: &[u8], part: &str) -> bool {
    bytes.windows(part.len()).any(|window| window == part.as_bytes())
}

/// Reconciles `postgresql.conf` (`process.mjs:181-204`) byte for byte, as PostgreSQL reads it (a line saved in the system code page is not
/// UTF-8, and its bytes stay as they are): a crash-damaged file (`holdsNoData`) becomes the conf a new cluster gets, and lines a crash zeroed
/// go (PostgreSQL refuses a file that holds a NUL); off Linux every `effective_io_concurrency` line goes; a conf without V5 gets the V2-V4
/// blocks it lacks, then V5. V5 only ever came from a Rust core, which made its conf with V2-V4's values unmarked and started an older one as
/// it was: a block appended to a conf with V5 would override the user's lines after the core's own. So what a crash zeroed is put back where
/// it was: every setting of the core's blocks that no line from the start of the core's overrides on assigns any more, then V5's marker when it
/// went. `None` when nothing changes, so no write occurs.
fn reconcile_conf(original: &[u8], linux: bool) -> Option<Vec<u8>> {
    if conf_holds_no_data(original) {
        return Some(fresh_cluster_conf_append(linux).into_bytes());
    }
    let stripped = strip_platform_invalid_lines(original, linux);
    let mut lines: Vec<&[u8]> = Vec::new();
    let mut lost_at = None;
    for line in stripped.split_inclusive(|byte| *byte == b'\n') {
        if line.contains(&0) {
            lost_at.get_or_insert(lines.len());
        } else {
            lines.push(line);
        }
    }
    let restored = lost_at.map(|at| {
        let overrides = lines.iter().position(|line| line.starts_with(b"# mixdog overrides")).map_or(at, |first| first.min(at));
        let set: std::collections::HashSet<Vec<u8>> = lines[overrides..].iter().filter_map(|line| assigned(line)).collect();
        let mut restored = Vec::new();
        let mut taken = std::collections::HashSet::new();
        for setting in fresh_cluster_conf_append(linux).lines() {
            if let Some(name) = assigned(setting.as_bytes())
                && !set.contains(&name)
                && taken.insert(name)
            {
                restored.extend_from_slice(setting.as_bytes());
                restored.push(b'\n');
            }
        }
        if !lines.iter().any(|line| holds(line, SCRUB_CONF_MARKER)) {
            restored.extend_from_slice(SCRUB_CONF_MARKER.as_bytes());
            restored.push(b'\n');
        }
        (at, restored)
    });
    let mut conf = Vec::with_capacity(stripped.len());
    for (index, line) in lines.iter().enumerate() {
        if let Some((at, restored)) = &restored
            && *at == index
        {
            conf.extend_from_slice(restored);
        }
        conf.extend_from_slice(line);
    }
    if let Some((at, restored)) = &restored
        && *at == lines.len()
    {
        conf.extend_from_slice(restored);
    }
    if !holds(&conf, SCRUB_CONF_MARKER) {
        if !holds(&conf, CONF_V2_MARKER) {
            conf.extend_from_slice(build_v2_block(linux).as_bytes());
        }
        if !holds(&conf, CONF_V3_MARKER) {
            conf.extend_from_slice(CONF_V3_BLOCK.as_bytes());
        }
        if !holds(&conf, CONF_V4_MARKER) {
            conf.extend_from_slice(CONF_V4_BLOCK.as_bytes());
        }
        conf.extend_from_slice(SCRUB_CONF.as_bytes());
    }
    (conf != original).then_some(conf)
}

/// Spotlight opt-out (`process.mjs:493-497`): created only after `initdb` (which requires an empty
/// target directory); best-effort, never fails startup.
async fn write_spotlight_opt_out(lane: DurabilityIo, data_dir: &Path, macos: bool) {
    if !macos {
        return;
    }
    let _ = fsio::write(lane, &data_dir.join(".metadata_never_index"), Vec::new()).await;
}

/// Reconciles `postgresql.conf` in place (`ensureConfV2`, `process.mjs:181-204`). Returns `true`
/// when the file was rewritten.
async fn ensure_conf(lane: DurabilityIo, data_dir: &Path, linux: bool) -> Result<bool> {
    let conf = data_dir.join("postgresql.conf");
    // No configuration file: nothing to repair or append to, the postmaster's own start reports it.
    if !fsio::exists(lane, &conf).await? {
        return Ok(false);
    }
    let Some(bytes) = reconcile_conf(&fsio::read(lane, &conf).await?, linux) else {
        return Ok(false);
    };
    let opts =
        mixdog_statefile::Opts { backup: true, backup_accepts: Some(|previous| !conf_holds_no_data(previous) && !previous.contains(&0)), ..Default::default() };
    let written = lane
        .submit_wait(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &conf, &bytes, &opts))
        .await
        .map_err(std::io::Error::other)?;
    let _ = written.await.map_err(std::io::Error::other)?.map_err(std::io::Error::other)?;
    Ok(true)
}

/// An attach to a live server goes on when its conf could not be reconciled, which is logged (`supervisor.mjs:488-500`). A rewritten
/// conf is not reloaded: the server started from the intact file, and a conf repaired from damage has no base block.
fn log_unreconciled(reconciled: &Result<bool>) {
    if let Err(error) = reconciled {
        mixdog_rt::memory_stderr!("[supervisor-pg] reconcileConfV2 error (non-fatal): {}", error.message());
    }
}

/// `postmaster.pid` as text. Its second line is the data directory in the system code page, which is not UTF-8 on Windows for a folder
/// name outside ASCII; the lines read from it (pid, start, port, state) are ASCII either way.
async fn read_pid_file(lane: DurabilityIo, data_dir: &Path) -> std::io::Result<String> {
    fsio::read(lane, &data_dir.join("postmaster.pid")).await.map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
}

/// The postmaster a `postmaster.pid` speaks for: the pid it names (line one) and the start its writer recorded (line three, whole seconds since
/// the epoch).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Postmaster {
    pub(crate) pid: u32,
    started: i64,
}

impl Postmaster {
    /// Whether this postmaster of `data_dir` still holds its pid, as the OS answers now ([`judge`]).
    fn now(self, data_dir: &Path) -> Writer {
        judge(Some(self.started), self.pid, holder(self.pid, data_dir))
    }
}

/// What a `postmaster.pid` says of its writer once the OS is asked about its pid: it names none (no file, or no pid line yet), its writer is proven
/// alive, proven gone, or cannot be proven either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Writer {
    None,
    Alive(Postmaster),
    Gone(u32),
    Unproven(u32),
}

/// What the OS says of the process a pid names now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Holder {
    /// No process has the pid (there is none, or it has exited and is not reaped yet).
    None,
    /// A process that started at this time (whole seconds since the epoch) has it.
    #[cfg(not(target_os = "linux"))]
    Started(i64),
    /// A process has it whose start this process may not read.
    Unreadable,
    /// A process working in the data directory has it: a postmaster changes into its data directory and its children inherit that.
    #[cfg(target_os = "linux")]
    Here,
    /// A process working somewhere else has it.
    #[cfg(target_os = "linux")]
    Elsewhere,
}

/// The allowance `pg_ctl` gives between the start a postmaster records and a start it compares it with, both read off the host's clock
/// (`wait_for_postmaster_start`, REL_16_4 `pg_ctl.c`: the file's start may be up to 2 s before `pg_ctl`'s own).
#[cfg(not(target_os = "linux"))]
const START_SKEW: i64 = 2;

/// The writer of a file that names `pid` and recorded the start `recorded`, by what holds the pid now. A pid is handed out again only once its
/// process has exited, so a holder that was already running when the writer recorded its start is the writer, and one that started after it
/// got the pid since (from a reboot, or once the writer died) and wrote nothing. Without a recorded start, or without the holder's, only a pid
/// no process holds proves anything.
fn judge(recorded: Option<i64>, pid: u32, holder: Holder) -> Writer {
    match (holder, recorded) {
        (Holder::None, _) => Writer::Gone(pid),
        #[cfg(not(target_os = "linux"))]
        (Holder::Started(at), Some(started)) if at <= started + START_SKEW => Writer::Alive(Postmaster { pid, started }),
        #[cfg(not(target_os = "linux"))]
        (Holder::Started(_), Some(_)) => Writer::Gone(pid),
        #[cfg(not(target_os = "linux"))]
        (Holder::Started(_), None) => Writer::Unproven(pid),
        (Holder::Unreadable, _) => Writer::Unproven(pid),
        #[cfg(target_os = "linux")]
        (Holder::Here, Some(started)) => Writer::Alive(Postmaster { pid, started }),
        #[cfg(target_os = "linux")]
        (Holder::Here, None) => Writer::Unproven(pid),
        #[cfg(target_os = "linux")]
        (Holder::Elsewhere, _) => Writer::Gone(pid),
    }
}

/// What holds `pid` now, by the creation time the kernel keeps for the process (`GetProcessTimes`).
#[cfg(windows)]
fn holder(pid: u32, _data_dir: &Path) -> Holder {
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_INVALID_PARAMETER, FILETIME, GetLastError, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // 100 ns intervals from 1601-01-01 to the epoch.
    const EPOCH: u64 = 116_444_736_000_000_000;
    // SAFETY: a plain handle query; the handle is closed below.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        // SAFETY: reads the calling thread's last error.
        return if unsafe { GetLastError() } == ERROR_INVALID_PARAMETER { Holder::None } else { Holder::Unreadable };
    }
    let unset = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user, mut code) = (unset, unset, unset, unset, 0u32);
    // SAFETY: `handle` is a valid process handle; the rest are out-parameters.
    let (coded, timed) =
        unsafe { (GetExitCodeProcess(handle, &mut code) != 0, GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) != 0) };
    // SAFETY: `handle` was opened above.
    unsafe { CloseHandle(handle) };
    match (coded, timed) {
        (true, _) if code != STILL_ACTIVE as u32 => Holder::None,
        (true, true) => {
            let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            Holder::Started(i64::try_from(ticks.saturating_sub(EPOCH) / 10_000_000).unwrap_or(i64::MAX))
        }
        _ => Holder::Unreadable,
    }
}

/// What holds `pid` now, by procfs: its state (`/proc/<pid>/stat`, field 3) and the directory it works in (`/proc/<pid>/cwd`). Linux keeps a
/// process's start only as ticks after the boot, and the boot's wall-clock time moves with every step of the clock, so a start derived from the
/// two cannot be compared with the one the postmaster recorded; where the process works is compared instead.
#[cfg(target_os = "linux")]
#[allow(clippy::disallowed_methods, reason = "procfs is kernel memory, not a disk; the data directory is resolved once per question")]
fn holder(pid: u32, data_dir: &Path) -> Holder {
    let stat = match std::fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => return Holder::None,
        Err(_) => return Holder::Unreadable,
    };
    // The name (field 2) is in parentheses and may hold spaces and parentheses itself: the fields after the last `)` start at field 3.
    let state = stat.rsplit_once(')').and_then(|(_, rest)| rest.split_whitespace().next().map(str::to_owned));
    if matches!(state.as_deref(), Some("Z" | "X" | "x")) {
        return Holder::None;
    }
    match (std::fs::read_link(format!("/proc/{pid}/cwd")), std::fs::canonicalize(data_dir)) {
        (Ok(cwd), Ok(here)) if cwd == here => Holder::Here,
        (Ok(_), Ok(_)) => Holder::Elsewhere,
        (Err(error), _) if error.kind() == std::io::ErrorKind::NotFound || error.raw_os_error() == Some(libc::ESRCH) => Holder::None,
        _ => Holder::Unreadable,
    }
}

/// What holds `pid` now, by the start the kernel recorded at its fork (`proc_pidinfo`, `PROC_PIDTBSDINFO`).
#[cfg(target_os = "macos")]
fn holder(pid: u32, _data_dir: &Path) -> Holder {
    // SAFETY: zeroed is a valid initial state for this plain-data struct.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: `info` is an out-parameter of `size` bytes.
    let read = unsafe { libc::proc_pidinfo(pid as libc::c_int, libc::PROC_PIDTBSDINFO, 0, (&raw mut info).cast(), size) };
    if read == size {
        return if info.pbi_status == libc::SZOMB { Holder::None } else { Holder::Started(info.pbi_start_tvsec as i64) };
    }
    if std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) { Holder::None } else { Holder::Unreadable }
}

/// Elsewhere the OS tells only whether a process has the pid.
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
fn holder(pid: u32, _data_dir: &Path) -> Holder {
    if mixdog_statefile::process_exists(pid) { Holder::Unreadable } else { Holder::None }
}

/// What one read of `postmaster.pid` says: the postmaster's pid (line one), the start it recorded (line three), its port (line four) and its own
/// word on its state (line eight: `starting` until it accepts sessions, then `ready`), each when the postmaster has written it.
#[derive(Default)]
struct PostmasterRecord {
    pid: Option<u32>,
    started: Option<i64>,
    port: Option<u16>,
    status: Option<String>,
}

impl PostmasterRecord {
    fn of(text: &str) -> Self {
        let lines: Vec<&str> = text.lines().map(str::trim).collect();
        Self {
            pid: lines.first().and_then(|line| line.parse().ok()).filter(|pid| *pid > 0),
            started: lines.get(2).and_then(|line| line.parse().ok()),
            port: lines.get(3).and_then(|line| line.parse().ok()).filter(|port| *port > 0),
            status: lines.get(7).map(|line| (*line).to_owned()),
        }
    }

    fn says_starting(&self) -> bool {
        self.status.as_deref() == Some("starting")
    }

    /// Whether the postmaster has not come up yet by its own word: it writes line eight (`starting`) only once its sockets, its temporary files
    /// and its authentication files are dealt with, and `ready`, `standby` or `stopping` there after.
    fn opening(&self) -> bool {
        self.status.as_deref().is_none_or(|status| status == "starting")
    }

    /// What the file of `data_dir` says of its writer, the OS asked about its pid now ([`judge`]).
    fn writer(&self, data_dir: &Path) -> Writer {
        match self.pid {
            None => Writer::None,
            Some(pid) => judge(self.started, pid, holder(pid, data_dir)),
        }
    }
}

async fn read_postmaster(lane: DurabilityIo, data_dir: &Path) -> PostmasterRecord {
    read_pid_file(lane, data_dir).await.map_or_else(|_| PostmasterRecord::default(), |text| PostmasterRecord::of(&text))
}

/// The pid line (first) of `postmaster.pid`, when a postmaster recorded one.
#[cfg(any(unix, test))]
async fn read_postmaster_pid(lane: DurabilityIo, data_dir: &Path) -> Option<u32> {
    read_postmaster(lane, data_dir).await.pid
}

/// What a `postmaster.pid` of `text` says of its writer, its pid line checked: a line that is not a pid is an error, never absence.
fn checked_writer(text: &str, data_dir: &Path) -> std::io::Result<Writer> {
    match text.lines().next().map(str::trim).filter(|line| !line.is_empty()) {
        None => Ok(Writer::None),
        Some(line) => {
            line.parse::<u32>().map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            Ok(PostmasterRecord::of(text).writer(data_dir))
        }
    }
}

/// The step a live postmaster of `data_dir` is at by its own records: one whose `postmaster.pid` says `starting` replays its log after an
/// unclean shutdown when `global/pg_control` says so (`DB_IN_CRASH_RECOVERY`, which its startup process writes as the redo begins); any other is
/// starting.
async fn postmaster_phase(lane: DurabilityIo, data_dir: &Path, record: &PostmasterRecord) -> OpeningPhase {
    // `DBState` (`pg_control.h`): the `state` field follows the 8-byte system identifier and the two 4-byte version numbers, in the machine's
    // byte order.
    const DB_IN_CRASH_RECOVERY: u32 = 4;
    if !record.says_starting() {
        return OpeningPhase::Starting;
    }
    let control = fsio::read(lane, &data_dir.join("global").join("pg_control")).await.unwrap_or_default();
    let state = control.get(16..20).map(|state| u32::from_ne_bytes([state[0], state[1], state[2], state[3]]));
    if state == Some(DB_IN_CRASH_RECOVERY) { OpeningPhase::Recovering } else { OpeningPhase::Starting }
}

/// How long the warden lets a tied postmaster run the fast shutdown it sends it (SIGINT) once the core has ended, before it kills what
/// is left: `pg_ctl`'s own wait for a stop to finish (`-t`, 60 s unless `PGCTLTIMEOUT` says otherwise). A fast shutdown ends the
/// backends, then writes the shutdown checkpoint, every dirty buffer (at most `shared_buffers`, 32 MB here) and the WAL up to it, which
/// is what makes the commits acknowledged under `synchronous_commit = off` durable; a kill before it ends can lose them.
#[cfg(unix)]
const POSTMASTER_SHUTDOWN_WAIT: Duration = Duration::from_secs(60);

/// Names the ready postmaster this core started to the core's warden: `pg_ctl` made it the leader of a session of its own, so
/// only this ends it, and every backend, with the core however the core ends, by its fast shutdown ([`POSTMASTER_SHUTDOWN_WAIT`]).
/// Until it is ready a killed core leaves it to the next launch (`settle_leftover_postmaster`).
#[cfg(unix)]
async fn tie_postmaster(lane: DurabilityIo, data_dir: &Path) {
    let tied = match read_postmaster_pid(lane, data_dir).await {
        Some(pid) => mixdog_spawn::warden::tie(pid, mixdog_spawn::warden::End::Interrupt(POSTMASTER_SHUTDOWN_WAIT)),
        None => Err(std::io::Error::new(std::io::ErrorKind::NotFound, "postmaster.pid names no pid")),
    };
    if let Err(error) = tied {
        tracing::warn!(%error, "[pg-process] the postmaster is not tied to the core: a killed core leaves it running");
    }
}

/// The port line (fourth) of `postmaster.pid`, when a postmaster recorded one.
async fn read_postmaster_port(lane: DurabilityIo, data_dir: &Path) -> Option<u16> {
    read_postmaster(lane, data_dir).await.port
}

/// A text value as the server sent it. The server holds its data directory in the system code page, whose bytes are not UTF-8 on Windows for a
/// folder name outside ASCII, which a `String` would refuse.
struct ServerBytes(Vec<u8>);

impl<'a> tokio_postgres::types::FromSql<'a> for ServerBytes {
    fn from_sql(_: &tokio_postgres::types::Type, raw: &'a [u8]) -> std::result::Result<Self, Box<dyn std::error::Error + Sync + Send>> {
        Ok(Self(raw.to_vec()))
    }

    fn accepts(ty: &tokio_postgres::types::Type) -> bool {
        *ty == tokio_postgres::types::Type::TEXT
    }
}

/// The directory a server names (`data_directory`) as this process names it: its bytes on Unix; on Windows the system code page's, in which
/// PostgreSQL takes and keeps its paths. `None` for bytes that code page does not decode.
#[cfg(unix)]
fn served_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStrExt as _;
    Some(PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

#[cfg(windows)]
fn served_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;
    use windows_sys::Win32::Globalization::{CP_ACP, MB_ERR_INVALID_CHARS, MultiByteToWideChar};
    let len = i32::try_from(bytes.len()).ok().filter(|len| *len > 0)?;
    // SAFETY: a size query over `bytes`, whose length is `len`.
    let units = unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    let mut wide = vec![0u16; usize::try_from(units).ok().filter(|units| *units > 0)?];
    // SAFETY: `wide` holds `units` units.
    let written = unsafe { MultiByteToWideChar(CP_ACP, MB_ERR_INVALID_CHARS, bytes.as_ptr(), len, wide.as_mut_ptr(), units) };
    (written == units).then(|| PathBuf::from(std::ffi::OsString::from_wide(&wide)))
}

/// The server's refusal as the cause of a failure: the driver's own text names only its kind (`db error`).
fn refusal(error: tokio_postgres::Error) -> String {
    match std::error::Error::source(&error) {
        Some(cause) => format!("{error}: {cause}"),
        None => error.to_string(),
    }
}

/// The data directory the server of a session names (`data_directory`), as it sent it.
async fn served_directory(client: &tokio_postgres::Client) -> std::result::Result<Vec<u8>, String> {
    let row = client.query_one("SELECT current_setting('data_directory')", &[]).await.map_err(refusal)?;
    row.try_get::<_, ServerBytes>(0).map(|served| served.0).map_err(refusal)
}

/// Whether `served`, the data directory the server on `port` names, is `data_dir` itself (the same directory, however its path is spelled); `Err`
/// names the other one.
async fn same_directory(served: &[u8], port: u16, data_dir: &Path, lane: DurabilityIo) -> std::result::Result<(), String> {
    let other = || format!("the server on port {port} serves another data directory ({})", String::from_utf8_lossy(served));
    let Some(path) = served_path(served) else { return Err(other()) };
    let ours = data_dir.to_owned();
    match crate::lane::io_on_lane(lane, move || same_file::is_same_file(&path, &ours)).await {
        Ok(true) => Ok(()),
        Ok(false) | Err(_) => Err(other()),
    }
}

/// The proof a connection to the server on `port` gives before anything else is sent on it: that server serves `data_dir`. A port names only
/// whoever listens on it now; once this cluster's postmaster has ended, another profile's can listen there and would answer as this one.
pub(super) async fn serves(client: &tokio_postgres::Client, port: u16, data_dir: &Path, lane: DurabilityIo) -> std::result::Result<(), String> {
    same_directory(&served_directory(client).await?, port, data_dir, lane).await
}

/// `healthcheckPg`, and the proof that the server is this cluster's ([`serves`]) on a session of its own. `Err` is why not. A bare TCP connect
/// is not readiness: a postmaster that is still starting up accepts the socket and then refuses every session with `FATAL: the database system
/// is starting up` (57P03).
async fn serving(port: u16, data_dir: &Path, lane: DurabilityIo) -> std::result::Result<(), String> {
    let asked = async {
        let (client, connection) = db::config(port, "postgres", None).connect(NoTls).await.map_err(refusal)?;
        tokio::select! {
            answered = served_directory(&client) => answered,
            _ = connection => Err("the connection closed before the probe was answered".to_owned()),
        }
    };
    let served = mixdog_rt::time::timeout(HEALTH_LIMIT, asked).await.unwrap_or_else(|_| Err(format!("no answer within {} s", HEALTH_LIMIT.as_secs())))?;
    same_directory(&served, port, data_dir, lane).await
}

/// The text of a start a stop ended.
const CANCELLED_START: &str = "the start was cancelled before postgres was ready";

/// How long an alive postmaster that does not answer yet (crash recovery, a start another process began) is waited for (`waitForPostmasterReady`'s
/// `timeoutMs`); past it only one that has not come up by its own word is waited for, as long as it lives.
const RECOVERY_WAIT: Duration = Duration::from_secs(30);

/// A postmaster that does not answer as a test holds it, and the moment each question is asked.
#[cfg(test)]
pub(crate) trait Health: Send + Sync {
    fn healthy(&self, port: u16) -> futures::future::BoxFuture<'static, bool>;
}

/// What a start asks and waits on: the readiness probe, the wait for an alive postmaster that does not answer yet (`waitForPostmasterReady`'s
/// `timeoutMs`, 30 s) and the wait for the spawn lock (`withFileLock(…, { timeoutMs: 30_000 })`, `supervisor.mjs:618`). A release build has only Node's
/// (the session probe and the two 30 s waits) and carries nothing: the fields exist in a test build alone.
#[derive(Clone)]
pub(crate) struct Start {
    /// The test's probe in place of the session one ([`serving`]).
    #[cfg(test)]
    pub health: Option<std::sync::Arc<dyn Health>>,
    #[cfg(test)]
    pub recovery_wait: Duration,
    #[cfg(test)]
    pub lock_wait: Duration,
    /// Holds a start between its admission and the spawn of `pg_ctl start`; it is told the port the start chose.
    #[cfg(test)]
    pub before_spawn: Option<std::sync::Arc<dyn Fn(u16) -> futures::future::BoxFuture<'static, ()> + Send + Sync>>,
}

impl Start {
    /// Node's: the session probe and 30 s for each wait.
    pub(crate) fn node() -> Self {
        #[cfg(test)]
        {
            Self { health: None, recovery_wait: RECOVERY_WAIT, lock_wait: SPAWN_LOCK_WAIT, before_spawn: None }
        }
        #[cfg(not(test))]
        Self {}
    }

    /// The server on `port` answers a session and serves `data_dir` ([`serving`]), or why not.
    async fn probe(&self, port: u16, data_dir: &Path, lane: DurabilityIo) -> std::result::Result<(), String> {
        #[cfg(test)]
        if let Some(health) = &self.health {
            return if health.healthy(port).await { Ok(()) } else { Err("the test's probe refused the session".to_owned()) };
        }
        serving(port, data_dir, lane).await
    }

    #[cfg(not(test))]
    fn recovery_wait(&self) -> Duration {
        RECOVERY_WAIT
    }

    #[cfg(test)]
    fn recovery_wait(&self) -> Duration {
        self.recovery_wait
    }

    #[cfg(not(test))]
    fn lock_wait(&self) -> Duration {
        SPAWN_LOCK_WAIT
    }

    #[cfg(test)]
    fn lock_wait(&self) -> Duration {
        self.lock_wait
    }
}

/// `<dataDir>/pg-spawn.lock`'s acquisition timeout (`supervisor.mjs:618`).
const SPAWN_LOCK_WAIT: Duration = Duration::from_secs(30);

/// What `waitForPostmasterReady` (`supervisor.mjs:339-352`) answers: the postmaster came up (on its port), stayed alive without coming up for
/// `wait` (with the session error it gave last), or exited while waited for.
#[derive(Debug, PartialEq, Eq)]
enum Recovery {
    Ready(u16),
    AliveNotReady(String),
    Gone,
    /// The start's own cancel (a stop) came first.
    Cancelled,
}

/// `waitForPostmasterReady`: while `postmaster` is the proven writer of its file, reports the step it is at and probes the port its file names
/// every `READY_POLL`, giving up at `wait` (Node's `Date.now()` deadline; here the runtime's clock, which a test holds) unless it has not come
/// up yet by its own word. Its file is read before the probe, so each question is the last step before the poll's sleep.
async fn await_recovery(
    postmaster: Postmaster,
    lane: DurabilityIo,
    data_dir: &Path,
    start: &Start,
    launch: &(dyn Launch + Send + Sync),
    cancel: &CancellationToken,
) -> Recovery {
    let deadline = tokio::time::Instant::now() + start.recovery_wait();
    let mut refused = None;
    loop {
        let record = read_postmaster(lane, data_dir).await;
        if record.writer(data_dir) != Writer::Alive(postmaster) {
            return Recovery::Gone;
        }
        launch.phase(postmaster_phase(lane, data_dir, &record).await);
        let past = tokio::time::Instant::now() >= deadline;
        if let Some(port) = record.port {
            match start.probe(port, data_dir, lane).await {
                Ok(()) => return Recovery::Ready(port),
                Err(why) => refused = Some(why),
            }
        }
        if past && !record.opening() {
            return Recovery::AliveNotReady(refused.unwrap_or_else(|| "its postmaster.pid names no port".to_owned()));
        }
        // A stop ends the wait (Node's wait is not cancellable; its stop gives up on an opening after 6 s, `supervisor.mjs:793`).
        tokio::select! {
            () = cancel.cancelled() => return Recovery::Cancelled,
            () = mixdog_rt::time::sleep(READY_POLL) => {}
        }
    }
}

/// A `postmaster.pid` of the published cluster found while the cluster does not answer (`supervisor.mjs:571-613`). The file speaks only for its
/// writer, proven by its pid and the start it recorded ([`judge`]). A writer proven alive owns the data directory: it is followed (its step
/// reported) for up to `wait` (as long as it lives while it has not come up by its own word) and attached to when a session proves it serves the
/// directory (recovery after a kill, another starter's postmaster), and a start beside it is refused. A file whose writer is proven gone (no
/// process has its pid, or one that started after the file's recorded start) is a leftover, removed before the start as PostgreSQL removes the
/// file of a dead pid (`CreateLockFile`, REL_16_4 `miscinit.c`). Backends that outlived its writer still stop the start, which looks for their
/// shared memory by the data directory itself rather than by the file: on Windows under the name of the directory's full path, the only check
/// PostgreSQL has there; on Unix at the keys from the directory's inode up to the first free one, so a segment its writer placed past keys
/// others held then, and free now, is found only through the file's key, which the removal takes away. A file whose writer cannot be proven
/// either way is left for PostgreSQL to judge, whose refusal is then the start's. `Some(port)` is an attached postmaster; `None` means the directory is the start's.
async fn settle_leftover_postmaster(
    lane: DurabilityIo,
    data_dir: &Path,
    start: &Start,
    launch: &(dyn Launch + Send + Sync),
    cancel: &CancellationToken,
) -> Result<Option<u16>> {
    loop {
        let postmaster = match read_postmaster(lane, data_dir).await.writer(data_dir) {
            Writer::None => return Ok(None),
            Writer::Gone(pid) => {
                match fsio::remove_file(lane, &data_dir.join("postmaster.pid")).await {
                    Ok(()) => mixdog_rt::memory_stderr!("[supervisor-pg] postmaster PID {pid} is not running; its leftover postmaster.pid was removed"),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => mixdog_rt::memory_stderr!(
                        "[supervisor-pg] postmaster PID {pid} is not running; its leftover postmaster.pid could not be removed ({error}), PostgreSQL judges it at the start"
                    ),
                }
                return Ok(None);
            }
            Writer::Unproven(pid) => {
                mixdog_rt::memory_stderr!("[supervisor-pg] the start of PID {pid} cannot be read; PostgreSQL judges its postmaster.pid at the start");
                return Ok(None);
            }
            Writer::Alive(postmaster) => postmaster,
        };
        let pid = postmaster.pid;
        mixdog_rt::memory_stderr!("[supervisor-pg] postmaster PID {pid} alive but not ready — awaiting it");
        match await_recovery(postmaster, lane, data_dir, start, launch, cancel).await {
            Recovery::Ready(port) => {
                mixdog_rt::memory_stderr!("[supervisor-pg] attaching to PG pid={pid} port={port}");
                return Ok(Some(port));
            }
            Recovery::AliveNotReady(refused) => {
                return Err(MemoryError::Runtime(format!(
                    "[supervisor-pg] existing postmaster PID {pid} remains alive but unhealthy ({refused}); refusing concurrent start"
                )));
            }
            Recovery::Cancelled => return Err(MemoryError::Runtime(CANCELLED_START.to_owned())),
            // The file it left, or one a later writer made, is judged again.
            Recovery::Gone => {}
        }
    }
}

/// `PG_LOG_MAX_BYTES` (`supervisor.mjs:67`).
const LOG_MAX_BYTES: u64 = 10 * 1024 * 1024;

/// `rotateLogIfNeeded` (`supervisor.mjs:92-108`), which `_startFresh` runs before every fresh start (`:359`), never on an attach: a log larger than
/// 10 MB is renamed to `<log>.1`, the one archive kept (an older archive is removed first); a missing log, or any failure, leaves things as they are.
#[allow(clippy::disallowed_methods, reason = "the call is a lane job")]
async fn rotate_log_if_needed(lane: DurabilityIo, log: &Path) {
    let log = log.to_owned();
    let _ = crate::lane::io_on_lane(lane, move || {
        if std::fs::metadata(&log)?.len() > LOG_MAX_BYTES {
            let mut archive = log.clone().into_os_string();
            archive.push(".1");
            let _ = std::fs::remove_file(&archive);
            std::fs::rename(&log, archive)?;
        }
        Ok(())
    })
    .await;
}

/// A replay's core (feature `assigned-pg-port`, never in an ordinary build): the port the replay chose outside the scanned range
/// (`MIXDOG_ASSIGNED_PG_PORT`), so no core beside it, scanning from [`DEFAULT_PORT`], can take it between the probe and the bind.
#[cfg(feature = "assigned-pg-port")]
fn assigned_port() -> Option<u16> {
    std::env::var("MIXDOG_ASSIGNED_PG_PORT").ok()?.parse().ok()
}

#[cfg(not(feature = "assigned-pg-port"))]
fn assigned_port() -> Option<u16> {
    None
}

enum PortProbe {
    Free,
    Unavailable(String),
    Error(std::io::Error),
}

/// Whether nothing holds `port` on 127.0.0.1: it can be bound and nothing answers on it. The bind is tried first: Windows takes two seconds to
/// refuse a loopback connection, and a port it reserved (a Hyper-V or WinNAT block) refuses the bind at once.
async fn probe_port(port: u16) -> PortProbe {
    match tokio::net::TcpListener::bind(("127.0.0.1", port)).await {
        Ok(listener) => drop(listener),
        Err(error) if matches!(error.kind(), std::io::ErrorKind::AddrInUse | std::io::ErrorKind::PermissionDenied) => {
            return PortProbe::Unavailable(error.to_string());
        }
        Err(error) => return PortProbe::Error(error),
    }
    if tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_err() {
        PortProbe::Free
    } else {
        PortProbe::Unavailable("listener answered on 127.0.0.1".to_owned())
    }
}

async fn ephemeral_port() -> std::io::Result<u16> {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
    Ok(listener.local_addr()?.port())
}

async fn free_port_with<P, PFut, F, FFut>(preferred: u16, mut probe: P, fallback: F) -> Result<u16>
where
    P: FnMut(u16) -> PFut,
    PFut: Future<Output = PortProbe>,
    F: FnOnce() -> FFut,
    FFut: Future<Output = std::io::Result<u16>>,
{
    let last = preferred.saturating_add(PORT_SPAN);
    let mut last_unavailable: Option<String> = None;
    for port in preferred..=last {
        match probe(port).await {
            PortProbe::Free => return Ok(port),
            PortProbe::Unavailable(reason) => last_unavailable = Some(reason),
            PortProbe::Error(error) => {
                return Err(MemoryError::Runtime(format!("cannot probe port {port} in {preferred}-{last}: {error}")));
            }
        }
    }
    fallback().await.map_err(|error| {
        let detail = last_unavailable.as_deref().unwrap_or("unknown");
        MemoryError::Runtime(format!("no free port in {preferred}-{last} ({detail}); OS fallback failed: {error}"))
    })
}

async fn free_port(preferred: u16) -> Result<u16> {
    free_port_with(preferred, probe_port, ephemeral_port).await
}

/// `initdb -L` input directory. On Windows initdb embeds its share path in
/// bootstrap SQL as system-code-page bytes, which a UTF-8 cluster rejects when
/// the path is not ASCII; such a share directory is reached through an ASCII
/// junction that is removed afterwards.
struct ShareDir {
    link: Option<PathBuf>,
}

impl ShareDir {
    async fn prepare(lane: DurabilityIo, processes: &Processes, runtime: &PgRuntime) -> Result<Self> {
        let share = runtime.dir.join("share");
        if !cfg!(windows) || share.to_string_lossy().is_ascii() {
            return Ok(Self { link: None });
        }
        let root = PathBuf::from(std::env::var_os("ProgramData").unwrap_or_default()).join(format!("mixdog-initdb-{}", uuid::Uuid::new_v4().simple()));
        fsio::create_dir_all(lane, &root).await?;
        let link = root.join("share");
        // Node makes the junction synchronously (`symlinkSync`); a child here gets `status`'s
        // short limit. `cmd.exe` reads its command line as a shell does: the share directory is named relative to the runtime, its working
        // directory, which `mklink /J` resolves, so the command holds no path of the profile's.
        let args = ["/C".to_owned(), "mklink".to_owned(), "/J".to_owned(), link.to_string_lossy().into_owned(), "share".to_owned()];
        let options = RunOptions { timeout: STATUS_LIMIT, ..RunOptions::new(&runtime.dir) };
        let made = processes.run("cmd", &args, options).await;
        if made.code != 0 || made.timed_out {
            let text = [made.stderr.trim(), made.stdout.trim(), made.error.as_str()].into_iter().find(|t| !t.is_empty()).unwrap_or("no output").to_owned();
            return Err(MemoryError::Runtime(format!("mklink failed: {text}")));
        }
        Ok(Self { link: Some(link) })
    }

    fn path(&self) -> Option<&Path> {
        self.link.as_deref()
    }

    async fn release(self, lane: DurabilityIo) {
        if let Some(link) = self.link {
            // Both removals are non-recursive: the runtime share is never touched. A failure of
            // either is logged and never replaces initdb's own result (`process.mjs:313-321`).
            if let Err(error) = fsio::remove_dir(lane, &link).await {
                mixdog_rt::memory_stderr!("[pg-process] initdb share junction cleanup failed: {error}");
            }
            if let Some(root) = link.parent()
                && let Err(error) = fsio::remove_dir(lane, root).await
            {
                mixdog_rt::memory_stderr!("[pg-process] initdb share junction cleanup failed: {error}");
            }
        }
    }
}

/// The `initdb` arguments. initdb flushes every file it writes (nine to fourteen seconds alone beside builds, two or three without),
/// and sixteen clusters started at once queue on the same disk for minutes; where this process's own flushes are elided (a test
/// run), initdb's, a child's, are too (`--no-sync`).
fn initdb_args(data_dir: &Path, share: Option<&Path>, syncs_elided: bool) -> Vec<String> {
    let mut args = vec!["-D".to_owned(), data_dir.to_string_lossy().into_owned()];
    if let Some(path) = share {
        args.extend(["-L".to_owned(), path.to_string_lossy().into_owned()]);
    }
    args.extend(["--auth-local=trust", "--no-locale", "-E", "UTF8", "-U", "postgres"].map(str::to_owned));
    if syncs_elided {
        args.push("--no-sync".to_owned());
    }
    args
}

/// The waits before the second, third and fourth removal attempts; every later one waits 200 ms (`renameWithRetrySync`'s schedule, without its
/// jitter).
const REMOVE_BACKOFF_MS: [u64; 3] = [25, 50, 100];
/// Removal attempts in all (`renameWithRetrySync`'s 24, about four seconds of waiting).
const REMOVE_ATTEMPTS: usize = 24;

/// Removes the directory `path` (and what it holds when `recursive`; a missing one is then no error), retried while Windows refuses it for a
/// moment: a scanner or an indexer holding it or a file in it, or a process of an `initdb` just ended still tearing down. Any other answer, and
/// the last refusal, is the removal's.
async fn remove_dir_with_retry(lane: DurabilityIo, path: &Path, recursive: bool) -> std::io::Result<()> {
    let mut attempt: usize = 0;
    loop {
        let removed = if recursive { fsio::remove_dir_all(lane, path).await } else { fsio::remove_dir(lane, path).await };
        match removed {
            Err(error) if attempt + 1 < REMOVE_ATTEMPTS && refused_for_now(&error) => {
                let wait = REMOVE_BACKOFF_MS.get(attempt).copied().unwrap_or(200);
                mixdog_rt::time::sleep(Duration::from_millis(wait)).await;
                attempt += 1;
            }
            removed => return removed,
        }
    }
}

/// A `data_dir` without `PG_VERSION` that holds something is renamed to `<data_dir>.broken-<unix seconds>` (never deleted) and the path is warned
/// about in the daemon log; an empty one is removed and a missing one is left. Node's `initdb` refuses such a directory for good; the core makes the cluster anew.
async fn quarantine_without_cluster(lane: DurabilityIo, data_dir: &Path) -> Result<()> {
    match remove_dir_with_retry(lane, data_dir, false).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => {
            let seconds = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| elapsed.as_secs());
            let mut name = data_dir.file_name().unwrap_or_default().to_owned();
            name.push(format!(".broken-{seconds}"));
            let aside = data_dir.with_file_name(name);
            fsio::rename(lane, data_dir, &aside)
                .await
                .map_err(|error| MemoryError::Runtime(format!("{} holds no cluster (no PG_VERSION) and cannot be moved aside: {error}", data_dir.display())))?;
            // The daemon log (the daemon's node_log sink), not `tracing`, which the default subscriber hides.
            mixdog_rt::node_console_warn!(
                "[pg-process] the memory database folder {} has no PG_VERSION; it was kept as {} and a new database is made",
                data_dir.display(),
                aside.display()
            );
            Ok(())
        }
    }
}

/// A Windows refusal that clears in moments: `ERROR_ACCESS_DENIED` (an entry pending deletion), `ERROR_SHARING_VIOLATION`, `ERROR_LOCK_VIOLATION`.
fn refused_for_now(error: &std::io::Error) -> bool {
    cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

impl std::fmt::Debug for PgCluster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgCluster").field("data_dir", &self.data_dir).field("port", &self.port).finish_non_exhaustive()
    }
}

/// The jobs of the servers this core started (Windows): kill-on-close, held while anything runs in them, so no PostgreSQL this core
/// started outlives it. A job is let go of once the server and every child it started have exited ([`release_stopped_servers`]); a
/// start still live or unresolved keeps its job.
#[cfg(windows)]
static OWNED_SERVERS: std::sync::Mutex<Vec<mixdog_exthost::Containment>> = std::sync::Mutex::new(Vec::new());

/// Lets go of the jobs whose processes have all exited: closing an empty job ends nothing.
fn release_stopped_servers() {
    #[cfg(windows)]
    OWNED_SERVERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(|job| !job.emptied());
}

/// `pg_ctl start`'s outcome while it is being waited for: it is not waited for to exit (Node
/// spawns it and polls readiness), so this only reports an exit that came before readiness.
type StartRun = tokio::task::JoinHandle<Result<()>>;

#[cfg(test)]
thread_local! {
    /// The process id of the `pg_ctl` this thread's last `spawn_start` made.
    static SPAWNED_START: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

/// Spawns `pg_ctl start` with piped output, never killed by its starter. The server ends with the core: a
/// quitting core stops it (`stop_for_quit`), and on Windows this child is created suspended and put in a kill-on-close job the core holds for its
/// life ([`OWNED_SERVERS`]) before it runs, so the postmaster `pg_ctl` starts through `cmd`, and every backend, are in that job and end when a core
/// that was killed lets go of it. PostgreSQL recovers from its log at the next start. The child is not given to the process manager, whose
/// job belongs to one call. Its stdout and stderr are drained as they come, and the run ends when the child has exited and both pipes have
/// closed: the postmaster inherits the pipe ends (pg_ctl starts it with handle inheritance on), so for a postmaster that started they stay open
/// for its life and only the readiness probe ends the wait; [`StartOutput::launching`] tells `pg_ctl`'s own exit. It runs in `profile`, which the
/// paths of its arguments are relative to.
fn spawn_start(runtime: &PgRuntime, profile: &Path, args: &[String]) -> Result<(StartRun, StartOutput)> {
    use tokio::io::AsyncReadExt as _;
    let mut command = tokio::process::Command::new(runtime.bin("pg_ctl"));
    command
        .args(args)
        .envs(runtime.env())
        .current_dir(profile)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(false);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000 | 0x0000_0004 | 0x0000_4000); // CREATE_NO_WINDOW, as Node's windowsHide; CREATE_SUSPENDED until it is in its job; BELOW_NORMAL_PRIORITY_CLASS, which the postmaster and every backend inherit (Node's memory process ran below normal and so did its PostgreSQL)
    #[cfg(unix)]
    {
        // SAFETY: only async-signal-safe operations run between fork and exec.
        unsafe {
            command.pre_exec(|| {
                libc::setpriority(libc::PRIO_PROCESS, 0, 10);
                // `pg_ctl` itself leads a session the warden ends with the core; the postmaster leaves it for one of its own.
                mixdog_spawn::warden::enter_session()
            });
        }
    }
    let mut child = command.spawn().map_err(|error| MemoryError::Runtime(format!("pg_ctl failed: {error}")))?;
    #[cfg(test)]
    SPAWNED_START.with(|pid| pid.set(child.id()));
    #[cfg(windows)]
    match mixdog_exthost::Containment::attach(&child) {
        Ok(job) => {
            release_stopped_servers();
            OWNED_SERVERS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(job);
        }
        Err(error) => {
            // A child left suspended would never start: it is ended, and the start fails with the reason.
            let _ = child.start_kill();
            return Err(MemoryError::Runtime(format!("pg_ctl failed: the server could not be bound to this core ({error})")));
        }
    }
    let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
    let output = StartOutput::default();
    let drain = |pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>, into: Arc<std::sync::Mutex<Vec<u8>>>| async move {
        let Some(mut pipe) = pipe else { return };
        let mut chunk = [0u8; 4096];
        while let Ok(read) = pipe.read(&mut chunk).await
            && read > 0
        {
            keep_tail(&mut into.lock().expect("output"), &chunk[..read]);
        }
    };
    let (stdout, stderr) = (
        stdout.map(|pipe| Box::new(pipe) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
        stderr.map(|pipe| Box::new(pipe) as Box<dyn tokio::io::AsyncRead + Unpin + Send>),
    );
    let captured = output.clone();
    let run = mixdog_rt::spawn("services.memory.pg-start", TaskClass::Work, async move {
        let exit = async {
            let status = child.wait().await;
            captured.exited.store(true, std::sync::atomic::Ordering::Release);
            status
        };
        let (status, (), ()) = tokio::join!(exit, drain(stdout, captured.stdout.clone()), drain(stderr, captured.stderr.clone()));
        let status = status.map_err(|error| MemoryError::Runtime(format!("pg_ctl failed: {error}")))?;
        if status.success() {
            return Ok(());
        }
        let text = captured.text().unwrap_or_else(|| format!("status {}", status.code().unwrap_or(-1)));
        Err(MemoryError::Runtime(format!("pg_ctl failed: {text}")))
    });
    Ok((run, output))
}

/// What `pg_ctl start` and the postmaster that inherits its pipes have written so far: the last [`OUTPUT_TAIL`] bytes of each stream. Node keeps all of
/// it (`process.mjs:401-406`); a start's output is a few lines, so its failure text is the same, and a chatty postmaster cannot grow this without bound.
#[derive(Clone, Default)]
struct StartOutput {
    stdout: Arc<std::sync::Mutex<Vec<u8>>>,
    stderr: Arc<std::sync::Mutex<Vec<u8>>>,
    /// `pg_ctl` itself has exited (the postmaster it started may still hold its pipes).
    exited: Arc<std::sync::atomic::AtomicBool>,
}

/// How much of each stream of `pg_ctl start` is kept.
const OUTPUT_TAIL: usize = 64 * 1024;

fn keep_tail(kept: &mut Vec<u8>, more: &[u8]) {
    kept.extend_from_slice(more);
    if kept.len() > OUTPUT_TAIL {
        kept.drain(..kept.len() - OUTPUT_TAIL);
    }
}

impl StartOutput {
    /// Node's `r.stderr || r.stdout`, then trimmed (`startPg`, `startFailure`, `process.mjs:459-467`): a stderr of only whitespace is chosen over stdout
    /// and trims to nothing. `None` when the chosen text is empty after the trim.
    fn text(&self) -> Option<String> {
        let read = |stream: &std::sync::Mutex<Vec<u8>>| system_text(&stream.lock().expect("output"));
        let stderr = read(&self.stderr);
        let chosen = if stderr.is_empty() { read(&self.stdout) } else { stderr };
        Some(chosen.trim().to_owned()).filter(|text| !text.is_empty())
    }

    /// Whether `pg_ctl` itself still runs: a start under way, which `pg_ctl` ends within its own wait.
    fn launching(&self) -> bool {
        !self.exited.load(std::sync::atomic::Ordering::Acquire)
    }
}

/// Why the spawn lock was not taken.
enum LockWait {
    /// Another starter held it for the whole wait (`ELOCKTIMEOUT`).
    Timeout(String),
    Failed(String),
}

/// `withFileLock(join(dataDir, 'pg-spawn.lock'), …, { timeoutMs: 30_000 })`: the same file and the same lock (the shared lock implementation of
/// `mixdog-statefile`, which a Node process takes by the same record), held until the returned guard is dropped.
async fn take_spawn_lock(lock_file: &Path, wait: Duration, cancel: &CancellationToken) -> std::result::Result<mixdog_statefile::LockHold, LockWait> {
    let (acquired, outcome) = tokio::sync::oneshot::channel();
    let opts = mixdog_statefile::LockOpts { timeout: Some(wait), ..Default::default() };
    let hold = mixdog_statefile::hold_lock(lock_file, &opts, move |outcome| {
        let _ = acquired.send(outcome);
    });
    let outcome = tokio::select! {
        outcome = outcome => outcome,
        () = cancel.cancelled() => return Err(LockWait::Failed(CANCELLED_START.to_owned())),
    };
    match outcome {
        Ok(Ok(())) => Ok(hold),
        Ok(Err(error)) if error.code() == Some("ELOCKTIMEOUT") => Err(LockWait::Timeout(error.to_string())),
        Ok(Err(error)) => Err(LockWait::Failed(error.to_string())),
        Err(_) => Err(LockWait::Failed("the spawn lock holder ended".to_owned())),
    }
}

/// The port of the postmaster `data_dir` records, when a session proves it serves `data_dir`.
async fn attachable(lane: DurabilityIo, data_dir: &Path, start: &Start) -> Option<u16> {
    let port = read_postmaster_port(lane, data_dir).await?;
    start.probe(port, data_dir, lane).await.ok().map(|()| port)
}

/// Where following the spawn lock ends: this start holds it, or a postmaster another starter began answers on this port.
enum SpawnTurn {
    Held(mixdog_statefile::LockHold),
    Attach(u16),
}

/// While another starter holds the spawn lock (its `initdb`, its postmaster's start or recovery, however long that takes), this start follows
/// it without starting anything: the step its postmaster is at is this opening's, and this start attaches once that postmaster answers, or
/// goes on once the lock comes free.
async fn follow_spawn_lock(
    lane: DurabilityIo,
    profile: &Path,
    data_dir: &Path,
    start: &Start,
    cancel: &CancellationToken,
    launch: &(dyn Launch + Send + Sync),
) -> Result<SpawnTurn> {
    let lock_file = profile.join("pg-spawn.lock");
    let mut following = false;
    loop {
        let record = read_postmaster(lane, data_dir).await;
        if matches!(record.writer(data_dir), Writer::Alive(_)) {
            launch.phase(postmaster_phase(lane, data_dir, &record).await);
        }
        match take_spawn_lock(&lock_file, start.lock_wait(), cancel).await {
            Ok(hold) => return Ok(SpawnTurn::Held(hold)),
            Err(LockWait::Timeout(holder)) => {
                if let Some(port) = attachable(lane, data_dir, start).await {
                    return Ok(SpawnTurn::Attach(port));
                }
                if !following {
                    following = true;
                    mixdog_rt::memory_stderr!("[supervisor-pg] another start holds the spawn lock ({holder}); following it");
                }
            }
            Err(LockWait::Failed(message)) => return Err(MemoryError::Runtime(message)),
        }
    }
}

/// What a cluster is besides its port, which a start holds until a postmaster answers on one.
struct ClusterParts {
    runtime: PgRuntime,
    data_dir: PathBuf,
    lane: DurabilityIo,
    processes: Processes,
}

impl ClusterParts {
    fn on(self, port: u16) -> PgCluster {
        PgCluster { runtime: self.runtime, data_dir: self.data_dir, port, lane: self.lane, processes: self.processes }
    }
}

/// One `pg_ctl start` on `port`, and where its lines begin in the server log.
struct Attempt {
    port: u16,
    /// The port was picked here, not assigned by a replay.
    retryable: bool,
    /// The port lies in the preferred span from the attempt's first candidate on.
    in_span: bool,
    logged_before: usize,
    run: StartRun,
    output: StartOutput,
}

/// How a wait for an attempt's postmaster ends: the cluster, or its parts handed back for an attempt on the next port.
enum AttemptEnd {
    Up(PgCluster),
    Retry(ClusterParts),
}

/// Waits for the postmaster `attempt` started to accept a session.
async fn await_postmaster(
    parts: ClusterParts,
    attempt: Attempt,
    log: &Path,
    start: &Start,
    launch: &(dyn Launch + Send + Sync),
    cancel: &CancellationToken,
) -> Result<AttemptEnd> {
    let Attempt { port, retryable, in_span, logged_before, run, output } = attempt;
    let lane = parts.lane;
    let mut started: Option<StartRun> = Some(run);
    let deadline = tokio::time::Instant::now() + START_DEADLINE;
    let mut early: Option<MemoryError> = None;
    let mut waited = false;
    let mut cancelled = false;
    loop {
        if started.as_ref().is_some_and(tokio::task::JoinHandle::is_finished)
            && let Some(done) = started.take()
        {
            match done.await {
                Ok(Err(error)) => early = Some(error),
                Ok(Ok(_)) => {}
                Err(error) => early = Some(MemoryError::Runtime(format!("pg_ctl start: {error}"))),
            }
        }
        // `pg_ctl` stops waiting after its own 60 s without stopping the server, and a server in crash recovery refuses sessions until its
        // redo ends: a live postmaster that has not come up by its own word (its file says `starting`, or has no word yet) is waited for
        // past both. Its file is read before the probe, so each question is the last step before the poll's sleep.
        let record = read_postmaster(lane, &parts.data_dir).await;
        let alive = matches!(record.writer(&parts.data_dir), Writer::Alive(_));
        let opening = alive && record.opening();
        if alive {
            launch.phase(postmaster_phase(lane, &parts.data_dir, &record).await);
        }
        // A stop hands the postmaster to the stop's record once its file names it alive (a file a dead one left is not its), and the stop
        // signals it from there; until then it is waited for, as no stop could reach it.
        if cancelled && alive {
            let _handed = launch.established(parts.on(port));
            return Err(MemoryError::Runtime(CANCELLED_START.to_owned()));
        }
        let refused = match start.probe(port, &parts.data_dir, lane).await {
            Ok(()) => {
                let cluster = launch.established(parts.on(port));
                #[cfg(unix)]
                tie_postmaster(lane, &cluster.data_dir).await;
                return Ok(AttemptEnd::Up(cluster));
            }
            Err(why) => why,
        };
        if let Some(error) = early.as_ref().filter(|_| !opening) {
            let logged = fsio::read(lane, log).await.unwrap_or_default();
            let written = logged.get(logged_before..).unwrap_or_default();
            // With no postmaster of this directory alive, a port another process holds is the attempt's failure, in whatever language the
            // server logged it.
            if retryable && !alive && matches!(probe_port(port).await, PortProbe::Unavailable(_)) && in_span {
                return Ok(AttemptEnd::Retry(parts));
            }
            // A postmaster another starter began beside this one (one that took no spawn lock) holds the directory: it is followed.
            if let Some(winner) = settle_leftover_postmaster(lane, &parts.data_dir, start, launch, cancel).await? {
                return Ok(AttemptEnd::Up(launch.established(parts.on(winner))));
            }
            let detail = start_failure_detail(&error.message(), &refused, written);
            return Err(MemoryError::Runtime(format!("pg_ctl start failed: {detail}")));
        }
        let past = tokio::time::Instant::now() >= deadline;
        // Nor is a start given up on while `pg_ctl` still runs: its postmaster may not have written its file yet.
        if past && !opening && !output.launching() {
            let logged = fsio::read(lane, log).await.unwrap_or_default();
            let said = format!("no session was accepted within {} s\n{}", START_DEADLINE.as_secs(), output.text().unwrap_or_default());
            let detail = start_failure_detail(&said, &refused, logged.get(logged_before..).unwrap_or_default());
            return Err(parts.on(port).abandon(MemoryError::Runtime(format!("pg_ctl start failed: {detail}"))).await);
        }
        if past && !waited {
            waited = true;
            mixdog_rt::memory_stderr!("[supervisor-pg] postmaster still starting after {} s — awaiting it", START_DEADLINE.as_secs());
        }
        tokio::select! {
            () = cancel.cancelled(), if !cancelled => cancelled = true,
            () = mixdog_rt::time::sleep(READY_POLL) => {}
        }
    }
}

/// Text PostgreSQL's programs wrote (the server log, what `pg_ctl` printed), decoded in the encoding they wrote it in: on Windows the system
/// code page, in which PostgreSQL holds and writes the paths it names; elsewhere a path's own bytes, UTF-8 by the system's convention.
#[cfg(windows)]
fn system_text(bytes: &[u8]) -> String {
    use windows_sys::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
    let bytes = &bytes[..bytes.len().min(i32::MAX as usize)];
    let len = bytes.len() as i32;
    if len == 0 {
        return String::new();
    }
    // SAFETY: a size query over `bytes`, whose length is `len`.
    let units = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, std::ptr::null_mut(), 0) };
    let mut wide = vec![0u16; usize::try_from(units).unwrap_or(0)];
    // SAFETY: `wide` holds `units` units.
    let written = unsafe { MultiByteToWideChar(CP_ACP, 0, bytes.as_ptr(), len, wide.as_mut_ptr(), units) };
    String::from_utf16_lossy(&wide[..usize::try_from(written).unwrap_or(0)])
}

#[cfg(unix)]
fn system_text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The line prefix the core's conf sets (`log_line_prefix = '%t [%p]: '`): the time stamp without milliseconds as PostgreSQL formats it
/// (`%Y-%m-%d %H:%M:%S %Z`, the zone by its abbreviation), then the process id in brackets.
static LOG_LINE_PREFIX: std::sync::LazyLock<regex::Regex> =
    std::sync::LazyLock::new(|| regex::Regex::new(r"^[0-9]{4}-[0-9]{2}-[0-9]{2} [0-9]{2}:[0-9]{2}:[0-9]{2} \S+ \[[0-9]+\]: ").expect("the prefix's pattern"));

/// What a start's attempt wrote to the server log, decoded as it was written ([`system_text`]), each message once in its order and without the
/// line prefix the core's conf sets ([`LOG_LINE_PREFIX`]; a line without it, a message's continuation or another conf's prefix, is kept whole):
/// a postmaster that is not ready answers every probe of the start with the same refusal, which the log repeats, and the cause is a message of
/// its own. No word of a message is read, so its language does not matter.
fn attempt_log(written: &[u8]) -> String {
    let text = system_text(written);
    let mut seen = std::collections::HashSet::new();
    text.lines()
        .map(|line| {
            let line = line.trim_end();
            LOG_LINE_PREFIX.find(line).map_or(line, |prefix| &line[prefix.end()..])
        })
        .filter(|message| !message.is_empty() && seen.insert((*message).to_owned()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A start failure's text: what `pg_ctl` said, the session refusal the start saw last, and what this attempt wrote to the server log
/// ([`attempt_log`]; what earlier starts wrote there is theirs).
fn start_failure_detail(said: &str, refused: &str, written: &[u8]) -> String {
    let log = attempt_log(written);
    [said.trim().to_owned(), format!("last session refusal: {refused}"), if log.is_empty() { String::new() } else { format!("postgres log:\n{log}") }]
        .into_iter()
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// What follows a path when only the user can change it: the remedies the memory pane names too.
const MOVE_THE_FOLDER: &str = "Rename the folder, or set MIXDOG_DATA_DIR to a folder elsewhere (Mixdog then starts with empty memory; your memories stay in the old folder), then restart Mixdog.";

/// The shell PostgreSQL's tools start its server through.
const SHELL: &str = if cfg!(windows) { "cmd.exe" } else { "/bin/sh" };

/// Why PostgreSQL cannot be handed `path` intact, as the user is told it (what in the path cannot be carried, why, and what to do), or `None`
/// when every tool gets it as it is. Paths reach PostgreSQL's tools with no shell in between, as arguments, values and working directories,
/// except `runtime`, the runtime's own directory: `initdb` and `pg_ctl start` find the server beside themselves and run it through the system's
/// shell with that path in the command (`"<bin>/postgres" …`, REL_16_4 `initdb.c`, `pg_ctl.c`), which no option of theirs avoids. What is
/// refused: a name Mixdog's process manager cannot carry (it carries paths as text), a line break in the data folder (PostgreSQL keeps that
/// folder as one line of `postmaster.pid`), on Windows a character the system code page lacks (PostgreSQL takes its paths as narrow strings),
/// and what the shell rewrites in the runtime's path.
fn unusable_path(path: &Path, runtime: bool) -> Option<String> {
    let Some(text) = path.to_str() else {
        return Some(format!(
            "Memory's database (PostgreSQL) can't use the folder {} because its name isn't valid Unicode, and Mixdog hands PostgreSQL's tools their paths as text. {MOVE_THE_FOLDER}",
            path.display()
        ));
    };
    if !runtime && text.contains('\n') {
        return Some(format!(
            "Memory's database (PostgreSQL) can't use the folder {text} because it contains a line break, and PostgreSQL keeps its data folder on one line of postmaster.pid. {MOVE_THE_FOLDER}"
        ));
    }
    #[cfg(windows)]
    {
        let (code_page, missing) = outside_code_page(text);
        if !missing.is_empty() {
            return Some(format!(
                "Memory's database (PostgreSQL) can't use the folder {text}: the Windows system code page ({code_page}) doesn't support {missing}. {MOVE_THE_FOLDER}"
            ));
        }
    }
    if runtime && let Some(rewritten) = shell_rewrites(text) {
        return Some(format!(
            "Memory's database (PostgreSQL) can't use the folder {text}: PostgreSQL starts its server through {SHELL} with this folder in the command, and {SHELL} rewrites {rewritten} in it. {MOVE_THE_FOLDER}"
        ));
    }
    None
}

/// What `/bin/sh` does not keep as written in `text` inside the double quotes PostgreSQL puts it in: `$` opens an expansion, `` ` `` a command,
/// `"` ends the quotes, and `\` before one of those, before itself or before a line break escapes it (POSIX Shell Command Language,
/// Double-Quotes); every other character stands for itself.
#[cfg(unix)]
fn shell_rewrites(text: &str) -> Option<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut rewritten: Vec<&str> = Vec::new();
    for (at, c) in chars.iter().copied().enumerate() {
        let named = match c {
            '$' => "$",
            '`' => "`",
            '"' => "\"",
            '\\' if chars.get(at + 1).copied().is_some_and(|next| matches!(next, '$' | '`' | '"' | '\\' | '\n')) => "\\",
            _ => continue,
        };
        if !rewritten.contains(&named) {
            rewritten.push(named);
        }
    }
    (!rewritten.is_empty()).then(|| rewritten.join(", "))
}

/// What `cmd.exe` does not keep as written in `text` inside the double quotes PostgreSQL puts it in: text between two `%` is replaced by the
/// variable of that name whenever one is defined when the command runs (one of the environment's, or one of `cmd.exe`'s own such as `%CD%`), so
/// a path with two `%` is not carried as it is; with delayed expansion on, which the registry may set for every `cmd.exe` (`cmd /?`), every `!`
/// is rewritten too. Inside the quotes every other character stands for itself.
#[cfg(windows)]
fn shell_rewrites(text: &str) -> Option<String> {
    let mut rewritten = Vec::new();
    if text.matches('%').count() >= 2 {
        rewritten.push("%…%");
    }
    if text.contains('!') && delayed_expansion() {
        rewritten.push("!");
    }
    (!rewritten.is_empty()).then(|| rewritten.join(", "))
}

/// Whether `cmd.exe` expands `!…!` without `/V`: the `DelayedExpansion` value under `Software\Microsoft\Command Processor`, the user's taking
/// precedence over the machine's (`cmd /?`).
#[cfg(windows)]
fn delayed_expansion() -> bool {
    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegGetValueW(key: isize, subkey: *const u16, value: *const u16, flags: u32, kind: *mut u32, data: *mut std::ffi::c_void, size: *mut u32) -> u32;
    }
    // The predefined keys are sign-extended handles; `RRF_RT_REG_DWORD` asks for a DWORD.
    const HKEY_CURRENT_USER: isize = 0x8000_0001_u32 as i32 as isize;
    const HKEY_LOCAL_MACHINE: isize = 0x8000_0002_u32 as i32 as isize;
    const RRF_RT_REG_DWORD: u32 = 0x10;
    let subkey: Vec<u16> = "Software\\Microsoft\\Command Processor\0".encode_utf16().collect();
    let value: Vec<u16> = "DelayedExpansion\0".encode_utf16().collect();
    let read = |key: isize| {
        let (mut data, mut size) = (0u32, 4u32);
        // SAFETY: both names are NUL-terminated, and `data` holds the `size` bytes the call may write.
        let status = unsafe { RegGetValueW(key, subkey.as_ptr(), value.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&raw mut data).cast(), &mut size) };
        (status == 0).then_some(data != 0)
    };
    read(HKEY_CURRENT_USER).or_else(|| read(HKEY_LOCAL_MACHINE)).unwrap_or(false)
}

/// The characters of `text` the system code page has none for (each once, in order), and that code page. A code page of UTF-8 has every one.
#[cfg(windows)]
fn outside_code_page(text: &str) -> (u32, String) {
    use windows_sys::Win32::Globalization::{CP_UTF8, GetACP, WC_NO_BEST_FIT_CHARS, WideCharToMultiByte};
    // SAFETY: a plain query.
    let code_page = unsafe { GetACP() };
    let mut missing = String::new();
    if code_page == CP_UTF8 {
        return (code_page, missing);
    }
    for c in text.chars() {
        let mut units = [0u16; 2];
        let units = c.encode_utf16(&mut units);
        let (mut bytes, mut defaulted) = ([0u8; 8], 0);
        // SAFETY: `units` and `bytes` are this function's own, with their lengths; `defaulted` is an out-parameter.
        let written = unsafe {
            WideCharToMultiByte(
                code_page,
                WC_NO_BEST_FIT_CHARS,
                units.as_ptr(),
                units.len() as i32,
                bytes.as_mut_ptr(),
                bytes.len() as i32,
                std::ptr::null(),
                &mut defaulted,
            )
        };
        if (written == 0 || defaulted != 0) && !missing.contains(c) {
            if !missing.is_empty() {
                missing.push(' ');
            }
            missing.push(c);
        }
    }
    (code_page, missing)
}

/// [`unusable_path`] of the profile and of the runtime, which hold every path the core hands PostgreSQL's tools: the cluster and its staging copy,
/// the server log, the binaries (the share directory reaches `initdb` through a junction of its own).
fn usable_paths(runtime: &PgRuntime, profile: &Path) -> Result<()> {
    match unusable_path(profile, false).or_else(|| unusable_path(&runtime.dir, true)) {
        Some(why) => Err(MemoryError::UnsupportedPath(why)),
        None => Ok(()),
    }
}

/// What a cluster start reports to its owner, synchronously at the point each fact becomes true: `admit` is the last check before `pg_ctl start` is
/// spawned (no await between them), and `established` runs in the poll that attached to a postmaster or saw a started one ready, before `ensure`
/// returns, with no await between the fact and the call; a start a stop ended hands the postmaster it spawned over the same way once its pid file
/// names it, so the stop reaches it. A plain `Fn() -> bool` admits and records nothing (tests).
pub(crate) trait Launch {
    fn admit(&self) -> bool;
    fn established(&self, cluster: PgCluster) -> PgCluster;
    /// The step the start has reached, for the uses waiting on it.
    fn phase(&self, _phase: OpeningPhase) {}
}

impl<F: Fn() -> bool> Launch for F {
    fn admit(&self) -> bool {
        self()
    }

    fn established(&self, cluster: PgCluster) -> PgCluster {
        cluster
    }
}

impl PgCluster {
    /// Attaches to or starts the cluster of the profile data directory `profile`: the cluster is `<profile>/pgdata`, the
    /// spawn lock `<profile>/pg-spawn.lock` and the server log `<profile>/pg.log`, both outside the cluster (an
    /// `initdb` refuses a directory that holds anything, and a postmaster in crash recovery fsyncs every file of its directory). The prelock reuse of a
    /// postmaster that serves the directory, then the spawn lock around the reuse again, the leftover postmaster, `initdb` and the start. A starter that
    /// holds the lock is followed for as long as it holds it. `cancel` ends an `initdb` in progress (it has no time limit) and a wait for another
    /// starter's lock or postmaster; a start is never begun once it is cancelled or `admit` refuses it, and one that was begun is handed to the caller's
    /// record once its postmaster has written its pid file (so the caller's stop reaches it), or ends when it has failed.
    #[allow(clippy::too_many_arguments, reason = "Keep the cluster lifecycle boundary explicit, including admission, cancellation and process ownership")]
    pub(crate) async fn ensure(
        runtime: PgRuntime,
        profile: &Path,
        preferred_port: u16,
        lane: DurabilityIo,
        processes: Processes,
        cancel: &CancellationToken,
        start: &Start,
        launch: &(dyn Launch + Send + Sync),
    ) -> Result<Self> {
        Self::ensure_inner(runtime, profile, preferred_port, lane, processes, cancel, start, launch, cfg!(target_os = "linux"), cfg!(target_os = "macos")).await
    }

    #[allow(clippy::too_many_arguments, reason = "Keep the cluster lifecycle boundary explicit, including admission, cancellation and process ownership")]
    async fn ensure_inner(
        runtime: PgRuntime,
        profile: &Path,
        preferred_port: u16,
        lane: DurabilityIo,
        processes: Processes,
        cancel: &CancellationToken,
        start: &Start,
        launch: &(dyn Launch + Send + Sync),
        linux: bool,
        macos: bool,
    ) -> Result<Self> {
        let data_dir = profile.join(DATA_DIR);
        let log = profile.join(SERVER_LOG);
        // Every path handed to PostgreSQL's tools below is one of the profile's or the runtime's: once both are usable, each one reaches them intact.
        usable_paths(&runtime, profile)?;
        // `pgdata` itself is made only by `init`, whole.
        fsio::create_dir_all(lane, profile).await?;
        let reconciled = ensure_conf(lane, &data_dir, linux).await;
        if let Some(port) = attachable(lane, &data_dir, start).await {
            log_unreconciled(&reconciled);
            // A test's hold of this poll between the attach and its record (a thread preempted there), which no revocation can cut.
            #[cfg(test)]
            crate::memory::lifecycle::fences::hold("pg-attached");
            return Ok(launch.established(Self { runtime, data_dir, port, lane, processes }));
        }
        let _spawn_lock = match follow_spawn_lock(lane, profile, &data_dir, start, cancel, launch).await? {
            SpawnTurn::Held(hold) => hold,
            SpawnTurn::Attach(port) => {
                log_unreconciled(&reconciled);
                return Ok(launch.established(Self { runtime, data_dir, port, lane, processes }));
            }
        };
        if let Some(port) = attachable(lane, &data_dir, start).await {
            log_unreconciled(&reconciled);
            return Ok(launch.established(Self { runtime, data_dir, port, lane, processes }));
        }
        if let Some(port) = settle_leftover_postmaster(lane, &data_dir, start, launch, cancel).await? {
            log_unreconciled(&reconciled);
            return Ok(launch.established(Self { runtime, data_dir, port, lane, processes }));
        }
        reconciled?;
        rotate_log_if_needed(lane, &log).await;
        if !fsio::exists(lane, &data_dir.join("PG_VERSION")).await? {
            launch.phase(OpeningPhase::Creating);
            Self::init(lane, &processes, &runtime, &data_dir, cancel, linux).await?;
        }
        write_spotlight_opt_out(lane, &data_dir, macos).await;
        launch.phase(OpeningPhase::Starting);
        // A port that was free when `free_port` looked can be taken by another process before the postmaster binds it (another
        // cluster starting on this machine): the start then fails while that process holds the port, and goes on from the next free port. The
        // held port is the evidence, not the failure's text, and it does not prove the bind failed: an attempt that failed for another cause on a
        // port another program took meanwhile is tried again on the next free port, and the first attempt whose port is free afterwards ends the
        // start with its own failure. A fallback port outside the preferred span is not retried: if another process takes it before the postmaster
        // binds, the start fails with `pg_ctl`'s error and the next start picks again.
        let mut parts = ClusterParts { runtime, data_dir, lane, processes };
        let mut from = preferred_port;
        loop {
            let assigned = assigned_port();
            let port = match assigned {
                Some(port) => port,
                None => free_port(from).await?,
            };
            // The server log is read as bytes: the paths PostgreSQL writes into it are in the system code page.
            let logged_before = fsio::read(lane, &log).await.map_or(0, |bytes| bytes.len());
            #[cfg(test)]
            if let Some(gate) = &start.before_spawn {
                gate(port).await;
            }
            // The last check before the postmaster starts, in the same poll as the spawn (no await between them): `admit` refuses once the owner's stop
            // began, and records an admitted start as handed to the OS before it is spawned.
            if cancel.is_cancelled() || !launch.admit() {
                return Err(MemoryError::Runtime(CANCELLED_START.to_owned()));
            }
            // `pg_ctl` puts the data directory and the log in the command it hands the system's shell: both are named relative to the profile, its
            // working directory, so that command holds these fixed names however the profile's path is spelled.
            let args: Vec<String> =
                ["start", "-D", DATA_DIR, "-l", SERVER_LOG, "-o"].map(str::to_owned).into_iter().chain([format!("-p {port} -h 127.0.0.1")]).collect();
            let (run, output) =
                spawn_start(&parts.runtime, profile, &args).map_err(|error| MemoryError::Runtime(format!("pg_ctl start failed: {}", error.message())))?;
            #[cfg(test)]
            crate::memory::lifecycle::fences::pass("pg-launched").await;
            let attempt = Attempt {
                port,
                // A port the replay assigned is the only one it may take: its bind failure is the start's.
                retryable: assigned.is_none(),
                in_span: port >= from && port < preferred_port.saturating_add(PORT_SPAN),
                logged_before,
                run,
                output,
            };
            match await_postmaster(parts, attempt, &log, start, launch, cancel).await? {
                AttemptEnd::Up(cluster) => return Ok(cluster),
                AttemptEnd::Retry(back) => {
                    parts = back;
                    from = port + 1;
                }
            }
        }
    }

    /// A start this process began and gives up on: the postmaster it spawned may still come up, so it is stopped before the error leaves (nothing owns it afterwards).
    async fn abandon(self, error: MemoryError) -> MemoryError {
        if let Err(stop) = self.stop(Duration::from_secs(STOP_TIMEOUT_SECONDS)).await {
            tracing::warn!(error = %stop.message(), "[pg-process] stopping the postmaster of an abandoned start");
        }
        error
    }

    /// `initdb`, then the configuration appended. The cancel and the core's kill-on-close job end an `initdb` in progress, and a `pgdata` it left
    /// half made (`PG_VERSION`, no `postgres` database) would be taken for a cluster by every later start.
    /// So the cluster is made in `pgdata.init` and becomes `pgdata` in one rename once both steps are done: an init that is ended leaves no `pgdata`,
    /// and the next start makes the cluster again.
    async fn init(lane: DurabilityIo, processes: &Processes, runtime: &PgRuntime, data_dir: &Path, cancel: &CancellationToken, linux: bool) -> Result<()> {
        let staging = data_dir.with_extension("init");
        // `data_dir` holds no cluster here (no `PG_VERSION`): an empty one, which earlier builds made before `initdb`, is removed, and one that holds
        // anything is renamed aside (kept, never deleted) and told to the user, where Node's `initdb` refuses it for good (a deliberate difference).
        // What an ended init left in `staging` is never a cluster, and is removed whole, a `postmaster.pid` its bootstrap backend wrote included:
        // what a pid file proves of its writer is asked of the published cluster's only.
        quarantine_without_cluster(lane, data_dir).await?;
        remove_dir_with_retry(lane, &staging, true).await?;
        let share = ShareDir::prepare(lane, processes, runtime).await?;
        let args = initdb_args(&staging, share.path(), mixdog_fsio::elide::syncs_elided());
        // No time limit, as in Node (`runChild` without `timeoutMs`); the cancel ends it.
        let result = runtime.run(processes, "initdb", &args, Duration::ZERO, Some(cancel)).await;
        share.release(lane).await;
        result?;
        let conf = staging.join("postgresql.conf");
        let mut text = fsio::read_to_string(lane, &conf).await?;
        text.push_str(&fresh_cluster_conf_append(linux));
        fsio::write(lane, &conf, text.into_bytes()).await?;
        // Retried while Windows still holds a file of the new tree (a scanner, an indexer).
        let target = data_dir.to_owned();
        let renamed = lane
            .submit_wait(&CancellationToken::new(), move |proof| mixdog_statefile::rename_with_retry(proof, &staging, &target))
            .await
            .map_err(std::io::Error::other)?;
        renamed.await.map_err(std::io::Error::other)??;
        Ok(())
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    #[cfg(test)]
    pub(crate) fn runtime(&self) -> &PgRuntime {
        &self.runtime
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The cluster as every connection to it must prove it serves ([`db::Served`]).
    pub(crate) fn served(&self) -> db::Served {
        db::Served { port: self.port, data_dir: self.data_dir.clone(), lane: self.lane }
    }

    /// The cluster of `<profile>/pgdata` on `port` as a start would hand it over, without starting anything.
    #[cfg(test)]
    pub(crate) fn over(runtime: PgRuntime, profile: &Path, port: u16, lane: DurabilityIo, processes: Processes) -> Self {
        Self { runtime, data_dir: profile.join(DATA_DIR), port, lane, processes }
    }

    /// `stopPg`: bounded fast shutdown, open transactions roll back and clients disconnect.
    /// `pg_ctl -t` is `timeout` in whole seconds (rounded up, at least one); the child is
    /// ended one second after that.
    pub async fn stop(&self, timeout: Duration) -> Result<()> {
        let seconds = timeout.as_millis().div_ceil(1000).max(1) as u64;
        let args: Vec<String> = ["stop", "-m", "fast", "-w", "-t"]
            .into_iter()
            .map(str::to_owned)
            .chain([seconds.to_string(), "-D".to_owned(), self.data_dir.to_string_lossy().into_owned()])
            .collect();
        match self.runtime.run(&self.processes, "pg_ctl", &args, Duration::from_secs(seconds + 1), None).await {
            Ok(_) => Ok(()),
            // No postmaster.pid means nothing was running.
            Err(_) if read_postmaster_port(self.lane, &self.data_dir).await.is_none() => Ok(()),
            Err(error) => Err(error),
        }
    }
}

/// What the memory stop did with PostgreSQL. A dispatch is a delivered signal, never an observed exit: whether the postmaster exited is a separate
/// observation ([`await_exit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopDispatch {
    /// A fast-shutdown request was delivered to the postmaster `pid`.
    Dispatched { pid: u32 },
    /// No postmaster was running for the data directory.
    AlreadyAbsent,
    /// A secondary process: the cluster belongs to the primary, which stops it.
    SecondaryNotOwned,
    /// Nothing was opened and no start was handed to the OS.
    NothingOpened,
    /// A start was handed to the OS before the stop and no postmaster of it could be reached yet (no pid file): it cannot be recalled. On Windows it
    /// runs in the core's kill-on-close job ([`OWNED_SERVERS`]) and ends with the core; on Unix the next launch reconciles it
    /// (`settle_leftover_postmaster`).
    ExternalStartUnresolved,
    /// The delivery failed.
    Failed(String),
}

/// The whole dispatch's bound: the target (from the record, else one read of `postmaster.pid`), the proof of its writer and the delivery. On
/// Windows the delivery is `pg_ctl stop -W`, which only sends the signal (`pgkill` over the postmaster's signal pipe) and exits.
const DISPATCH_LIMIT: Duration = Duration::from_secs(3);

/// Replaces the next read of `postmaster.pid` of a dispatch (a stalled lane, a failing read).
#[cfg(test)]
pub(crate) static PID_READ: std::sync::Mutex<Option<futures::future::BoxFuture<'static, std::io::Result<Writer>>>> = std::sync::Mutex::new(None);

/// What `postmaster.pid` says of its writer: [`Writer::None`] only when there is no pid file (or it holds no line yet); any other failure is an
/// error, never absence.
pub(crate) async fn read_writer_checked(lane: DurabilityIo, data_dir: &Path) -> std::io::Result<Writer> {
    #[cfg(test)]
    {
        let replaced = PID_READ.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        if let Some(read) = replaced {
            return read.await;
        }
    }
    match read_pid_file(lane, data_dir).await {
        Ok(text) => checked_writer(&text, data_dir),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Writer::None),
        Err(error) => Err(error),
    }
}

/// The postmaster `data_dir`'s `postmaster.pid` names when it is the file's proven writer: the opening records it once its cluster is attached or
/// started, so the stop proves it again without a file read.
pub(crate) async fn recorded_postmaster(lane: DurabilityIo, data_dir: &Path) -> std::io::Result<Option<Postmaster>> {
    Ok(match read_writer_checked(lane, data_dir).await? {
        Writer::Alive(postmaster) => Some(postmaster),
        Writer::None | Writer::Gone(_) | Writer::Unproven(_) => None,
    })
}

/// The pid line of `data_dir`'s `postmaster.pid`.
#[cfg(test)]
pub(crate) async fn recorded_pid(lane: DurabilityIo, data_dir: &Path) -> std::io::Result<Option<u32>> {
    Ok(read_postmaster(lane, data_dir).await.pid)
}

/// The pid a stop may signal for `writer`, or the outcome that ends the stop: a writer proven gone is absent, one that cannot be proven is never
/// signalled, and `missing` is the outcome when the file names none.
fn signalled(writer: Writer, missing: StopDispatch) -> std::result::Result<u32, StopDispatch> {
    match writer {
        Writer::Alive(postmaster) => Ok(postmaster.pid),
        Writer::None => Err(missing),
        Writer::Gone(_) => Err(StopDispatch::AlreadyAbsent),
        Writer::Unproven(pid) => {
            Err(StopDispatch::Failed(format!("the start of PID {pid} cannot be read, so it cannot be told from another process: it was not signalled")))
        }
    }
}

/// Delivers PostgreSQL's fast-shutdown request (`SIGINT`) to the postmaster of `data_dir` and returns without waiting for it to exit: one bounded
/// step ([`DISPATCH_LIMIT`]) that always ends in an outcome. `known` is the postmaster the stop's record holds, proven again here; without one the
/// pid file is read and its writer proven, and `missing` is the outcome when it names none. A failed read is `Failed`, never absence. Unix signals
/// the pid directly; Windows has no signals, so `pg_ctl stop -m fast -W` (no wait) delivers it.
pub(crate) async fn dispatch_fast_stop(
    runtime: &PgRuntime,
    processes: &Processes,
    lane: DurabilityIo,
    data_dir: &Path,
    known: Option<Postmaster>,
    missing: StopDispatch,
) -> StopDispatch {
    let delivery = deliver_fast_stop(runtime, processes, lane, data_dir, known, missing);
    match mixdog_rt::time::timeout(DISPATCH_LIMIT, delivery).await {
        Ok(outcome) => outcome,
        Err(_) => StopDispatch::Failed(format!("the stop's dispatch did not end within {} s", DISPATCH_LIMIT.as_secs())),
    }
}

#[cfg_attr(unix, allow(unused_variables, reason = "the runtime delivers the signal on Windows only"))]
async fn deliver_fast_stop(
    runtime: &PgRuntime,
    processes: &Processes,
    lane: DurabilityIo,
    data_dir: &Path,
    known: Option<Postmaster>,
    missing: StopDispatch,
) -> StopDispatch {
    let writer = match known {
        Some(postmaster) => postmaster.now(data_dir),
        None => match read_writer_checked(lane, data_dir).await {
            Ok(writer) => writer,
            Err(error) => return StopDispatch::Failed(format!("reading postmaster.pid failed: {error}")),
        },
    };
    let pid = match signalled(writer, missing) {
        Ok(pid) => pid,
        Err(outcome) => return outcome,
    };
    #[cfg(unix)]
    {
        signal_fast_stop(pid)
    }
    #[cfg(windows)]
    {
        let args: Vec<String> = ["stop", "-m", "fast", "-W", "-D"].into_iter().map(str::to_owned).chain([data_dir.to_string_lossy().into_owned()]).collect();
        match runtime.run(processes, "pg_ctl", &args, DISPATCH_LIMIT, None).await {
            Ok(_) => StopDispatch::Dispatched { pid },
            Err(_) if !mixdog_statefile::process_exists(pid) => StopDispatch::AlreadyAbsent,
            Err(error) => StopDispatch::Failed(error.message()),
        }
    }
}

/// PostgreSQL's fast-shutdown request (`SIGINT`) to `pid`.
#[cfg(unix)]
fn signal_fast_stop(pid: u32) -> StopDispatch {
    // SAFETY: a signal to the proven writer of the data directory's pid file.
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGINT) } == 0 {
        return StopDispatch::Dispatched { pid };
    }
    let error = std::io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return StopDispatch::AlreadyAbsent;
    }
    StopDispatch::Failed(error.to_string())
}

/// What the stop must reach: nothing, a start handed to the OS whose cluster is not known ready, or a cluster attached to or started (its postmaster
/// once known).
#[derive(Clone, Default)]
pub(crate) enum StopTarget {
    #[default]
    None,
    Handed(PgRuntime),
    Cluster {
        runtime: PgRuntime,
        postmaster: Option<Postmaster>,
    },
}

#[derive(Default)]
struct RecordState {
    target: StopTarget,
    /// The stop has read the record for its dispatch.
    decided: bool,
    /// The delivery a transition after that decision started itself, synchronously in its own step ([`initiate_fast_stop`]); the stop's controller
    /// only collects its outcome, after its local acknowledgement ([`StopRecord::late_dispatch`]).
    late: Option<Initiated>,
}

/// A fast-stop delivery started without awaiting anything: its outcome, or (Windows) the `pg_ctl stop` child it runs in, owned by the record.
enum Initiated {
    Done(StopDispatch),
    #[cfg(windows)]
    Running {
        pid: u32,
        child: Box<std::process::Child>,
    },
}

/// The pid a stop signals: `known`'s, else that of `postmaster.pid`'s writer, each proven its writer now ([`signalled`]); the outcome that ends the
/// stop when there is none.
#[allow(clippy::disallowed_methods, reason = "one synchronous read of the small pid file, inside the transition's step, which must not await")]
fn stop_target_pid(data_dir: &Path, known: Option<Postmaster>) -> std::result::Result<u32, StopDispatch> {
    let writer = match known {
        Some(postmaster) => postmaster.now(data_dir),
        // Bytes, as `read_pid_file` reads them: the data directory line is in the system code page.
        None => match std::fs::read(data_dir.join("postmaster.pid")).map(|bytes| String::from_utf8_lossy(&bytes).into_owned()) {
            Ok(text) => checked_writer(&text, data_dir).map_err(|error| StopDispatch::Failed(format!("reading postmaster.pid failed: {error}")))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Writer::None,
            Err(error) => return Err(StopDispatch::Failed(format!("reading postmaster.pid failed: {error}"))),
        },
    };
    signalled(writer, StopDispatch::AlreadyAbsent)
}

/// Starts the fast-stop delivery to the postmaster of `data_dir` synchronously, for a transition that finds the stop already decided: nothing here
/// awaits, so neither revocation nor an executor that stops driving tasks can hold it back. The pid is `known`'s or that of the pid file's writer
/// (one small synchronous read), proven either way. Unix signals the postmaster directly; Windows spawns `pg_ctl stop -m fast -W`, whose child the
/// record owns and the controller collects within [`DISPATCH_LIMIT`].
#[allow(clippy::disallowed_methods, reason = "the delivery starts inside the transition's step, which must not await")]
#[cfg_attr(unix, allow(unused_variables, reason = "the runtime delivers the signal on Windows only"))]
fn initiate_fast_stop(runtime: &PgRuntime, data_dir: &Path, known: Option<Postmaster>) -> Initiated {
    let pid = match stop_target_pid(data_dir, known) {
        Ok(pid) => pid,
        Err(outcome) => return Initiated::Done(outcome),
    };
    #[cfg(unix)]
    {
        Initiated::Done(signal_fast_stop(pid))
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A std child, not a tokio one: its stderr, once the child has ended, is read without a worker of tokio's blocking pool, which a stop
        // within DISPATCH_LIMIT cannot wait for.
        #[allow(clippy::disallowed_types, reason = "a tokio child reads its stderr on the blocking pool, which the stop's dispatch limit cannot wait for")]
        let spawned = std::process::Command::new(runtime.bin("pg_ctl"))
            .args(["stop", "-m", "fast", "-W", "-D"])
            .arg(data_dir)
            .envs(runtime.env())
            .current_dir(&runtime.dir)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .creation_flags(0x0800_0000) // CREATE_NO_WINDOW, as Node's windowsHide
            .spawn();
        match spawned {
            Ok(child) => Initiated::Running { pid, child: Box::new(child) },
            Err(error) => Initiated::Done(StopDispatch::Failed(format!("pg_ctl failed: {error}"))),
        }
    }
}

impl Initiated {
    /// The outcome of what was started, collected within [`DISPATCH_LIMIT`]: a `pg_ctl stop` that does not end in time is ended and `Failed`.
    async fn collect(self) -> StopDispatch {
        match self {
            Self::Done(outcome) => outcome,
            #[cfg(windows)]
            Self::Running { pid, mut child } => {
                let until = tokio::time::Instant::now() + DISPATCH_LIMIT;
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) if status.success() => return StopDispatch::Dispatched { pid },
                        Ok(Some(status)) => {
                            if !mixdog_statefile::process_exists(pid) {
                                return StopDispatch::AlreadyAbsent;
                            }
                            // `pg_ctl` names the data directory in the system code page.
                            let mut said = Vec::new();
                            if let Some(mut stderr) = child.stderr.take() {
                                let _ = std::io::Read::read_to_end(&mut stderr, &mut said);
                            }
                            let said = system_text(&said);
                            let text = said.trim();
                            return StopDispatch::Failed(format!("pg_ctl failed: {}", if text.is_empty() { status.to_string() } else { text.to_owned() }));
                        }
                        Ok(None) if tokio::time::Instant::now() < until => mixdog_rt::time::sleep(Duration::from_millis(20)).await,
                        Ok(None) => {
                            // Not waited for: Windows ends a process asynchronously, and this step returns within its limit.
                            let _ = child.kill();
                            return StopDispatch::Failed(format!("the stop's dispatch did not end within {} s", DISPATCH_LIMIT.as_secs()));
                        }
                        Err(error) => return StopDispatch::Failed(format!("pg_ctl failed: {error}")),
                    }
                }
            }
        }
    }
}

/// The one record of the cluster a memory stack's stop must reach, under one lock from the moment a start is handed to the OS or a postmaster is
/// attached to until it is stopped. Every transition happens under that lock, synchronously where its fact becomes true ([`Launch`]), and the stop
/// reads it once. A transition that arrives after the stop decided starts the delivery itself, synchronously in that step, and the stop's controller
/// collects its outcome after the acknowledgement: no schedule leaves a known live cluster unsignalled while the stop waits for local work, nor ends
/// without a dispatch or an unresolved report. `None` is written only by a stop that succeeded or by evidence that no postmaster is left.
pub(crate) struct StopRecord {
    data_dir: PathBuf,
    lane: DurabilityIo,
    processes: Processes,
    /// A secondary process never stops the shared cluster.
    owned: bool,
    state: std::sync::Mutex<RecordState>,
}

impl StopRecord {
    pub(crate) fn new(data_dir: PathBuf, lane: DurabilityIo, processes: Processes, owned: bool) -> Arc<Self> {
        Arc::new(Self { data_dir, lane, processes, owned, state: std::sync::Mutex::default() })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, RecordState> {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// An admitted start, recorded before it is spawned.
    pub(crate) fn handed(&self, runtime: &PgRuntime) {
        self.state().target = StopTarget::Handed(runtime.clone());
    }

    /// A cluster attached to or started is ready (its postmaster possibly not known yet). Synchronous, under the lock: after the stop's decision it
    /// starts the delivery itself, in this step ([`initiate_fast_stop`]), and the record owns what it started.
    pub(crate) fn reached(&self, runtime: &PgRuntime, postmaster: Option<Postmaster>) {
        let mut state = self.state();
        state.target = StopTarget::Cluster { runtime: runtime.clone(), postmaster };
        if state.decided && self.owned && state.late.is_none() {
            state.late = Some(initiate_fast_stop(runtime, &self.data_dir, postmaster));
        }
    }

    /// Whether the stop has read the record for its dispatch.
    #[cfg(test)]
    pub(crate) fn decided(&self) -> bool {
        self.state().decided
    }

    /// The postmaster of the cluster reached, once read.
    pub(crate) fn known_postmaster(&self, postmaster: Postmaster) {
        if let StopTarget::Cluster { postmaster: known @ None, .. } = &mut self.state().target {
            *known = Some(postmaster);
        }
    }

    /// The cluster was stopped (a stop that succeeded).
    pub(crate) fn cleared(&self) {
        self.state().target = StopTarget::None;
    }

    /// A start that failed: the record keeps what is left. Only evidence that no postmaster runs (no pid file, or one whose writer is proven gone)
    /// clears it; a postmaster that survived its start's cleanup is recorded as reached (with its proof), and a failed read or a writer that cannot
    /// be proven keeps the start unresolved.
    pub(crate) async fn failed_start(&self) {
        let StopTarget::Handed(runtime) = self.state().target.clone() else { return };
        let read = mixdog_rt::time::timeout(DISPATCH_LIMIT, read_writer_checked(self.lane, &self.data_dir)).await;
        match read {
            Ok(Ok(Writer::Alive(postmaster))) => self.reached(&runtime, Some(postmaster)),
            Ok(Ok(Writer::None | Writer::Gone(_))) => {
                let mut state = self.state();
                if matches!(state.target, StopTarget::Handed(_)) {
                    state.target = StopTarget::None;
                }
            }
            _ => {}
        }
    }

    /// The stop's dispatch: the record is read once (and marked decided in the same critical section), then delivered within one bound.
    pub(crate) async fn dispatch(&self) -> StopDispatch {
        if !self.owned {
            return StopDispatch::SecondaryNotOwned;
        }
        let target = {
            let mut state = self.state();
            state.decided = true;
            state.target.clone()
        };
        let (runtime, known, missing) = match target {
            StopTarget::None => return StopDispatch::NothingOpened,
            StopTarget::Handed(runtime) => (runtime, None, StopDispatch::ExternalStartUnresolved),
            StopTarget::Cluster { runtime, postmaster } => (runtime, postmaster, StopDispatch::AlreadyAbsent),
        };
        dispatch_fast_stop(&runtime, &self.processes, self.lane, &self.data_dir, known, missing).await
    }

    /// The outcome of the delivery a transition after the stop's decision started, collected by the controller once the local revocation is
    /// acknowledged (when no transition can follow): `None` when nothing came late. Bounded like the first dispatch; taken once.
    pub(crate) async fn late_dispatch(&self) -> Option<StopDispatch> {
        let started = self.state().late.take()?;
        Some(started.collect().await)
    }
}

/// The postmaster `pid`'s exit, observed until `until`: `true` once it is gone. Only the graceful stop waits here, inside its cutoff.
pub(crate) async fn await_exit(pid: u32, until: tokio::time::Instant) -> bool {
    const POLL: Duration = Duration::from_millis(50);
    loop {
        if !mixdog_statefile::process_exists(pid) {
            release_stopped_servers();
            return true;
        }
        if tokio::time::Instant::now() >= until {
            return false;
        }
        mixdog_rt::time::sleep(POLL.min(until.saturating_duration_since(tokio::time::Instant::now()))).await;
    }
}

#[cfg(test)]
#[path = "cluster_tests.rs"]
mod tests;
