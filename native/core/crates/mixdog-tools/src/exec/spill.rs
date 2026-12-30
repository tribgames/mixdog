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
use super::log_index::LogEntry;
use super::log_index::LogIndex;
use super::temp_folder::CommandTemp;

const STDOUT_SUFFIX: &str = ".stdout.log";
const STDERR_SUFFIX: &str = ".stderr.log";
/// The ownership record of a job's logs, `<job_file>.owner.json` beside them: who wrote them and whether that job has
/// ended. It is the only thing the sweep goes by, so it is readable by every process sharing the folder. A job moved to
/// the background also keeps there what a runtime that does not hold it answers for it (`shell-job-records.mjs`).
const OWNER_SUFFIX: &str = ".owner.json";
/// Of the note that a conversation was deleted, named by its id ([`mark_purged`]).
const PURGED_SUFFIX: &str = ".purged";

/// The ownership record of the logs whose stdout log is `out`.
fn owner_path(out: &Path) -> Option<PathBuf> {
    let name = out.file_name()?.to_str()?.strip_suffix(STDOUT_SUFFIX)?;
    Some(out.with_file_name(format!("{name}{OWNER_SUFFIX}")))
}

/// The ownership record as it stands: what the job put in it, this process and whether the job has ended and nobody is still
/// to be told.
fn record_body(shared: &Shared) -> Vec<u8> {
    let finished = shared.ended.load(Ordering::Acquire) && !shared.untold.load(Ordering::Acquire);
    let state = if finished { "finished" } else { "running" };
    let mut record = lock(&shared.fields).clone();
    record.insert("clientHostPid".into(), std::process::id().into());
    record.insert("state".into(), state.into());
    serde_json::Value::Object(record).to_string().into_bytes()
}

/// Writes the ownership record again as it stands, once its logs' creation has written it. Of a job that holds its output it
/// stands alone, and goes once the job has ended and left nothing.
fn rewrite_record(shared: &Shared, owner: &Path) -> std::io::Result<()> {
    let _record = lock(&shared.record);
    if shared.purged.load(Ordering::Acquire) {
        return Ok(());
    }
    if lock(&shared.state).held {
        let left_nothing = shared.ended.load(Ordering::Acquire) && lock(&shared.fields).get("processTreeGone") == Some(&true.into());
        if left_nothing {
            if let (Some(index), Some((of, id))) = (&shared.index, shared.named()) {
                index.remove(&of, &id);
            }
            return std::fs::remove_file(owner);
        }
        if let Some(dir) = owner.parent() {
            std::fs::create_dir_all(dir)?;
        }
        return write_body(shared, owner);
    }
    if std::fs::exists(owner)? {
        write_body(shared, owner)?;
    }
    Ok(())
}

/// Writes the ownership record, `record` held, and tells the index what it says.
fn write_body(shared: &Shared, owner: &Path) -> std::io::Result<()> {
    if let (Some(index), Some((of, id))) = (&shared.index, shared.named()) {
        index.put(&of, &id, entry_of(&lock(&shared.fields)));
    }
    publish_record(owner, &record_body(shared))
}

/// Where an ownership record is written before it takes its name.
fn unpublished(owner: &Path) -> PathBuf {
    owner.with_extension("json.tmp")
}

/// Writes the ownership record `owner` whole or not at all: one cut short by a kill names nobody, and its logs would go once aged
/// with their command still running.
fn publish_record(owner: &Path, body: &[u8]) -> std::io::Result<()> {
    let unpublished = unpublished(owner);
    std::fs::write(&unpublished, body)?;
    std::fs::rename(&unpublished, owner).or_else(|_| {
        // Windows replaces no file that another program (a scanner) holds open without sharing its delete, but writes to it.
        let _ = std::fs::remove_file(&unpublished);
        std::fs::write(owner, body)
    })
}

