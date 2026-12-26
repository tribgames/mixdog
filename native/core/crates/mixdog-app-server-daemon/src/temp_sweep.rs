//! What Mixdog's own sessions leave to be thrown away, and when it goes.
//!
//! - A session's command TEMP (`<data>/scratch/s.<id>/cmd-temp`, [`mixdog_tools::exec::session_temp_dir`]). A finished
//!   sub-agent's goes whole once the sub-agent rests and nothing of it runs. A conversation's entries go when nothing in
//!   them was touched for a day, then the oldest while the session holds more than 2 GB or all sessions more than 10 GB.
//! - The tool results (`<data>/tool-results`) no stored conversation references, a week old.
//!
//! Each session is judged by itself, whatever the others do: one that runs a turn, a command or a job, or left a process, is
//! skipped and looked at again every minute until it is free. What lies beside `cmd-temp` in a session's folder is kept
//! for as long as the session's record is, as is the whole folder of a session from before `cmd-temp` existed.
//!
//! Entries leave TEMP by a rename while no command of the session can begin, and are deleted after it, so a command that
//! starts meanwhile finds TEMP without them. An entry the system does not let go of (an open file) stays for the next pass.

use std::collections::HashMap;
use std::collections::HashSet;
use std::ffi::OsString;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::SystemTime;

use async_trait::async_trait;
use mixdog_core_api::domain::ownership::Ownership;
use mixdog_core_base::support::on_lane;
use mixdog_core_session::session::SessionDirectory;
use mixdog_protocol::ThreadId;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_store::offload_sources::safe_segment;
use mixdog_store::offload_sources::segment_key;
use mixdog_store::sqlite::SqliteStore;
use mixdog_tools::exec::COMMAND_TEMP;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::TempWatch;
use mixdog_tools::exec::session_scratch_dir;
use tokio_util::sync::CancellationToken;

/// Beside `cmd-temp`: the entries taken out of it, until they are deleted.
const TAKEN_OUT: &str = "cmd-temp.gone";
/// How often a session found in use is looked at again.
const RETRY_EVERY: Duration = Duration::from_secs(60);
const TEMPS_EVERY: Duration = Duration::from_secs(60 * 60);
/// A pass reads the transcript of every session that has old results.
const RESULTS_EVERY: Duration = Duration::from_secs(24 * 60 * 60);
const GB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Copy)]
struct Limits {
    untouched: Duration,
    session_bytes: u64,
    total_bytes: u64,
    results_untouched: Duration,
}

const STANDING: Limits = Limits {
    untouched: Duration::from_secs(24 * 60 * 60),
    session_bytes: 2 * GB,
    total_bytes: 10 * GB,
    results_untouched: Duration::from_secs(7 * 24 * 60 * 60),
};
/// Everything not in use.
const FOR_SPACE: Limits = Limits { untouched: Duration::ZERO, session_bytes: 0, total_bytes: 0, results_untouched: Duration::ZERO };

