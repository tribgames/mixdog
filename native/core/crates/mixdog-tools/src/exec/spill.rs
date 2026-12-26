#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "lane job bodies are the sanctioned home of blocking file I/O (clippy.toml)")]

use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::PtyIo;
use mixdog_rt::SpawnIo;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::codepage::Label;
use super::codepage::decode_shell_bytes;

const STDOUT_SUFFIX: &str = ".stdout.log";
const STDERR_SUFFIX: &str = ".stderr.log";
/// The ownership record of a job's logs, `<task id>.owner.json` beside them: who wrote them and whether that job has
/// ended. It is the only thing the sweep goes by, so it is readable by every process sharing the folder. A job moved to
/// the background also keeps there what a runtime that does not hold it answers for it (`shell-job-records.mjs`).
const OWNER_SUFFIX: &str = ".owner.json";

/// The ownership record of the logs whose stdout log is `out`.
fn owner_path(out: &Path) -> Option<PathBuf> {
    let name = out.file_name()?.to_str()?.strip_suffix(STDOUT_SUFFIX)?;
    Some(out.with_file_name(format!("{name}{OWNER_SUFFIX}")))
}

/// The ownership record as it stands: what the job put in it, this process and whether the job has ended.
fn record_body(shared: &Shared) -> Vec<u8> {
    let state = if shared.ended.load(Ordering::Acquire) { "finished" } else { "running" };
    let mut record = lock(&shared.fields).clone();
    record.insert("clientHostPid".into(), std::process::id().into());
    record.insert("state".into(), state.into());
    serde_json::Value::Object(record).to_string().into_bytes()
}

/// Writes the ownership record again as it stands, once its logs' creation has written it.
fn rewrite_record(shared: &Shared, owner: &Path) -> std::io::Result<()> {
    let _record = lock(&shared.record);
    if std::fs::exists(owner)? {
        std::fs::write(owner, record_body(shared))?;
    }
    Ok(())
}

/// Whether `id` can name a job's files: a shell task id, nothing that reaches outside the folder (`validJobId`).
fn job_file_id(id: &str) -> bool {
    id.strip_prefix("task-").is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')))
}

/// The two logs of job `id` in `dir` (stdout, stderr).
pub fn log_paths(dir: &Path, id: &str) -> [PathBuf; 2] {
    [dir.join(format!("{id}{STDOUT_SUFFIX}")), dir.join(format!("{id}{STDERR_SUFFIX}"))]
}

fn parse_record(path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_slice(&std::fs::read(path).ok()?).ok()? {
        serde_json::Value::Object(record) => Some(record),
        _ => None,
    }
}

/// The ownership record of job `id` in `dir`, for a runtime that does not hold the job (`readShellJobRecord`). `None` when
/// there is none, it cannot be read, or `id` cannot name a job's files.
pub async fn read_record(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path, id: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    if !job_file_id(id) {
        return None;
    }
    let path = dir.join(format!("{id}{OWNER_SUFFIX}"));
    let job = lane.submit(cancel, move |_| parse_record(&path)).ok()?;
    job.await.ok()?
}

/// The ownership records of `dir` whose task the short id `given` names. Only those are read.
pub async fn named_records(
    lane: impl LaneToken,
    cancel: &CancellationToken,
    dir: &Path,
    given: &str,
) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    let (dir, given) = (dir.to_owned(), given.to_owned());
    let Ok(job) = lane.submit(cancel, move |_| {
        let entries = std::fs::read_dir(&dir).into_iter().flatten().flatten();
        entries
            .filter_map(|entry| {
                let name = entry.file_name().into_string().ok()?;
                let id = name.strip_suffix(OWNER_SUFFIX).filter(|id| job_file_id(id) && mixdog_protocol::short_note::names_task(id, &given))?;
                Some((id.to_owned(), parse_record(&entry.path())?))
            })
            .collect()
    }) else {
        return Vec::new();
    };
    job.await.unwrap_or_default()
}

/// The ownership records of `dir` by task id, in name order, those last written more than `within` ago left out
/// (`listShellJobRecords`). Best effort: a record that cannot be read is left out.
pub async fn read_records(
    lane: impl LaneToken,
    cancel: &CancellationToken,
    dir: &Path,
    within: Option<std::time::Duration>,
) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    scan_records(lane, cancel, dir, within).await.0
}