/// What the index keeps of a record.
pub(super) fn entry_of(record: &serde_json::Map<String, serde_json::Value>) -> LogEntry {
    let says = |key: &str| record.get(key).and_then(serde_json::Value::as_bool) == Some(true);
    let pid = record.get("pid").and_then(serde_json::Value::as_u64).and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0);
    LogEntry { background: says("background"), open: !says("processTreeGone"), pid, id_named: !record.contains_key(TASK_ID) }
}

impl Shared {
    /// The job's owner and id, once it was named to an owner.
    fn named(&self) -> Option<(String, String)> {
        let fields = lock(&self.fields);
        let text = |key: &str| Some(fields.get(key)?.as_str()?.to_owned());
        let owner = text("ownerSessionId")?;
        (!owner.is_empty()).then_some((owner, text(TASK_ID)?))
    }
}

/// Of an ownership record: the job's id. A record without it is of a version that named the files by the id itself.
const TASK_ID: &str = "taskId";

/// Of an ownership record: the marks of the starts of the job's process (`pid`) and of the core that wrote it (`clientHostPid`), by
/// which a later process of the same id is told from them. A record of 1.5.10 and before has none.
pub(super) const PID_START: &str = "pidStart";
pub(super) const WRITER_START: &str = "clientHostStart";

/// Whether an earlier version named a job's files `name`, its id: a shell task's, nothing that reaches outside the folder.
pub(super) fn id_named(name: &str) -> bool {
    name.strip_prefix("task-").is_some_and(|rest| !rest.is_empty() && !rest.contains(std::path::is_separator))
}

/// What the files of job `id` are named by. The id holds the call's, in whatever characters and length its provider made it: one
/// that is a file name everywhere, and the same one where case does not count, stands as it is; any other by its hash, behind
/// a mark no such id has.
pub(super) fn job_file(id: &str) -> String {
    use sha2::Digest;
    let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-' | b'.' | b'~');
    if id.len() <= PLAIN_ID && id_named(id) && id.bytes().all(plain) {
        return id.to_owned();
    }
    let mut name: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')).take(READABLE).collect();
    name.push('+');
    for byte in &sha2::Sha256::digest(id.as_bytes())[..12] {
        name.push_str(&format!("{byte:02x}"));
    }
    name
}

/// The longest id that names its files itself, and how much of any other their name shows. The ids of the providers in use have up
/// to about 50 characters; a file name may have 255.
const PLAIN_ID: usize = 64;
const READABLE: usize = 24;

/// What the files of job `id` are named by, whose ownership record is `record`.
pub(super) fn file_of(id: &str, record: &serde_json::Map<String, serde_json::Value>) -> String {
    if record.contains_key(TASK_ID) { job_file(id) } else { id.to_owned() }
}

/// The job whose ownership record `record` stands under the name `file`; `None` for one that is not there as its job's.
pub(super) fn id_of(file: &str, record: &serde_json::Map<String, serde_json::Value>) -> Option<String> {
    match record.get(TASK_ID) {
        Some(id) => id.as_str().filter(|id| job_file(id) == file).map(str::to_owned),
        None => id_named(file).then(|| file.to_owned()),
    }
}

/// The two logs (stdout, stderr) of a new job `id` in `dir`.
pub fn log_paths(dir: &Path, id: &str) -> [PathBuf; 2] {
    logs_of(dir, &job_file(id))
}

/// The two logs (stdout, stderr) of the job whose files in `dir` are named by `file`.
pub(super) fn logs_of(dir: &Path, file: &str) -> [PathBuf; 2] {
    [dir.join(format!("{file}{STDOUT_SUFFIX}")), dir.join(format!("{file}{STDERR_SUFFIX}"))]
}

fn parse_record(path: &Path) -> Option<serde_json::Map<String, serde_json::Value>> {
    match serde_json::from_slice(&std::fs::read(path).ok()?).ok()? {
        serde_json::Value::Object(record) => Some(record),
        _ => None,
    }
}