/// What the sweeps ask of the sessions.
#[async_trait]
pub trait TempSessions: Send + Sync {
    /// The id of every session listed. `Err` when they cannot be read: nothing is swept then.
    async fn known_ids(&self) -> Result<Vec<String>, String>;
    /// Whether the session is a sub-agent's (`sub_agent_retention::member`); `Err` when its record cannot be read.
    async fn is_sub_agent(&self, id: &str) -> Result<bool, String>;
    /// Whether anything of the session may use its files now; `true` when that is not known.
    async fn in_use(&self, id: &str) -> bool;
    /// Looks at the session's TEMP from here on.
    fn watch(&self, id: &str) -> Arc<dyn UnusedTemp>;
    /// Deletes those of `candidates`, results in the folder `segment` of the sessions `owners`, that no stored conversation
    /// references; `false` when the references cannot be known now, of any folder.
    async fn prune_results(&self, segment: &str, owners: &[String], candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool;
}

/// One session's TEMP, watched.
pub trait UnusedTemp: Send + Sync {
    /// Runs `work` while no command of the session can begin; `false`, without running it, when the session is in use or
    /// ran a command since the watch began.
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool;
}

/// [`TempSessions`] of the running core.
pub struct CoreTempSessions {
    pub index: Arc<SqliteStore>,
    pub directory: Arc<SessionDirectory>,
    pub exec: Arc<ExecRuntime>,
    pub terminal: Arc<mixdog_spawn::service::TerminalService>,
    /// The commands an earlier core may have left running, read once; `None` until they were read whole.
    pub earlier: Mutex<Option<Vec<(ThreadId, u32)>>>,
}

/// Whether the command of root process `pid` may still run: the process, or on Unix a member of the group it led.
fn command_alive(pid: u32) -> bool {
    use mixdog_core_session::session::agent_registry::restart::ProcessProbe;
    if crate::os_probe::OsProbe.alive(u64::from(pid)) {
        return true;
    }
    #[cfg(unix)]
    {
        // SAFETY: plain FFI call; signal 0 only checks that a member of the group exists.
        i32::try_from(pid).is_ok_and(|pid| pid > 1 && unsafe { libc::kill(-pid, 0) } == 0)
    }
    #[cfg(not(unix))]
    false
}

impl CoreTempSessions {
    async fn earlier_command_runs(&self, id: &ThreadId) -> bool {
        if lock(&self.earlier).is_none() {
            let Some(commands) = self.exec.earlier_commands(&CancellationToken::new()).await else { return true };
            *lock(&self.earlier) = Some(commands);
        }
        lock(&self.earlier).as_mut().is_none_or(|commands| {
            commands.retain(|(_, pid)| command_alive(*pid));
            commands.iter().any(|(owner, _)| owner == id)
        })
    }
}

struct CoreTemp {
    directory: Arc<SessionDirectory>,
    id: ThreadId,
    watch: TempWatch,
}

impl UnusedTemp for CoreTemp {
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool {
        let ran = self.watch.while_unused(|| {
            let idle = !self.directory.thread_working(&self.id);
            if idle {
                work();
            }
            idle
        });
        ran.unwrap_or(false)
    }
}

#[async_trait]
impl TempSessions for CoreTempSessions {
    async fn known_ids(&self) -> Result<Vec<String>, String> {
        self.index.sweep_session_ids().await.map_err(|error| error.to_string())
    }

    async fn is_sub_agent(&self, id: &str) -> Result<bool, String> {
        let header = self.directory.try_stored_header(&ThreadId::from(id)).await.map_err(|error| format!("{error:?}"))?;
        let header = header.ok_or_else(|| "its record was not read".to_owned())?;
        Ok(mixdog_core_session::session::sub_agent_retention::member(id, &header).is_some())
    }

    async fn in_use(&self, id: &str) -> bool {
        let thread = ThreadId::from(id);
        self.directory.thread_or_its_work_running(&thread).await
            || self.exec.may_use_temp(&thread)
            || self.terminal.tabs().session_tabs(id).iter().any(|tab| tab.running)
            || self.earlier_command_runs(&thread).await
    }

    fn watch(&self, id: &str) -> Arc<dyn UnusedTemp> {
        let id = ThreadId::from(id);
        Arc::new(CoreTemp { directory: self.directory.clone(), watch: self.exec.watch_temp(&id), id })
    }

    async fn prune_results(&self, segment: &str, owners: &[String], candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool {
        let owners: Vec<ThreadId> = owners.iter().map(|id| ThreadId::from(id.as_str())).collect();
        self.directory.prune_stored_tool_results(segment, &owners, candidates, cancel).await
    }
}

/// The sessions that came to rest since the sweeper last looked: a turn's end a minute ago, or an unload.
#[derive(Default)]
pub struct RestedSessions {
    ids: Mutex<HashSet<String>>,
    arrived: tokio::sync::Notify,
}

impl RestedSessions {
    pub fn note(&self, id: &str) {
        lock(&self.ids).insert(id.to_owned());
        self.arrived.notify_one();
    }