/// [`read_records`], and whether that is every record of `dir`: false when the directory or one of its records could not
/// be read (a record read but not a JSON object is no record). A directory that is not there holds none.
pub async fn scan_records(
    lane: impl LaneToken,
    cancel: &CancellationToken,
    dir: &Path,
    within: Option<std::time::Duration>,
) -> (Vec<(String, serde_json::Map<String, serde_json::Value>)>, bool) {
    let dir = dir.to_owned();
    let Ok(job) = lane.submit(cancel, move |_| {
        let since = within.and_then(|within| std::time::SystemTime::now().checked_sub(within));
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => return (Vec::new(), error.kind() == std::io::ErrorKind::NotFound),
        };
        let mut whole = true;
        let mut names = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => names.extend(entry.file_name().into_string().ok()),
                Err(_) => whole = false,
            }
        }
        names.sort();
        let mut records = Vec::new();
        for name in names {
            let Some(id) = name.strip_suffix(OWNER_SUFFIX).filter(|id| job_file_id(id)) else { continue };
            let path = dir.join(&name);
            let fresh = since.is_none_or(|since| std::fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|at| at >= since));
            if !fresh {
                continue;
            }
            match std::fs::read(&path) {
                Ok(bytes) => {
                    if let Ok(serde_json::Value::Object(record)) = serde_json::from_slice(&bytes) {
                        records.push((id.to_owned(), record));
                    }
                }
                // Removed since the listing: no record.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => whole = false,
            }
        }
        (records, whole)
    }) else {
        return (Vec::new(), false);
    };
    job.await.unwrap_or_default()
}

/// Writes job `id`'s ownership record in `dir` as `record` (`completeShellJobRecord` of a job a runtime that is gone left
/// running). Best effort, as Node's; whether it was written.
pub async fn write_record(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path, id: &str, record: serde_json::Map<String, serde_json::Value>) -> bool {
    if !job_file_id(id) {
        return false;
    }
    let path = dir.join(format!("{id}{OWNER_SUFFIX}"));
    let body = serde_json::Value::Object(record).to_string();
    match lane.submit(cancel, move |_| std::fs::write(&path, body)) {
        Ok(job) => matches!(job.await, Ok(Ok(()))),
        Err(_) => false,
    }
}

/// Compaction only accepts an entire capture. Never read past its known size even if a
/// log was replaced or grew after the process settled.
pub(super) async fn read_capture_logs(
    lane: InteractiveIo,
    cancel: &CancellationToken,
    logs: [PathBuf; 2],
    sizes: [u64; 2],
    oems: [Option<Label>; 2],
) -> Option<(String, String)> {
    let job = lane
        .submit(cancel, move |_| {
            let read = |i: usize| {
                let bytes = match capture_log(&logs[i], sizes[i]) {
                    Ok(bytes) => bytes?,
                    Err(_) if sizes[i] == 0 => Vec::new(),
                    Err(_) => return None,
                };
                // Reuse the log buffer when its encoding needs no conversion.
                Some(match String::from_utf8(bytes) {
                    Ok(mut text) => {
                        if oems[i].is_some() && text.starts_with('\u{feff}') {
                            text.drain(..'\u{feff}'.len_utf8());
                        }
                        text
                    }
                    Err(error) => decode_shell_bytes(error.as_bytes(), oems[i]),
                })
            };
            Some((read(0)?, read(1)?))
        })
        .ok()?;
    job.await.ok()?
}

fn capture_log(path: &Path, size: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() != size {
        return Ok(None);
    }
    let mut bytes = vec![0; size as usize];
    file.read_exact(&mut bytes)?;
    Ok((file.read(&mut [0])? == 0).then_some(bytes))
}

/// How long a job's logs are kept (`SHELL_OUTPUT_RETENTION_MS`): transcripts keep naming them, so
/// a session resumed days later may still read them.
pub const RETENTION_MS: u64 = 7 * 24 * 60 * 60 * 1000;

/// Removes the logs of the jobs of `dir` that their ownership record shows ended, when the record and both logs were
/// last modified more than `RETENTION_MS` ago, by the system clock the modification times are written with
/// (`sweepExpiredShellOutput`). A running job's logs, this process's or another's, are never taken, however long they
/// have been silent; a file named like a log that has no ownership record (a user's, an older version's) stays, and
/// is counted in a log line. Returns that count. Best effort: a file that cannot be read or removed stays.
pub async fn sweep_expired(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path) -> usize {
    #[cfg(test)]
    sweep_gate::pass(dir).await;
    let dir = dir.to_owned();
    let Ok(handle) = lane.submit(cancel, move |_| {
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_millis(RETENTION_MS);
        let aged = |path: &Path| match std::fs::metadata(path).and_then(|m| m.modified()) {
            Ok(modified) => modified < cutoff,
            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
        };
        let names: Vec<String> = std::fs::read_dir(&dir)?.flatten().filter_map(|e| e.file_name().into_string().ok()).collect();
        let unowned = unowned_logs(&names);
        for name in &names {
            let Some(id) = name.strip_suffix(OWNER_SUFFIX) else { continue };
            let owner = dir.join(name);
            let logs = log_paths(&dir, id);
            // The file times first: only a record that is old enough is opened. Read first, every record of the folder was
            // parsed at each start (8,497 of them, 35 MB here) though nearly all were too recent to remove.
            if !(aged(&owner) && logs.iter().all(|log| aged(log))) {
                continue;
            }
            let finished = parse_record(&owner).is_some_and(|record| record.get("state").and_then(serde_json::Value::as_str) == Some("finished"));
            if finished {
                for log in &logs {
                    let _ = std::fs::remove_file(log);
                }
                let _ = std::fs::remove_file(&owner);
            }
        }
        if unowned > 0 {
            tracing::info!(dir = %dir.display(), unowned, "shell log sweep left files named like job logs that have no ownership record");
        }
        Ok::<usize, std::io::Error>(unowned)
    }) else {
        return 0;
    };
    handle.await.ok().and_then(Result::ok).unwrap_or(0)
}