/// The ownership record of job `id` in `dir`, for a runtime that does not hold the job (`readShellJobRecord`). `None` when
/// there is none or it cannot be read.
pub async fn read_record(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path, id: &str) -> Option<serde_json::Map<String, serde_json::Value>> {
    let (dir, id) = (dir.to_owned(), id.to_owned());
    let job = lane
        .submit(cancel, move |_| {
            let file = job_file(&id);
            let read = |file: &str| parse_record(&dir.join(format!("{file}{OWNER_SUFFIX}"))).filter(|record| id_of(file, record).as_ref() == Some(&id));
            read(&file).or_else(|| (file != id && id_named(&id)).then(|| read(&id)).flatten())
        })
        .ok()?;
    job.await.ok()?
}

/// An ownership record as it was read, with what its job's files are named by: `None` for a file that holds no JSON object.
pub(super) type ReadRecord = (String, Option<serde_json::Map<String, serde_json::Value>>);

/// The ownership records of the jobs whose files in `dir` are named by `files`, in that order, those last written more than `within` ago left out, and
/// whether every one of them could be read. One that is not there is no record.
pub(super) async fn read_records(
    lane: impl LaneToken,
    cancel: &CancellationToken,
    dir: &Path,
    files: Vec<String>,
    within: Option<std::time::Duration>,
) -> (Vec<ReadRecord>, bool) {
    if files.is_empty() {
        return (Vec::new(), true);
    }
    let (dir, stop) = (dir.to_owned(), cancel.clone());
    let reading = lane.submit_wait(cancel, move |_| {
        let since = within.and_then(|within| std::time::SystemTime::now().checked_sub(within));
        let mut records = Vec::new();
        let mut whole = true;
        for file in files {
            if stop.is_cancelled() {
                return (records, false);
            }
            let path = dir.join(format!("{file}{OWNER_SUFFIX}"));
            if since.is_some_and(|since| !std::fs::metadata(&path).and_then(|m| m.modified()).is_ok_and(|at| at >= since)) {
                continue;
            }
            match std::fs::read(&path) {
                Ok(bytes) => {
                    let record = match serde_json::from_slice(&bytes) {
                        Ok(serde_json::Value::Object(record)) => Some(record),
                        _ => None,
                    };
                    records.push((file, record));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => whole = false,
            }
        }
        (records, whole)
    });
    match reading.await {
        Ok(reading) => reading.await.unwrap_or_default(),
        Err(_) => (Vec::new(), false),
    }
}

/// Writes job `id`'s ownership record in `dir` as `record` (`completeShellJobRecord` of a job a runtime that is gone left
/// running). Best effort, as Node's; whether it was written.
pub async fn write_record(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path, id: &str, record: serde_json::Map<String, serde_json::Value>) -> bool {
    let path = dir.join(format!("{}{OWNER_SUFFIX}", file_of(id, &record)));
    let body = serde_json::Value::Object(record).to_string();
    match lane.submit(cancel, move |_| publish_record(&path, body.as_bytes())) {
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

/// One job's files, as a listing of the folder shows them.
pub(super) struct ListedJob {
    /// What they are named by.
    pub(super) file: String,
    /// When its ownership record was last written.
    pub(super) at: std::time::SystemTime,
    /// The record and both logs were last modified more than [`RETENTION_MS`] ago, by the system clock the modification
    /// times are written with.
    pub(super) aged: bool,
}

#[derive(Default)]
pub(super) struct Listed {
    pub(super) jobs: Vec<ListedJob>,
    /// How many files are named like a job's log but have no ownership record beside them (a user's, an older version's).
    pub(super) unowned: usize,
    /// The conversations deleted before all of their jobs were known ([`mark_purged`]).
    pub(super) purged: Vec<String>,
    /// Whether every entry of the folder could be read.
    pub(super) whole: bool,
}

/// The jobs of `dir` by their ownership records. A folder that is not there holds none; `None` when it cannot be read.
pub(super) async fn list_jobs(lane: impl LaneToken, cancel: &CancellationToken, dir: &Path) -> Option<Listed> {
    let (dir, stop) = (dir.to_owned(), cancel.clone());
    let listing = lane.submit_wait(cancel, move |_| {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) => return (error.kind() == std::io::ErrorKind::NotFound).then(|| Listed { whole: true, ..Listed::default() }),
        };
        let cutoff = std::time::SystemTime::now() - std::time::Duration::from_millis(RETENTION_MS);
        let mut found: std::collections::HashMap<String, (Option<std::time::SystemTime>, bool, usize)> = std::collections::HashMap::new();
        let (mut whole, mut purged) = (true, Vec::new());
        for entry in entries {
            if stop.is_cancelled() {
                return None;
            }
            let Ok(entry) = entry else {
                whole = false;
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else { continue };
            if let Some(owner) = name.strip_suffix(PURGED_SUFFIX) {
                purged.push(owner.to_owned());
                continue;
            }
            let Some((file, owner)) = name
                .strip_suffix(OWNER_SUFFIX)
                .map(|file| (file, true))
                .or_else(|| [STDOUT_SUFFIX, STDERR_SUFFIX].iter().find_map(|suffix| name.strip_suffix(suffix)).map(|file| (file, false)))
            else {
                continue;
            };
            let at = match entry.metadata().and_then(|meta| meta.modified()) {
                Ok(at) => at,
                // Removed since the listing.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => std::time::SystemTime::now(),
            };
            let job = found.entry(file.to_owned()).or_insert((None, true, 0));
            job.1 &= at < cutoff;
            if owner {
                job.0 = Some(at);
            } else {
                job.2 += 1;
            }
        }
        let mut listed = Listed { whole, purged, ..Listed::default() };
        for (file, (owner, aged, logs)) in found {
            match owner {
                Some(at) => listed.jobs.push(ListedJob { file, at, aged }),
                None => listed.unowned += logs,
            }
        }
        Some(listed)
    });
    listing.await.ok()?.await.ok()?
}

/// Notes in the folder that the conversation `owner` was deleted, for the pass that comes to its jobs, one of the next start too.
pub(super) async fn mark_purged(lane: impl LaneToken, dir: &Path, owner: &str) {
    // What is no plain file name is no conversation's id.
    if owner.is_empty() || !owner.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-')) {
        return;
    }
    let path = dir.join(format!("{owner}{PURGED_SUFFIX}"));
    if let Ok(marking) = lane.submit_wait(&CancellationToken::new(), move |_| std::fs::write(path, "")).await {
        let _ = marking.await;
    }
}

/// Removes the notes [`mark_purged`] left of `owners`: a pass has seen every job of theirs.
pub(super) async fn unmark_purged(lane: impl LaneToken, dir: &Path, owners: Vec<String>) {
    if owners.is_empty() {
        return;
    }
    let (dir, never) = (dir.to_owned(), CancellationToken::new());
    let removal = lane.submit_wait(&never, move |_| {
        for owner in owners {
            let _ = std::fs::remove_file(dir.join(format!("{owner}{PURGED_SUFFIX}")));
        }
    });
    if let Ok(removal) = removal.await {
        let _ = removal.await;
    }
}

/// Removes the logs and the ownership records of the jobs whose files are named by `files`, each record last: a removal cut short leaves the job to the
/// next. Best effort: a file that cannot be removed stays; whether none did.
pub(super) async fn remove_jobs(lane: impl LaneToken, dir: &Path, files: Vec<String>) -> bool {
    if files.is_empty() {
        return true;
    }
    let (dir, never) = (dir.to_owned(), CancellationToken::new());
    let removal = lane.submit_wait(&never, move |_| {
        let mut all = true;
        for file in files {
            all &= remove_files(&logs_of(&dir, &file), &dir.join(format!("{file}{OWNER_SUFFIX}")));
        }
        all
    });
    match removal.await {
        Ok(removal) => removal.await.unwrap_or(false),
        Err(_) => false,
    }
}

/// Removes `logs`, then the ownership record `owner`, which stays while a log does; whether all are gone.
fn remove_files(logs: &[PathBuf; 2], owner: &Path) -> bool {
    let gone = |path: &Path| std::fs::remove_file(path).map_or_else(|error| error.kind() == std::io::ErrorKind::NotFound, |()| true);
    logs.iter().all(|log| gone(log)) && gone(&unpublished(owner)) && gone(owner)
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
    if shared.purged.load(Ordering::Acquire) {
        return;
    }
    if let Some(dir) = logs[0].parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // The ownership record comes before its logs, so no sweep finds a log without it. A creation held up past the
    // job's end records the job as ended: nothing would mark a record written as running after the end's mark.
    if let Some(owner) = owner_path(&logs[0]) {
        let _record = lock(&shared.record);
        let _ = write_body(shared, &owner);
    }
    for log in logs {
        let _ = std::fs::File::create(log);
    }
}

/// Removes the logs and the ownership record of a purged job.
fn remove_own(shared: &Shared) {
    let _record = lock(&shared.record);
    if let Some(owner) = owner_path(&shared.logs[0]) {
        remove_files(&shared.logs, &owner);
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
    /// [`LogWriter::owe_end`].
    untold: AtomicBool,
    /// The job's conversation is deleted ([`LogWriter::purge`]).
    purged: AtomicBool,
    /// [`Keeping::tells_running`].
    tells_running: bool,
    index: Option<Arc<LogIndex>>,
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
    /// No file yet: the output waits here, up to [`HELD_CAP`], for whether anything will name the logs.
    held: bool,
    /// Nothing will: what is held and what still comes is dropped.
    discarded: bool,
    /// Held no more, and the logs' creation is on its way ([`LogWriter::describe`]).
    opening: bool,
}

/// How a job's writer keeps its output.
#[derive(Default)]
pub(super) struct Keeping {
    /// The job's id, which its record names; empty for a writer without a job.
    pub(super) task_id: String,
    /// In memory while nothing names the logs ([`LogWriter::keep`], [`LogWriter::discard`]): most commands end within their
    /// call, whose result has all of their output.
    pub(super) held: bool,
    /// Of a held one, whether its record says on disk that the command runs, for a command that outlives a killed runtime.
    pub(super) tells_running: bool,
    pub(super) index: Option<Arc<LogIndex>>,
}

/// The output a job holds before it goes to its logs, no more than what memory keeps of one stream: a stream whose start
/// memory dropped is always read back from its log.
const HELD_CAP: usize = 128 * 1024;

impl WriterState {
    fn queue(&mut self, stream: usize, bytes: Vec<u8>) {
        self.bytes += bytes.len();
        self.offered[stream] += bytes.len() as u64;
        self.queued.push((stream, bytes));
    }

    /// What is queued is not written. The batch a drain writes now stays counted until it is written.
    fn drop_queued(&mut self) {
        self.bytes -= std::mem::take(&mut self.queued).iter().map(|(_, bytes)| bytes.len()).sum::<usize>();
    }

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
    #[cfg(test)]
    pub fn new(lane: PtyIo, stdout: &Path, stderr: &Path) -> Self {
        Self::with(lane, stdout, stderr, Keeping::default())
    }

    pub(super) fn with(lane: PtyIo, stdout: &Path, stderr: &Path, Keeping { task_id, held, tells_running, index }: Keeping) -> Self {
        let mut fields = serde_json::Map::new();
        if !task_id.is_empty() {
            fields.insert(TASK_ID.into(), task_id.into());
        }
        let shared = Shared {
            logs: [stdout.to_owned(), stderr.to_owned()],
            state: Mutex::new(WriterState { held, ..WriterState::default() }),
            progress: Notify::new(),
            stop: CancellationToken::new(),
            ended: AtomicBool::new(false),
            untold: AtomicBool::new(false),
            purged: AtomicBool::new(false),
            tells_running,
            index,
            record: Mutex::new(()),
            fields: Mutex::new(fields),
        };
        Self { lane, shared: Arc::new(shared) }
    }

    /// Queues `bytes` for log `stream`, first waiting while the job holds [`LOG_PENDING_CAP`]
    /// unwritten bytes; after [`LOG_STALL`] without a batch written the writer is given up and
    /// the bytes are recorded as missing. Cancel-safe: dropped while it waits, it has queued
    /// nothing.
    pub async fn push(&self, stream: usize, mut bytes: Vec<u8>) {
        loop {
            let written = self.shared.progress.notified();
            tokio::pin!(written);
            written.as_mut().enable();
            let (queued, start) = {
                let mut state = lock(&self.shared.state);
                if state.discarded {
                    return;
                }
                if state.held && state.bytes + bytes.len() <= HELD_CAP {
                    state.queue(stream, bytes);
                    return;
                }
                // Held no more: the drain creates the logs.
                state.held = false;
                state.opening = false;
                if state.stopped[stream] {
                    state.offered[stream] += bytes.len() as u64;
                    let at = state.written[stream];
                    state.gaps[stream].get_or_insert(at);
                    return;
                }
                let room = state.bytes == 0 || state.bytes + bytes.len() <= LOG_PENDING_CAP;
                if room {
                    state.queue(stream, std::mem::take(&mut bytes));
                }
                (room, !std::mem::replace(&mut state.draining, true))
            };
            if start {
                self.start_drain().await;
            }
            if queued {
                return;
            }
            if mixdog_rt::time::timeout(LOG_STALL, written).await.is_err() {
                self.abandon();
            }
        }
    }

    /// Gives the writer up: nothing more is written, a drain waiting for a thread leaves the
    /// lane's queue, and each log that lacks output records from which byte. A drain already in
    /// a filesystem call finishes that call on its own thread.
    fn abandon(&self) {
        {
            let mut state = lock(&self.shared.state);
            state.abandoned = true;
            state.stopped = [true, true];
            state.drop_queued();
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
        if self.holds() {
            if self.shared.tells_running {
                self.rewrite();
            }
            return;
        }
        {
            let mut state = lock(&self.shared.state);
            state.opening = false;
            if std::mem::replace(&mut state.draining, true) {
                return;
            }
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
        let opening = lock(&self.shared.state).opening;
        if opening {
            self.open().await;
        }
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

    /// Names the job's owner and process, with the mark of its start, in its ownership record, before the first drain writes it.
    pub fn name_process(&self, owner: &str, pid: u32, start: Option<String>) {
        let mut fields = lock(&self.shared.fields);
        fields.insert("ownerSessionId".into(), owner.into());
        fields.insert("pid".into(), pid.into());
        fields.extend(start.map(|mark| (PID_START.to_owned(), mark.into())));
    }

    /// Puts the mark of this process's start in the ownership record, beside its id.
    pub(super) fn name_writer(&self, start: String) {
        lock(&self.shared.fields).insert(WRITER_START.into(), start.into());
    }

    /// Adds `fields` to the job's ownership record (`publishShellJobRecord` of a promoted job): the record is written again
    /// with them on the logs' lane, not waited for; one the logs' creation has not written yet is written with them. Held
    /// output goes to its logs from here on.
    pub fn describe(&self, fields: serde_json::Map<String, serde_json::Value>) {
        lock(&self.shared.fields).extend(fields);
        let held = {
            let mut state = lock(&self.shared.state);
            state.opening |= state.held;
            std::mem::replace(&mut state.held, false)
        };
        if held {
            let writer = self.clone();
            drop(mixdog_rt::spawn("shell-log-keep", mixdog_rt::TaskClass::Work, async move { writer.open().await }));
            return;
        }
        self.rewrite();
    }

    fn rewrite(&self) -> Option<mixdog_rt::JobHandle<std::io::Result<()>>> {
        let owner = owner_path(&self.shared.logs[0])?;
        let shared = self.shared.clone();
        self.lane.submit(&CancellationToken::new(), move |_| rewrite_record(&shared, &owner)).ok()
    }

    /// Creates the logs now, after their ownership record with `fields` in it, and waits until they are there.
    pub(super) async fn create(&self, fields: serde_json::Map<String, serde_json::Value>) {
        lock(&self.shared.fields).extend(fields);
        self.open().await;
        self.close(LOG_STALL).await;
    }

    /// The job's owner is about to be told its end: until [`Self::end_told`] the record says the job runs, whatever end is put in
    /// it, so that the next start tells an owner this process did not come to.
    pub(super) fn owe_end(&self) {
        self.shared.untold.store(true, Ordering::Release);
    }

    pub(super) fn end_told(&self) {
        self.shared.untold.store(false, Ordering::Release);
        self.rewrite();
    }

    /// Records in the logs' ownership record that the job has ended, with `end` (how it ended, `completeShellJobRecord`):
    /// nothing writes its logs any more, so the sweep may take them once they have aged. A job whose logs were never
    /// created has no record and gets none. The record is written on the logs' own lane (a stalled disk under the logs
    /// holds no lane a session's save waits on) and waited for at most `deadline`: a mark still queued or writing then is
    /// finished by its lane thread, and the job's end does not wait for it.
    pub async fn mark_finished(&self, deadline: std::time::Duration, end: serde_json::Map<String, serde_json::Value>) {
        lock(&self.shared.fields).extend(end);
        self.shared.ended.store(true, Ordering::Release);
        if self.holds() && !self.shared.tells_running {
            return;
        }
        if let Some(marked) = self.rewrite() {
            let _ = mixdog_rt::time::timeout(deadline, marked).await;
        }
    }

    fn holds(&self) -> bool {
        lock(&self.shared.state).held
    }

    /// A result names the logs: what is held goes to them, waited for at most `deadline`.
    pub async fn keep(&self, deadline: std::time::Duration) {
        if std::mem::replace(&mut lock(&self.shared.state).held, false) {
            self.open().await;
            self.close(deadline).await;
        }
    }

    /// No result names the logs: what is held, and what may still come, is for nobody.
    pub fn discard(&self) {
        let mut state = lock(&self.shared.state);
        if state.held {
            state.discarded = true;
            state.drop_queued();
        }
    }

    /// The job's conversation is deleted: nothing of the job is written from here on. Its files are the caller's to remove.
    pub(super) async fn purge(&self) {
        {
            let mut state = lock(&self.shared.state);
            // Under the state's lock: a drain ends either before it or sees it.
            self.shared.purged.store(true, Ordering::Release);
            state.discarded = true;
            state.drop_queued();
        }
        self.close(LOG_STALL).await;
        let shared = self.shared.clone();
        // A record being written now is written before the caller removes it.
        if let Ok(settled) = self.lane.submit(&CancellationToken::new(), move |_| drop(lock(&shared.record))) {
            let _ = mixdog_rt::time::timeout(LOG_STALL, settled).await;
        }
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
/// queued. The files of a job purged meanwhile go before the drain ends: its caller may have waited no longer.
fn drain(shared: &Shared, exit: DrainExit) {
    if !lock(&shared.state).created {
        create_logs(shared);
        lock(&shared.state).created = true;
    }
    let mut removed = false;
    loop {
        let (batch, stopped) = {
            let mut state = lock(&shared.state);
            if state.queued.is_empty() {
                if shared.purged.load(Ordering::Acquire) && !std::mem::replace(&mut removed, true) {
                    drop(state);
                    remove_own(shared);
                    continue;
                }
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
    let folder = scratch.clone();
    let there = lanes.spawn.submit(cancel, move |lane| CommandTemp::of(lane, &folder).map(|temp| temp.dir()).filter(|dir| dir.is_dir())).ok()?;
    if let Some(dir) = there.await.ok().flatten() {
        return Some(dir);
    }
    let made = lanes.durability.submit(cancel, move |lane| CommandTemp::ensure(lane, &scratch).map(|temp| temp.dir())).ok()?;
    made.await.ok().flatten()
}