    fn take(&self) -> HashSet<String> {
        std::mem::take(&mut *lock(&self.ids))
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One entry directly in a session's TEMP.
struct Entry {
    name: OsString,
    bytes: u64,
    /// The latest change of anything in it.
    touched: SystemTime,
}

/// A session's TEMP after its own rules: what stays in it.
struct Left {
    folder: PathBuf,
    watch: Arc<dyn UnusedTemp>,
    in_use: bool,
    entries: Vec<Entry>,
}

pub struct TempSweeper {
    data_dir: PathBuf,
    lane: MaintenanceIo,
    ownership: Arc<dyn Ownership>,
    /// Off while an earlier version's sessions convert: what their transcripts reference is not known until then.
    migration_ready: Arc<AtomicBool>,
    sessions: Arc<dyn TempSessions>,
    rested: Arc<RestedSessions>,
    /// Sessions whose TEMP was due while they were in use.
    owed: Mutex<HashSet<String>>,
    /// One sweep at a time.
    #[allow(clippy::disallowed_types, reason = "held across a whole sweep, which awaits lane jobs")]
    sweeping: tokio::sync::Mutex<()>,
}

impl TempSweeper {
    #[allow(clippy::disallowed_types, reason = "see TempSweeper::sweeping")]
    pub fn new(
        data_dir: &Path,
        lane: MaintenanceIo,
        ownership: Arc<dyn Ownership>,
        migration_ready: Arc<AtomicBool>,
        sessions: Arc<dyn TempSessions>,
        rested: Arc<RestedSessions>,
    ) -> Self {
        let sweeping = tokio::sync::Mutex::new(());
        Self { data_dir: data_dir.to_path_buf(), lane, ownership, migration_ready, sessions, rested, owed: Mutex::default(), sweeping }
    }

    /// Sweeps until `stop`: rested sub-agents at once, sessions found in use every minute, every TEMP hourly and the tool
    /// results daily, both first once the start has settled.
    pub async fn run(self: Arc<Self>, _started: crate::startup::Started, stop: CancellationToken) {
        let mut temps_due = tokio::time::Instant::now() + crate::session_sweep::CLEANUP_INTERVAL;
        let mut results_due = temps_due;
        let mut tick = mixdog_rt::time::interval_at(tokio::time::Instant::now() + RETRY_EVERY, RETRY_EVERY);
        tick.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = self.rested.arrived.notified() => {
                    self.sweep_rested(&stop).await;
                    continue;
                }
                _ = tick.tick() => {}
            }
            let freed = Arc::new(AtomicU64::new(0));
            let now = tokio::time::Instant::now();
            {
                let _one = self.sweeping.lock().await;
                if now >= temps_due {
                    self.sweep_temps(STANDING, &stop, &freed).await;
                    temps_due = now + TEMPS_EVERY;
                } else {
                    self.sweep_owed(&stop, &freed).await;
                }
                if now >= results_due && self.migration_ready.load(Ordering::Acquire) {
                    self.sweep_results(STANDING, &stop, &freed).await;
                    results_due = now + RESULTS_EVERY;
                }
            }
            let bytes = freed.load(Ordering::Relaxed);
            if bytes > 0 {
                tracing::info!(bytes, "temporary files of sessions were removed");
            }
        }
    }

    /// Frees what the sweeps would, without their age and size limits: everything disposable that is not in use. The bytes
    /// freed, what was freed before `cancel` fired included.
    pub async fn reclaim_for_space(&self, cancel: &CancellationToken) -> u64 {
        let _one = tokio::select! {
            biased;
            () = cancel.cancelled() => return 0,
            one = self.sweeping.lock() => one,
        };
        let freed = Arc::new(AtomicU64::new(0));
        self.sweep_temps(FOR_SPACE, cancel, &freed).await;
        self.sweep_results(FOR_SPACE, cancel, &freed).await;
        freed.load(Ordering::Relaxed)
    }

    async fn sweep_rested(&self, cancel: &CancellationToken) {
        let _one = self.sweeping.lock().await;
        let freed = Arc::new(AtomicU64::new(0));
        for id in self.rested.take() {
            let owed = lock(&self.owed).remove(&id);
            if owed || matches!(self.sessions.is_sub_agent(&id).await, Ok(true)) {
                self.sweep_one(&id, cancel, &freed).await;
            }
        }
    }