/// How many of a directory's `names` are named like a job's log but have no ownership record beside them, the records
/// indexed once.
fn unowned_logs(names: &[String]) -> usize {
    let owned: std::collections::HashSet<&str> = names.iter().filter_map(|name| name.strip_suffix(OWNER_SUFFIX)).collect();
    names.iter().filter_map(|name| [STDOUT_SUFFIX, STDERR_SUFFIX].iter().find_map(|suffix| name.strip_suffix(suffix))).filter(|id| !owned.contains(id)).count()
}

#[cfg(test)]
mod tests {
    /// Two writers are both inside the window between writing the temp file and renaming it:
    /// with one shared temp name the second rename finds nothing to move.
    #[test]
    fn launchers_written_together_do_not_share_a_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let plan = std::sync::Arc::new(super::LauncherPlan { dir: dir.path().to_owned(), files: vec![("run".into(), "echo hi".into())] });
        *super::launcher_gate::GATE.lock().unwrap() = Some((dir.path().to_owned(), std::sync::Arc::new(std::sync::Barrier::new(2))));
        let threads: Vec<_> = (0..2)
            .map(|_| {
                let plan = plan.clone();
                std::thread::spawn(move || super::write_launchers(&plan))
            })
            .collect();
        let results: Vec<_> = threads.into_iter().map(|thread| thread.join().unwrap()).collect();
        *super::launcher_gate::GATE.lock().unwrap() = None;
        assert!(results.iter().all(Result::is_ok), "{results:?}");
        assert_eq!(std::fs::read_to_string(dir.path().join("run")).unwrap(), "echo hi");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_launcher_that_cannot_be_published_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("run").join("held")).unwrap();
        let plan = super::LauncherPlan { dir: dir.path().to_owned(), files: vec![("run".into(), "echo hi".into())] };
        assert!(super::write_launchers(&plan).is_err());
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(names, ["run"]);
    }

    /// Counting the logs without an ownership record looks each one up once: 20,000 jobs' names (half of them owned)
    /// take milliseconds, where searching every name for each log takes 2 × 10^9 comparisons.
    #[test]
    fn unowned_logs_are_counted_in_one_pass_over_the_names() {
        let mut names = Vec::new();
        for job in 0..20_000 {
            names.push(format!("task-{job}.stdout.log"));
            names.push(format!("task-{job}.stderr.log"));
            if job % 2 == 0 {
                names.push(format!("task-{job}.owner.json"));
            }
        }
        names.push("notes.txt".to_owned());
        let start = std::time::Instant::now();
        assert_eq!(super::unowned_logs(&names), 20_000);
        assert!(start.elapsed() < std::time::Duration::from_secs(2), "took {:?}", start.elapsed());
    }
}

/// Holds the log sweep of one directory until released, so a test can show the command does not wait for it.
#[cfg(test)]
pub(crate) mod sweep_gate {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Mutex;

    use tokio::sync::Notify;

    static HELD: Mutex<Option<(PathBuf, Arc<Notify>)>> = Mutex::new(None);

    /// The sweep of `dir` waits at its start until the returned signal is notified.
    pub(crate) fn hold(dir: &Path) -> Arc<Notify> {
        let gate = Arc::new(Notify::new());
        *HELD.lock().unwrap() = Some((dir.to_owned(), Arc::clone(&gate)));
        gate
    }

    pub(super) async fn pass(dir: &Path) {
        let gate = HELD.lock().unwrap().as_ref().filter(|(held, _)| held == dir).map(|(_, gate)| Arc::clone(gate));
        if let Some(gate) = gate {
            gate.notified().await;
        }
    }
}