    async fn sweep_owed(&self, cancel: &CancellationToken, freed: &Arc<AtomicU64>) {
        let owed = std::mem::take(&mut *lock(&self.owed));
        for id in owed {
            self.sweep_one(&id, cancel, freed).await;
        }
    }

    /// One session's own rules; one in use is owed.
    async fn sweep_one(&self, id: &str, cancel: &CancellationToken, freed: &Arc<AtomicU64>) {
        let Some(folder) = session_scratch_dir(&self.data_dir, id) else { return };
        if self.sessions.in_use(id).await {
            lock(&self.owed).insert(id.to_owned());
        } else {
            self.sweep_session(id, folder, false, STANDING, cancel, freed).await;
        }
    }

    async fn sweep_temps(&self, limits: Limits, cancel: &CancellationToken, freed: &Arc<AtomicU64>) {
        let Ok(ids) = self.sessions.known_ids().await else { return };
        lock(&self.owed).clear();
        let mut sessions = Vec::new();
        for (id, folder) in self.with_temp(ids, cancel).await {
            if cancel.is_cancelled() {
                return;
            }
            let in_use = self.sessions.in_use(&id).await;
            sessions.extend(self.sweep_session(&id, folder, in_use, limits, cancel, freed).await);
        }
        let total: u64 = sessions.iter().flat_map(|left| &left.entries).map(|entry| entry.bytes).sum();
        let mut over = total.saturating_sub(limits.total_bytes);
        let mut idle: Vec<(usize, &Entry)> =
            sessions.iter().enumerate().filter(|(_, left)| !left.in_use).flat_map(|(at, left)| left.entries.iter().map(move |entry| (at, entry))).collect();
        idle.sort_by_key(|(_, entry)| entry.touched);
        let mut going: HashMap<usize, Vec<OsString>> = HashMap::new();
        for (at, entry) in idle {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(entry.bytes);
            going.entry(at).or_default().push(entry.name.clone());
        }
        for (at, names) in going {
            self.free(&sessions[at].folder, sessions[at].watch.clone(), names, cancel, freed).await;
        }
    }

    /// The sessions of `ids` whose TEMP holds anything, or whose entries taken out are not all deleted.
    async fn with_temp(&self, ids: Vec<String>, cancel: &CancellationToken) -> Vec<(String, PathBuf)> {
        let data = self.data_dir.clone();
        let job = move |lane: &InLane<MaintenanceIo>| {
            let holds = |folder: &Path| {
                let temp = folder.join(COMMAND_TEMP);
                (mixdog_statefile::link_below(lane, &data, &temp).is_none()
                    && mixdog_fsio::read_dir(lane, &temp).is_ok_and(|mut entries| entries.next().is_some()))
                    || mixdog_fsio::exists(lane, folder.join(TAKEN_OUT)).unwrap_or(false)
            };
            let folders = ids.into_iter().filter_map(|id| session_scratch_dir(&data, &id).map(|folder| (id, folder)));
            folders.inspect(|_| mixdog_rt::job_progress()).filter(|(_, folder)| holds(folder)).collect()
        };
        on_lane(self.lane, cancel, job).await.unwrap_or_default()
    }