use super::invocation::SkillRuntime;
use super::invocation::skill_launcher_dir;
use super::invocation::skill_launcher_files;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Creates (truncating) both logs of a job and their directory, after their ownership record. Best effort: a log that cannot be
/// created fails its first append, which stops it.
fn create_logs(shared: &Shared) {
    let logs = &shared.logs;
    #[cfg(test)]
    write_gate::pass(&logs[0]);
    if let Some(dir) = logs[0].parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // The ownership record comes before its logs, so no sweep finds a log without it. A creation held up past the
    // job's end records the job as ended: nothing would mark a record written as running after the end's mark.
    if let Some(owner) = owner_path(&logs[0]) {
        let _record = lock(&shared.record);
        let _ = std::fs::write(owner, record_body(shared));
    }
    for log in logs {
        let _ = std::fs::File::create(log);
    }
}

/// Unwritten log bytes one job may hold, the batch being written included, before its collector
/// waits for the writer: four of the process manager's merged output events (`mixdog-spawn`
/// `feed.rs` `MERGE_LIMIT`, 64 KiB). The job's capture itself stays within `jobs.rs` `MEMORY_CAP`.
pub const LOG_PENDING_CAP: usize = 256 * 1024;

/// How long a job's writer may make no progress (no batch written) before the job gives its logs
/// up: the io lanes' lease (`mixdog-rt exec.rs` `lane_lease`, 30 s for io-durability and
/// io-spawn), past which a lane counts a thread stuck in one filesystem call as wedged. It bounds
/// both the collector's wait for room and [`LogWriter::close`].
pub const LOG_STALL: std::time::Duration = std::time::Duration::from_secs(30);

/// How [`LogWriter::close`] ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogsClosed {
    /// Every byte given to the writer is in its log.
    Complete,
    /// A log lacks output from a byte on ([`LogWriter::gaps`]): a write failed, or the writer
    /// was given up after [`LOG_STALL`] without progress or at the close's deadline.
    Incomplete,
}

/// The writer of one job's two logs (stdout 0, stderr 1). The first drain creates the logs
/// ([`LogWriter::open`]); chunks are queued in arrival order and written in batches by a drain on
/// an io-pty thread (one thread per drain, no shared pool, so one job's slow disk never stalls
/// another's); one drain runs at a time per job, so each log keeps its order. A drain waits for an
/// io-pty thread rather than dropping output when the lane is at its live cap.
///
/// Every wait is bounded and tied to the job's own token (`stop`): a writer that makes no
/// progress for [`LOG_STALL`] while the collector waits for room, or that is not done by the
/// close's deadline, is given up ([`LogWriter::abandon`]): `stop` is cancelled, which takes a
/// drain still waiting for a thread out of the lane's queue, nothing more is written, and each
/// log that lacks output records from which byte ([`LogWriter::gaps`]); the job's results say so
/// (`Job::log_note`). A log whose write fails is not written again and records its gap the same
/// way. Every exit of a drain (done, panicked, never run) leaves the writer idle.
#[derive(Clone)]
pub struct LogWriter {
    lane: PtyIo,
    shared: Arc<Shared>,
}

struct Shared {
    logs: [PathBuf; 2],
    state: Mutex<WriterState>,
    /// Notified when a batch was written or the drain ended.
    progress: Notify,
    /// The job's log token: cancelled when the writer is given up.
    stop: CancellationToken,
    /// The job has ended ([`LogWriter::mark_finished`]).
    ended: AtomicBool,
    /// Held across each write of the ownership record, so its writers (the first drain's creation, the end's mark and
    /// [`LogWriter::describe`]) never interleave.
    record: Mutex<()>,
    /// What the job put in its ownership record; held only to copy or extend it, never across a write.
    fields: Mutex<serde_json::Map<String, serde_json::Value>>,
}

#[derive(Default)]
struct WriterState {
    queued: Vec<(usize, Vec<u8>)>,
    /// Bytes queued or being written.
    bytes: usize,
    draining: bool,
    /// The logs were created (by the first drain).
    created: bool,
    stopped: [bool; 2],
    /// Bytes given to each log, and of those the bytes written to it.
    offered: [u64; 2],
    written: [u64; 2],
    /// Where each log's output stops being complete.
    gaps: [Option<u64>; 2],
    /// Given up: nothing more is written.
    abandoned: bool,
}

impl WriterState {
    /// Nothing more will be written: each log that lacks output given to it records its gap at
    /// the bytes it holds.
    fn note_gaps(&mut self) {
        for stream in 0..2 {
            if self.offered[stream] > self.written[stream] {
                self.gaps[stream].get_or_insert(self.written[stream]);
            }
        }
    }
}

/// Held by a drain from its submission to its end. Dropped any other way than [`DrainExit::done`]
/// (the drain panicked, its thread could not take the lane's priority, its submission failed or
/// was abandoned), it stops both logs, drops what was queued and leaves the writer idle.
struct DrainExit {
    shared: Option<Arc<Shared>>,
}

impl DrainExit {
    /// The drain found nothing queued, under the state's lock: the writer is idle.
    fn done(mut self, state: &mut WriterState) {
        state.draining = false;
        self.shared = None;
    }
}

impl Drop for DrainExit {
    fn drop(&mut self) {
        let Some(shared) = self.shared.take() else { return };
        {
            let mut state = lock(&shared.state);
            state.draining = false;
            state.stopped = [true, true];
            state.queued.clear();
            state.bytes = 0;
            state.note_gaps();
        }
        shared.progress.notify_waiters();
    }
}

impl LogWriter {
    pub fn new(lane: PtyIo, stdout: &Path, stderr: &Path) -> Self {
        let shared = Shared {
            logs: [stdout.to_owned(), stderr.to_owned()],
            state: Mutex::new(WriterState::default()),
            progress: Notify::new(),
            stop: CancellationToken::new(),
            ended: AtomicBool::new(false),
            record: Mutex::new(()),
            fields: Mutex::new(serde_json::Map::new()),
        };
        Self { lane, shared: Arc::new(shared) }
    }

    /// Queues `bytes` for log `stream`, first waiting while the job holds [`LOG_PENDING_CAP`]
    /// unwritten bytes; after [`LOG_STALL`] without a batch written the writer is given up and
    /// the bytes are recorded as missing. Cancel-safe: dropped while it waits, it has queued
    /// nothing.
    pub async fn push(&self, stream: usize, bytes: Vec<u8>) {
        loop {
            let written = self.shared.progress.notified();
            tokio::pin!(written);
            written.as_mut().enable();
            {
                let mut state = lock(&self.shared.state);
                if state.stopped[stream] {
                    state.offered[stream] += bytes.len() as u64;
                    let at = state.written[stream];
                    state.gaps[stream].get_or_insert(at);
                    return;
                }
                if state.bytes == 0 || state.bytes + bytes.len() <= LOG_PENDING_CAP {
                    state.bytes += bytes.len();
                    state.offered[stream] += bytes.len() as u64;
                    state.queued.push((stream, bytes));
                    if std::mem::replace(&mut state.draining, true) {
                        return;
                    }
                    break;
                }
            }
            if mixdog_rt::time::timeout(LOG_STALL, written).await.is_err() {
                self.abandon();
            }
        }
        self.start_drain().await;
    }

    /// Gives the writer up: nothing more is written, a drain waiting for a thread leaves the
    /// lane's queue, and each log that lacks output records from which byte. A drain already in
    /// a filesystem call finishes that call on its own thread.
    fn abandon(&self) {
        {
            let mut state = lock(&self.shared.state);
            state.abandoned = true;
            state.stopped = [true, true];
            let dropped: usize = state.queued.drain(..).map(|(_, bytes)| bytes.len()).sum();
            state.bytes -= dropped;
            state.note_gaps();
        }
        self.shared.stop.cancel();
        self.shared.progress.notify_waiters();
    }

    /// Where each log (stdout, stderr) stops being complete: the bytes it holds of the output
    /// given to it, when that is less than all of it.
    pub fn gaps(&self) -> [Option<u64>; 2] {
        lock(&self.shared.state).gaps
    }

    /// Creates the logs, on the first drain. The job calls it once it is subscribed to the
    /// process's output, so output that comes meanwhile is queued, not lost.
    pub async fn open(&self) {
        if std::mem::replace(&mut lock(&self.shared.state).draining, true) {
            return;
        }
        self.start_drain().await;
    }

    async fn start_drain(&self) {
        let exit = DrainExit { shared: Some(self.shared.clone()) };
        let shared = self.shared.clone();
        let admission = self.lane.submit_wait(&self.shared.stop, move |_| drain(&shared, exit));
        // A saturated lane is not reported wedged, so its admission has its own deadline; the
        // dropped wait leaves the lane's queue and takes the drain's exit with it.
        if mixdog_rt::time::timeout(LOG_STALL, admission).await.is_err() {
            self.abandon();
        }
    }

    /// Waits until everything queued is written (or its log stopped), for at most `deadline`;
    /// a writer not done by then is given up. The outcome names whether the logs are whole.
    pub async fn close(&self, deadline: std::time::Duration) -> LogsClosed {
        let done = async {
            loop {
                let written = self.shared.progress.notified();
                tokio::pin!(written);
                written.as_mut().enable();
                {
                    let state = lock(&self.shared.state);
                    if !state.draining || state.abandoned {
                        return;
                    }
                }
                written.await;
            }
        };
        if mixdog_rt::time::timeout(deadline, done).await.is_err() {
            self.abandon();
        }
        if lock(&self.shared.state).gaps.iter().any(Option::is_some) { LogsClosed::Incomplete } else { LogsClosed::Complete }
    }