    /// A finished sub-agent's TEMP goes whole; of a conversation's go the entries untouched for `limits.untouched`, then the
    /// oldest over `limits.session_bytes`. Nothing goes of one in use, which is owed. What stays; `None` when nothing can be
    /// said of the session.
    async fn sweep_session(&self, id: &str, folder: PathBuf, in_use: bool, limits: Limits, cancel: &CancellationToken, freed: &Arc<AtomicU64>) -> Option<Left> {
        let whole = if in_use {
            false
        } else {
            match self.sessions.is_sub_agent(id).await {
                Ok(sub_agent) => sub_agent,
                Err(error) => {
                    tracing::debug!(id, error, "a session's TEMP is left: what the session is could not be read");
                    return None;
                }
            }
        };
        let watch = self.sessions.watch(id);
        let (data, temp) = (self.data_dir.clone(), folder.join(COMMAND_TEMP));
        let entries = on_lane(self.lane, cancel, move |lane| entries(lane, &data, &temp, !whole)).await.ok()?;
        if in_use {
            lock(&self.owed).insert(id.to_owned());
            return Some(Left { folder, watch, in_use, entries });
        }
        let (going, staying) = if whole { (entries, Vec::new()) } else { due(entries, limits, mixdog_rt::wall_clock!()) };
        let going = going.into_iter().map(|entry| entry.name).collect();
        if !self.free(&folder, watch.clone(), going, cancel, freed).await {
            lock(&self.owed).insert(id.to_owned());
            return None;
        }
        Some(Left { folder, watch, in_use, entries: staying })
    }

    /// Takes `names` out of the session's TEMP and deletes them, with what an earlier sweep took out and could not delete.
    /// `false` when the session came into use, or this core no longer owns the data directory: nothing was taken out.
    async fn free(&self, folder: &Path, watch: Arc<dyn UnusedTemp>, names: Vec<OsString>, cancel: &CancellationToken, freed: &Arc<AtomicU64>) -> bool {
        let (data, temp, out) = (self.data_dir.clone(), folder.join(COMMAND_TEMP), folder.join(TAKEN_OUT));
        let (ownership, stop, freed) = (self.ownership.clone(), cancel.clone(), freed.clone());
        let job = move |lane: &InLane<MaintenanceIo>| {
            if ownership.revalidate().is_err() {
                return false;
            }
            if !names.is_empty() && !watch.while_unused(&mut || take_out(lane, &data, &temp, &out, &names)) {
                return false;
            }
            remove_folder(lane, &data, &out, &stop, &freed);
            true
        };
        on_lane(self.lane, cancel, job).await.unwrap_or(false)
    }

    async fn sweep_results(&self, limits: Limits, cancel: &CancellationToken, freed: &Arc<AtomicU64>) {
        if !self.migration_ready.load(Ordering::Acquire) {
            return;
        }
        let Ok(ids) = self.sessions.known_ids().await else { return };
        let mut owners: HashMap<String, Vec<String>> = HashMap::new();
        for id in ids {
            owners.entry(segment_key(&safe_segment(&id))).or_default().push(id);
        }
        let (data, untouched) = (self.data_dir.clone(), limits.results_untouched);
        let Ok(folders) = on_lane(self.lane, cancel, move |lane| old_results(lane, &data, untouched)).await else { return };
        for (segment, files) in folders {
            if cancel.is_cancelled() || self.ownership.revalidate().is_err() {
                return;
            }
            let owners = owners.get(&segment_key(&segment)).map(Vec::as_slice).unwrap_or_default();
            let candidates = files.iter().map(|(path, _)| path.clone()).collect();
            let known = self.sessions.prune_results(&segment, owners, candidates, cancel).await;
            let gone = move |lane: &InLane<MaintenanceIo>| -> u64 {
                files.iter().filter(|(path, _)| matches!(mixdog_fsio::exists(lane, path), Ok(false))).map(|(_, bytes)| *bytes).sum()
            };
            freed.fetch_add(on_lane(self.lane, &CancellationToken::new(), gone).await.unwrap_or(0), Ordering::Relaxed);
            if !known {
                return;
            }
        }
    }
}

/// The entries of a conversation's TEMP that go, and those that stay.
fn due(mut entries: Vec<Entry>, limits: Limits, now: SystemTime) -> (Vec<Entry>, Vec<Entry>) {
    entries.sort_by_key(|entry| entry.touched);
    let mut held: u64 = entries.iter().map(|entry| entry.bytes).sum();
    entries.into_iter().partition(|entry| {
        let goes = now.duration_since(entry.touched).unwrap_or_default() >= limits.untouched || held > limits.session_bytes;
        if goes {
            held -= entry.bytes;
        }
        goes
    })
}

/// The latest change the system tells of: a file unpacked or copied with an old modification time is as new as its creation.
fn changed_at(meta: &std::fs::Metadata) -> SystemTime {
    let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let created = meta.created().unwrap_or(SystemTime::UNIX_EPOCH);
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::MetadataExt;
        created.max(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(meta.ctime()).unwrap_or(0)))
    };
    modified.max(created)
}