    /// Names the job's owner and process in its ownership record, before the first drain writes it.
    pub fn name_process(&self, owner: &str, pid: u32) {
        let mut fields = lock(&self.shared.fields);
        fields.insert("ownerSessionId".into(), owner.into());
        fields.insert("pid".into(), pid.into());
    }

    /// Adds `fields` to the job's ownership record (`publishShellJobRecord` of a promoted job): the record is written again
    /// with them on the logs' lane, not waited for; one the logs' creation has not written yet is written with them.
    pub fn describe(&self, fields: serde_json::Map<String, serde_json::Value>) {
        lock(&self.shared.fields).extend(fields);
        let Some(owner) = owner_path(&self.shared.logs[0]) else { return };
        let shared = self.shared.clone();
        let _ = self.lane.submit(&CancellationToken::new(), move |_| rewrite_record(&shared, &owner));
    }

    /// Records in the logs' ownership record that the job has ended, with `end` (how it ended, `completeShellJobRecord`):
    /// nothing writes its logs any more, so the sweep may take them once they have aged. A job whose logs were never
    /// created has no record and gets none. The record is written on the logs' own lane (a stalled disk under the logs
    /// holds no lane a session's save waits on) and waited for at most `deadline`: a mark still queued or writing then is
    /// finished by its lane thread, and the job's end does not wait for it.
    pub async fn mark_finished(&self, deadline: std::time::Duration, end: serde_json::Map<String, serde_json::Value>) {
        let Some(owner) = owner_path(&self.shared.logs[0]) else { return };
        lock(&self.shared.fields).extend(end);
        self.shared.ended.store(true, Ordering::Release);
        let shared = self.shared.clone();
        let Ok(marked) = self.lane.submit(&CancellationToken::new(), move |_| rewrite_record(&shared, &owner)) else {
            return;
        };
        let _ = mixdog_rt::time::timeout(deadline, marked).await;
    }

    /// Bytes queued or being written.
    #[cfg(test)]
    pub(crate) fn unwritten(&self) -> usize {
        lock(&self.shared.state).bytes
    }

    /// Waits until no drain is running or waiting to run.
    #[cfg(test)]
    pub(crate) async fn idle(&self) {
        loop {
            let ended = self.shared.progress.notified();
            tokio::pin!(ended);
            ended.as_mut().enable();
            if !lock(&self.shared.state).draining {
                return;
            }
            ended.await;
        }
    }
}

/// Writes the queued chunks in batches, each log's run of a batch in one append, until nothing is
/// queued.
fn drain(shared: &Shared, exit: DrainExit) {
    if !lock(&shared.state).created {
        create_logs(shared);
        lock(&shared.state).created = true;
    }
    loop {
        let (batch, stopped) = {
            let mut state = lock(&shared.state);
            if state.queued.is_empty() {
                exit.done(&mut state);
                drop(state);
                shared.progress.notify_waiters();
                return;
            }
            (std::mem::take(&mut state.queued), state.stopped)
        };
        #[cfg(test)]
        write_gate::pass(&shared.logs[0]);
        let mut written = 0;
        let mut runs: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
        for (stream, bytes) in batch {
            written += bytes.len();
            if runs[stream].is_empty() {
                runs[stream] = bytes;
            } else {
                runs[stream].extend_from_slice(&bytes);
            }
        }
        let mut appended = [None; 2];
        for (stream, run) in runs.iter().enumerate() {
            if !run.is_empty() && !stopped[stream] {
                appended[stream] = Some(append(&shared.logs[stream], run).is_ok().then_some(run.len() as u64));
            }
        }
        {
            let mut state = lock(&shared.state);
            state.bytes -= written;
            for (stream, appended) in appended.into_iter().enumerate() {
                match appended {
                    Some(Some(len)) => state.written[stream] += len,
                    Some(None) => {
                        state.stopped[stream] = true;
                        let at = state.written[stream];
                        state.gaps[stream].get_or_insert(at);
                    }
                    None => {}
                }
            }
        }
        shared.progress.notify_waiters();
    }
}

/// Appends, recreating a log that a sweep of another process removed under the running job.
fn append(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut file| file.write_all(bytes))
}

/// Holds the drains of the logs under a directory before each batch, until the test opens it.
#[cfg(test)]
pub(crate) mod write_gate {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Condvar;
    use std::sync::Mutex;
    use std::time::Duration;

    /// Open or not, and how many times a drain reached it.
    #[derive(Default)]
    pub(crate) struct Gate {
        state: Mutex<(bool, usize)>,
        changed: Condvar,
        /// The drain panics here instead of waiting.
        panics: bool,
    }

    static GATES: Mutex<Vec<(PathBuf, Arc<Gate>)>> = Mutex::new(Vec::new());

    /// Gates the creation and the drains of the logs under `dir`.
    pub(crate) fn arm(dir: &Path) -> Arc<Gate> {
        let gate = Arc::new(Gate::default());
        GATES.lock().unwrap().push((dir.to_owned(), gate.clone()));
        gate
    }

    /// Makes the drains of the logs under `dir` panic.
    pub(crate) fn arm_panicking(dir: &Path) -> Arc<Gate> {
        let gate = Arc::new(Gate { panics: true, ..Gate::default() });
        GATES.lock().unwrap().push((dir.to_owned(), gate.clone()));
        gate
    }

    pub(crate) fn pass(log: &Path) {
        let gate = GATES.lock().unwrap().iter().find(|(dir, _)| log.starts_with(dir)).map(|(_, gate)| gate.clone());
        if let Some(gate) = gate {
            assert!(!gate.panics, "a test makes this log drain fail");
            let mut state = gate.state.lock().unwrap();
            state.1 += 1;
            gate.changed.notify_all();
            let (_state, waited) = gate.changed.wait_timeout_while(state, GATE_WAIT, |state| !state.0).unwrap();
            assert!(!waited.timed_out(), "the test opens the log write gate within {GATE_WAIT:?}");
        }
    }

    /// The deadline of every wait at the gate.
    pub(crate) const GATE_WAIT: Duration = Duration::from_secs(60);

    impl Gate {
        /// Waits until drains have reached the gate `count` times.
        pub(crate) fn wait_reached(&self, count: usize) {
            let (state, waited) = self.changed.wait_timeout_while(self.state.lock().unwrap(), GATE_WAIT, |state| state.1 < count).unwrap();
            assert!(!waited.timed_out(), "a log drain reaches the gate {count} time(s); it reached it {}", state.1);
        }

        pub(crate) fn open(&self) {
            self.state.lock().unwrap().0 = true;
            self.changed.notify_all();
        }
    }
}

static HOIST_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// A unique file name `mixdog-inline-<pid>-<uuid-shaped hex><extension>` in the temp directory.
fn hoist_file_name(extension: &str) -> String {
    use sha2::Digest;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let n = HOIST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let digest = sha2::Sha256::digest(format!("{}:{nanos}:{n}", std::process::id()));
    let hex: String = digest.iter().take(16).map(|b| format!("{b:02x}")).collect();
    format!("mixdog-inline-{}-{}-{}-{}-{}-{}{extension}", std::process::id(), &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}

/// Eight hex characters, unique per call (`randomUUID().slice(0, 8)`).
pub fn fresh_token() -> String {
    use sha2::Digest;
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let n = HOIST_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let digest = sha2::Sha256::digest(format!("tee:{}:{nanos}:{n}", std::process::id()));
    digest.iter().take(4).map(|b| format!("{b:02x}")).collect()
}

/// Writes a hoisted script to a new file in the temp directory (the exclusive flag refuses a
/// name that exists). A PowerShell script gets a BOM: Windows PowerShell 5.1 reads UTF-8 without
/// one as the active ANSI code page.
pub async fn write_hoist_file(lane: SpawnIo, cancel: &CancellationToken, extension: &'static str, body: &str) -> Option<PathBuf> {
    let path = std::env::temp_dir().join(hoist_file_name(extension));
    let content = if extension == ".ps1" { format!("\u{feff}{body}") } else { body.to_owned() };
    let target = path.clone();
    let job = lane
        .submit(cancel, move |_| std::fs::OpenOptions::new().write(true).create_new(true).open(&target).and_then(|mut file| file.write_all(content.as_bytes())))
        .ok()?;
    matches!(job.await, Ok(Ok(()))).then_some(path)
}

/// The tail of a tee spill file (`readFilterTeeCapture`, at most `max_bytes`), BOM-sniffed:
/// Windows PowerShell 5.1 writes UTF-16LE, pwsh 7 UTF-8. `None` when missing, empty or unreadable.
pub async fn read_tee_tail(lane: InteractiveIo, cancel: &CancellationToken, path: &Path, max_bytes: u64) -> Option<String> {
    use std::io::Read;
    use std::io::Seek;
    let path = path.to_owned();
    let job = lane
        .submit(cancel, move |_| -> Option<String> {
            let mut file = std::fs::File::open(&path).ok()?;
            let size = file.metadata().ok()?.len();
            if size == 0 {
                return None;
            }
            let mut bom = [0u8; 2];
            let read = file.read(&mut bom).ok()?;
            let utf16 = read == 2 && bom == [0xff, 0xfe];
            let mut start = size.saturating_sub(max_bytes);
            if utf16 && start % 2 == 1 {
                start += 1;
            }
            file.seek(std::io::SeekFrom::Start(start)).ok()?;
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes).ok()?;
            super::invocation::decode_tee_capture(&bytes, utf16)
        })
        .ok()?;
    job.await.ok()?
}