/// The bytes the removal of this name frees: none of a link, or while the file has another name.
fn freed_by(meta: &std::fs::Metadata) -> u64 {
    if !meta.is_file() {
        return 0;
    }
    #[cfg(unix)]
    if std::os::unix::fs::MetadataExt::nlink(meta) > 1 {
        return 0;
    }
    meta.len()
}

/// Whether something is mounted at or below `path` (real path); `true` when the mounts cannot be told.
fn mounted(mounts: Option<&[PathBuf]>, path: &Path) -> bool {
    mounts.is_none_or(|mounts| mounts.iter().any(|point| point.starts_with(path)))
}

/// The entries of `temp`, with their size and latest change where `measured`. None through a link, and none that something is
/// mounted in.
fn entries(lane: &InLane<MaintenanceIo>, data: &Path, temp: &Path, measured: bool) -> Vec<Entry> {
    if mixdog_statefile::link_below(lane, data, temp).is_some() {
        return Vec::new();
    }
    let (Ok(real), Ok(listed)) = (mixdog_fsio::canonicalize(lane, temp), mixdog_fsio::read_dir(lane, temp)) else { return Vec::new() };
    let mounts = mixdog_workspace::localfs::mount_points();
    let mut found = Vec::new();
    for entry in listed.flatten() {
        let name = entry.file_name();
        if mounted(mounts.as_deref(), &real.join(&name)) {
            continue;
        }
        let (bytes, touched) = if measured { measure(lane, entry.path()) } else { (0, SystemTime::UNIX_EPOCH) };
        found.push(Entry { name, bytes, touched });
    }
    found
}

/// The size of `path` and all below it, links not followed, and the latest change of any of it: now, where part of it cannot be
/// read.
fn measure(lane: &InLane<MaintenanceIo>, path: PathBuf) -> (u64, SystemTime) {
    let (mut bytes, mut touched) = (0u64, SystemTime::UNIX_EPOCH);
    let mut unread = vec![path];
    while let Some(path) = unread.pop() {
        mixdog_rt::job_progress();
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else {
            touched = mixdog_rt::wall_clock!();
            continue;
        };
        touched = touched.max(changed_at(&meta));
        if !meta.is_dir() {
            bytes = bytes.saturating_add(meta.len());
            continue;
        }
        match mixdog_fsio::read_dir(lane, &path) {
            Ok(entries) => unread.extend(entries.flatten().map(|entry| entry.path())),
            Err(_) => touched = mixdog_rt::wall_clock!(),
        }
    }
    (bytes, touched)
}

/// Moves `names` from `temp` to `out`. One that cannot move is in use or was mounted on: it stays.
fn take_out(lane: &InLane<MaintenanceIo>, data: &Path, temp: &Path, out: &Path, names: &[OsString]) {
    let _ = mixdog_fsio::create_dir(lane, out);
    if [temp, out].into_iter().any(|folder| mixdog_statefile::link_below(lane, data, folder).is_some()) {
        return;
    }
    let Ok(real) = mixdog_fsio::canonicalize(lane, temp) else { return };
    let mounts = mixdog_workspace::localfs::mount_points();
    for name in names.iter().filter(|name| !mounted(mounts.as_deref(), &real.join(name))) {
        mixdog_rt::job_progress();
        let _ = mixdog_fsio::rename(lane, temp.join(name), out.join(uuid::Uuid::now_v7().simple().to_string()));
    }
}