/// The skill launchers of a runtime. Their directory and contents are built from the runtime's
/// `SkillRuntime` and data directory, which never change, so they are made once. The disk can
/// change, and a launcher is executed, so every call compares each file's contents (a few hundred
/// bytes) with what it must hold and writes again any that differs: a length or time stamp would
/// pass a replacement of the same length and time.
#[derive(Default)]
pub struct KeptLaunchers {
    plan: OnceLock<Arc<LauncherPlan>>,
}

struct LauncherPlan {
    dir: PathBuf,
    files: Vec<(String, String)>,
}

/// Writes (atomically) every launcher file whose content differs.
fn write_launchers(plan: &LauncherPlan) -> std::io::Result<()> {
    std::fs::create_dir_all(&plan.dir)?;
    for (name, content) in &plan.files {
        let file = plan.dir.join(name);
        if std::fs::read_to_string(&file).is_ok_and(|current| current == *content) {
            continue;
        }
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let temp = plan.dir.join(format!("{name}.tmp-{}-{}", std::process::id(), SEQUENCE.fetch_add(1, Ordering::Relaxed)));
        let published = (|| {
            std::fs::write(&temp, content.as_bytes())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o700))?;
            }
            publish_launcher(&temp, &file)
        })();
        if published.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
        published?;
    }
    Ok(())
}

fn publish_launcher(temp: &Path, file: &Path) -> std::io::Result<()> {
    #[cfg(test)]
    launcher_gate::pass(file);
    std::fs::rename(temp, file)
}

/// Holds each launcher writer of one directory before its rename until a test has all of them
/// there, so the test shows their temp files are separate.
#[cfg(test)]
pub(crate) mod launcher_gate {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::sync::Barrier;
    use std::sync::Mutex;

    pub(crate) static GATE: Mutex<Option<(PathBuf, Arc<Barrier>)>> = Mutex::new(None);

    pub(super) fn pass(file: &Path) {
        let gate = GATE.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some((dir, barrier)) = gate
            && file.starts_with(&dir)
        {
            barrier.wait();
        }
    }
}

/// Writes or refreshes the skill launcher files of the installation (best effort) and answers
/// their directory.
pub async fn ensure_launchers(lane: SpawnIo, cancel: &CancellationToken, kept: &KeptLaunchers, rt: &SkillRuntime, data_dir: &Path) -> PathBuf {
    let plan = kept
        .plan
        .get_or_init(|| Arc::new(LauncherPlan { dir: PathBuf::from(skill_launcher_dir(rt, &data_dir.to_string_lossy())), files: skill_launcher_files(rt) }))
        .clone();
    let checked = plan.clone();
    if let Ok(job) = lane.submit(cancel, move |_| write_launchers(&checked)) {
        let _ = job.await;
    }
    plan.dir.clone()
}

/// Removes a file; best effort (an unconfirmed kill may keep it locked). Whether it is gone. Never
/// the cancellable work of a call: a file the tool made goes when its command is over, stopped or not.
pub async fn remove_file(lane: impl LaneToken, path: &Path) -> bool {
    let path = path.to_owned();
    let Ok(job) = lane.submit_wait(&CancellationToken::new(), move |_| std::fs::remove_file(&path)).await else {
        return false;
    };
    match job.await {
        Ok(Ok(())) => true,
        Ok(Err(error)) => error.kind() == std::io::ErrorKind::NotFound,
        Err(_) => false,
    }
}

/// The TEMP of the session scratch folder `scratch`, both made when missing; `None` when it cannot be made.
pub async fn ensure_temp(lanes: super::IoLanes, cancel: &CancellationToken, scratch: PathBuf) -> Option<PathBuf> {
    use super::temp_folder::CommandTemp;
    let folder = scratch.clone();
    let there = lanes.spawn.submit(cancel, move |lane| CommandTemp::of(lane, &folder).map(|temp| temp.dir()).filter(|dir| dir.is_dir())).ok()?;
    if let Some(dir) = there.await.ok().flatten() {
        return Some(dir);
    }
    let made = lanes.durability.submit(cancel, move |lane| CommandTemp::ensure(lane, &scratch).map(|temp| temp.dir())).ok()?;
    made.await.ok().flatten()
}