/// Removes `dir`, a folder under `data`, and all it holds; whether it is gone. A link, `dir` itself included, is removed and what
/// it leads to left alone; nothing is removed through a link on the way to `dir`, or where something is mounted below it. What
/// cannot be removed is passed over and the rest goes.
pub(crate) fn remove_folder(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path, stop: &CancellationToken, freed: &AtomicU64) -> bool {
    let unlink = |path: &Path| mixdog_fsio::remove_file(lane, path).or_else(|_| mixdog_fsio::remove_dir(lane, path)).is_ok();
    match mixdog_statefile::link_below(lane, data, dir) {
        Some(link) if link == dir && mixdog_fsio::is_symlink(lane, dir) => return unlink(dir),
        Some(_) => return false,
        None => {}
    }
    let Ok(real) = mixdog_fsio::canonicalize(lane, dir) else { return false };
    if mounted(mixdog_workspace::localfs::mount_points().as_deref(), &real) {
        return false;
    }
    // Each folder comes up twice: to remove what it holds, then, everything pushed after it done, to be removed itself, with
    // the bytes of its files that would not go one by one.
    let mut folders: Vec<(PathBuf, Option<u64>)> = vec![(dir.to_path_buf(), None)];
    while let Some((path, visited)) = folders.pop() {
        mixdog_rt::job_progress();
        if stop.is_cancelled() {
            return false;
        }
        if let Some(refused) = visited {
            // Windows refuses a read-only file by itself, not as part of its folder; clearing the attribute would clear it on
            // the file's other hard links too.
            let removed = if cfg!(windows) { mixdog_fsio::remove_dir_all(lane, &path) } else { mixdog_fsio::remove_dir(lane, &path) };
            if removed.is_ok() {
                freed.fetch_add(refused, Ordering::Relaxed);
            }
            continue;
        }
        #[cfg(unix)]
        {
            // A read-only folder (a Go module cache) lets nothing in it go.
            use std::os::unix::fs::PermissionsExt;
            let _ = mixdog_fsio::set_permissions(lane, &path, std::fs::Permissions::from_mode(0o700));
        }
        let Ok(listed) = mixdog_fsio::read_dir(lane, &path) else { continue };
        let (mut below, mut refused) = (Vec::new(), 0u64);
        for entry in listed.flatten() {
            mixdog_rt::job_progress();
            if stop.is_cancelled() {
                return false;
            }
            let path = entry.path();
            let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
            if meta.is_dir() {
                below.push((path, None));
            } else if unlink(&path) {
                freed.fetch_add(freed_by(&meta), Ordering::Relaxed);
            } else {
                refused = refused.saturating_add(freed_by(&meta));
            }
        }
        folders.push((path, Some(refused)));
        folders.append(&mut below);
    }
    matches!(mixdog_fsio::exists(lane, dir), Ok(false))
}

/// The results of each folder of `<data>/tool-results` unchanged for `untouched`, with their size. Only the files a session's
/// results are, in folders named as sessions' are.
fn old_results(lane: &InLane<MaintenanceIo>, data: &Path, untouched: Duration) -> Vec<(String, Vec<(PathBuf, u64)>)> {
    let root = data.join("tool-results");
    let now = mixdog_rt::wall_clock!();
    let mut found = Vec::new();
    for segment in mixdog_statefile::list_dir(lane, &root).unwrap_or_default() {
        let folder = root.join(&segment);
        if safe_segment(&segment) != segment || mixdog_statefile::link_below(lane, data, &folder).is_some() {
            continue;
        }
        let Ok(listed) = mixdog_fsio::read_dir(lane, &folder) else { continue };
        let old = |path: &Path| {
            mixdog_rt::job_progress();
            let meta = mixdog_fsio::symlink_metadata(lane, path).ok().filter(std::fs::Metadata::is_file)?;
            (now.duration_since(changed_at(&meta)).unwrap_or_default() >= untouched).then_some(meta.len())
        };
        let results = listed.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|extension| extension == "txt"));
        let files: Vec<(PathBuf, u64)> = results.filter_map(|path| old(&path).map(|bytes| (path, bytes))).collect();
        if !files.is_empty() {
            found.push((segment, files));
        }
    }
    found
}

#[cfg(test)]
#[path = "temp_sweep_tests.rs"]
mod tests;
