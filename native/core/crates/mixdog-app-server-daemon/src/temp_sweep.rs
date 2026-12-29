//! What Mixdog's own sessions leave to be thrown away, and when it goes.
//!
//! - The TEMP of a session's commands ([`CommandTemp`]). A finished sub-agent's goes whole once its parent ended a turn that
//!   could read the report. A conversation's entries go when nothing in them changed for a day, then the oldest while the
//!   session holds more than 2 GB or all sessions at rest more than 10 GB, but for these two limits none that changed in the
//!   last two hours. A low disk only makes the next sweep come at once: a conversation finds its files there for the day.
//! - The tool results (`<data>/tool-results`) no stored conversation references.
//! - The office previews (`<data>/previews`), a folder per office session, which a render makes again: those nothing in changed
//!   for a week, then the oldest while they hold more than 256 MB.
//! - The folders of earlier versions nothing reads any more ([`RETIRED`]), a few files a minute until they are gone.
//!
//! Each session is judged by itself, whatever the others do: one that runs a turn, a command or a job, or left a process, is
//! skipped, counts towards no limit, and is looked at again every minute until it is free. What lies beside TEMP in a
//! session's folder, all of it for one from before the two were told apart, is kept for as long as the session's record is; of
//! a finished sub-agent's only documents and what its answers or those above it name ([`aside`]).
//!
//! What a session's TEMP holds is judged and taken out as one step: nothing goes when a command, a turn or a terminal of the
//! session ran at any moment between the two. Entries leave TEMP by a rename while no command of the session can begin, and
//! are deleted after it. An entry the system does not let go of (an open file) stays for the next pass.

use std::collections::BTreeMap;
use std::collections::HashMap;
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
use mixdog_core_base::support::on_lane_wait as on_lane;
use mixdog_core_session::session::SessionDirectory;
use mixdog_fsio::space::GIB;
use mixdog_protocol::ThreadId;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_statefile::Last;
use mixdog_store::offload_sources::safe_segment;
use mixdog_store::offload_sources::segment_key;
use mixdog_store::sqlite::DbError;
use mixdog_store::sqlite::SessionLog;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::tool_results::is_result;
use mixdog_tools::exec::CommandTemp;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::TempWatch;
use mixdog_tools::exec::lies_in_scratch;
use mixdog_tools::exec::session_scratch_dir;
use mixdog_workspace::removal::freed_by;
use mixdog_workspace::removal::mounted;
pub(crate) use mixdog_workspace::removal::remove_folder;
pub(crate) use mixdog_workspace::removal::remove_if_empty;
use tokio_util::sync::CancellationToken;

/// The messages one lane job reads of a conversation.
const SAID_PORTION: usize = 256;
/// How often a session found in use is looked at again.
const RETRY_EVERY: Duration = Duration::from_secs(60);
/// How often a sub-agent whose parent has not read its report yet is.
const PARENT_EVERY: Duration = Duration::from_secs(5 * 60);
const TEMPS_EVERY: Duration = Duration::from_secs(60 * 60);
/// A pass reads the transcript of every session that has results: starts of the app do not bring it forward
/// ([`TempSweeper::results_mark`]).
const RESULTS_EVERY: Duration = Duration::from_secs(24 * 60 * 60);

#[derive(Clone, Copy)]
struct Limits {
    untouched: Duration,
    session_bytes: u64,
    total_bytes: u64,
    /// What changed within this is not taken for a limit of size.
    quota_rest: Duration,
    previews_untouched: Duration,
    previews_bytes: u64,
}

const STANDING: Limits = Limits {
    untouched: Duration::from_secs(24 * 60 * 60),
    session_bytes: 2 * GIB,
    total_bytes: 10 * GIB,
    quota_rest: Duration::from_secs(2 * 60 * 60),
    previews_untouched: Duration::from_secs(7 * 24 * 60 * 60),
    previews_bytes: GIB / 4,
};

/// Shell output and the line index of files read, as the Node runtime kept them. No version since it writes or reads either.
const RETIRED: [&str; 2] = ["shell-output", "read-range-index"];
/// The files of them one lane job deletes, and the jobs of a minute: there may be over a hundred thousand.
const RETIRED_STEP: usize = 500;
const RETIRED_STEPS: usize = 4;
/// What is deleted here nobody works with or needs; whose the data folder is, the last check asks itself.
const UNNEEDED: Last = Last { unused: true, unchanged: true, allowed: true };

/// One pass: its limits, the time it judges ages at, the bytes it freed, and whether something could not be asked.
#[derive(Clone)]
struct Pass {
    limits: Limits,
    now: SystemTime,
    cancel: CancellationToken,
    freed: Arc<AtomicU64>,
    untold: Arc<AtomicBool>,
}

impl Pass {
    fn new(limits: Limits, cancel: &CancellationToken) -> Self {
        Self { limits, now: mixdog_rt::wall_clock!(), cancel: cancel.clone(), freed: Arc::default(), untold: Arc::default() }
    }

    /// `answer`, noted when there is none.
    fn told<R, E>(&self, answer: Result<R, E>) -> Option<R> {
        self.untold.fetch_or(answer.is_err(), Ordering::Relaxed);
        answer.ok()
    }

    fn freed(&self) -> u64 {
        self.freed.load(Ordering::Relaxed)
    }
}

/// Whose TEMP it is.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Standing {
    Conversation,
    /// A sub-agent (`sub_agent_retention::member`): whether every parent it has ended a turn after its last one and has none to
    /// come.
    Agent {
        heard: bool,
    },
}

/// The sessions this process has, stored or not: those open, being opened or being started, and the owners of its commands.
pub type HeldSessions = Arc<dyn Fn() -> Vec<String> + Send + Sync>;

/// Every session there is, for whoever asks whose a folder is: what `held` tells and all that are stored. A folder listed
/// before this is asked and named by none of them is nobody's: a session is held from before its first file until it is stored.
/// `Err` when the store cannot be read whole.
pub async fn known_ids(held: &HeldSessions, index: &SqliteStore) -> Result<Vec<String>, String> {
    let mut ids = held();
    ids.extend(index.sweep_session_ids().await.map_err(|error| error.to_string())?);
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}

/// What the sweeps ask of the sessions.
#[async_trait]
pub trait TempSessions: Send + Sync {
    /// [`known_ids`]. `Err` when they cannot be read: nothing is swept then.
    async fn known_ids(&self) -> Result<Vec<String>, String>;
    /// `Err` when the session's record cannot be read.
    async fn standing(&self, id: &str) -> Result<Standing, String>;
    /// When the sub-agent `id` last did anything. `Err` when that cannot be read.
    async fn last_worked(&self, id: &str) -> Result<SystemTime, String>;
    /// Every conversation above the sub-agent `id`, and when it was made. `Err` when none is known, one cannot be told or is gone,
    /// or one of them had no chance yet to read what was reported to it.
    async fn above(&self, id: &str) -> Result<(Vec<String>, SystemTime), String>;
    /// The record of conversation `id` before which nothing was said after `since`.
    async fn began(&self, id: &str, since: SystemTime) -> Result<u64, String>;
    /// A portion of what conversation `id` said and showed from the record `from` on. `Err` when any of it cannot be read.
    async fn said(&self, id: &str, from: u64) -> Result<Said, String>;
    /// Whether anything of the session may use its files now; `true` when that is not known.
    async fn in_use(&self, id: &str) -> bool;
    /// Looks at the session's TEMP from here on.
    fn watch(&self, id: &str) -> Arc<dyn UnusedTemp>;
    /// Deletes those of `candidates`, results of session `own`, that no stored conversation references; `listed`: the session is
    /// stored. `false` when the references cannot be known now, of any session.
    async fn prune_results(&self, own: &str, listed: bool, candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool;
}

/// What [`TempSessions::said`] read.
#[derive(Clone, Default)]
pub struct Said {
    /// Names the log the records are counted in.
    pub log: String,
    pub texts: Vec<Arc<str>>,
    /// The record to read on from; none where this was all of it.
    pub next: u64,
    pub whole: bool,
}

/// One session's TEMP, watched.
pub trait UnusedTemp: Send + Sync {
    /// Runs `work` while no command of the session can begin; `false`, without running it, when the session is in use or a
    /// command, a turn or a terminal of it ran since the watch began.
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool;
    /// [`Self::while_unused`] of a session that is closed: `look` runs while no command can begin, and where it answers `true`
    /// `work` at once after it, while the session cannot be opened either, so that no turn of it can begin.
    fn while_closed(&self, look: &mut dyn FnMut() -> bool, work: &mut dyn FnMut()) -> bool;
}

/// [`TempSessions`] of the running core.
pub struct CoreTempSessions {
    pub lane: MaintenanceIo,
    pub index: Arc<SqliteStore>,
    pub held: HeldSessions,
    pub directory: Arc<SessionDirectory>,
    pub exec: Arc<ExecRuntime>,
    pub terminal: Arc<mixdog_spawn::service::TerminalService>,
    pub ownership: Arc<dyn Ownership>,
    /// The commands an earlier core may have left running, read once; `None` until they were read whole.
    pub earlier: Mutex<Option<Vec<(ThreadId, u32, String)>>>,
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
        let answered = i32::try_from(pid).is_ok_and(|pid| pid > 1 && unsafe { libc::kill(-pid, 0) } == 0);
        // A group of another user's processes may not be signalled: it is there.
        answered || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
    #[cfg(not(unix))]
    false
}

/// What a `message` of the model says, and what it shows.
fn told_in(message: &serde_json::Value) -> Vec<Arc<str>> {
    let calls = message.get("toolCalls").and_then(serde_json::Value::as_array).into_iter().flatten();
    let shown = calls.filter_map(|call| {
        let (name, input) = mixdog_protocol::tool_visibility::call_display_identity(call.get("name")?.as_str()?, call.get("arguments"));
        input.filter(|_| name == "visualize").map(|input| input.to_string())
    });
    let text = message.get("content").map(mixdog_store::session_text::session_message_text);
    text.into_iter().chain(shown).filter(|text| !text.is_empty()).map(Arc::from).collect()
}

impl CoreTempSessions {
    async fn read_log<T: Send + 'static>(&self, id: &str, read: impl FnOnce(&mut SessionLog) -> Result<T, DbError> + Send + 'static) -> Result<T, String> {
        let (index, id) = (self.index.clone(), id.to_owned());
        let read = move |lane: &InLane<MaintenanceIo>| read(&mut index.log_on_lane(lane, &id));
        on_lane(self.lane, &CancellationToken::new(), read).await.map_err(|error| format!("{error:?}"))?.map_err(|error| error.to_string())
    }

    async fn earlier_command_runs(&self, id: &ThreadId) -> bool {
        if lock(&self.earlier).is_none() {
            let Some(commands) = self.exec.earlier_commands(&command_alive, &CancellationToken::new()).await else { return true };
            *lock(&self.earlier) = Some(commands);
        }
        lock(&self.earlier).as_mut().is_none_or(|commands| {
            commands.retain(|(_, pid, _)| command_alive(*pid));
            commands.iter().any(|(owner, _, cwd)| owner == id || lies_in_scratch(cwd, id))
        })
    }
}

struct CoreTemp {
    directory: Arc<SessionDirectory>,
    terminal: Arc<mixdog_spawn::service::TerminalService>,
    id: ThreadId,
    commands: TempWatch,
    /// The version of the session's log as the watch began, which any turn since moves; `None` while it was written.
    log: Option<u64>,
    tabs: Vec<Tab>,
}

/// A terminal tab of the session, how much it had printed and whether its shell ended.
type Tab = (mixdog_spawn::terminal::SessionTab, Option<(u64, bool)>);

fn tabs_of(terminal: &mixdog_spawn::service::TerminalService, id: &ThreadId) -> Vec<Tab> {
    let tabs = terminal.tabs();
    let printed = |id: &str| tabs.subscribe_output(id).map(|output| *output.borrow());
    tabs.session_tabs(id.as_str()).into_iter().map(|tab| (tab.clone(), printed(&tab.id))).collect()
}

impl CoreTemp {
    fn watch(exec: &Arc<ExecRuntime>, terminal: &Arc<mixdog_spawn::service::TerminalService>, directory: &Arc<SessionDirectory>, id: ThreadId) -> Self {
        Self {
            commands: exec.watch_temp(&id),
            log: mixdog_store::log_epoch::settled(id.as_str()),
            tabs: tabs_of(terminal, &id),
            directory: directory.clone(),
            terminal: terminal.clone(),
            id,
        }
    }

    /// Whether no terminal of the session runs or did anything since the watch began.
    fn terminals_rest(&self) -> bool {
        let tabs = tabs_of(&self.terminal, &self.id);
        tabs == self.tabs && !tabs.iter().any(|(tab, _)| tab.running)
    }
}

impl UnusedTemp for CoreTemp {
    fn while_unused(&self, work: &mut dyn FnMut()) -> bool {
        let ran = self.commands.while_unused(|| {
            let still = self.log.is_some()
                && mixdog_store::log_epoch::settled(self.id.as_str()) == self.log
                && !self.directory.thread_working(&self.id)
                && self.terminals_rest();
            if still {
                work();
            }
            still
        });
        ran.unwrap_or(false)
    }

    fn while_closed(&self, look: &mut dyn FnMut() -> bool, work: &mut dyn FnMut()) -> bool {
        let ran = self.commands.while_unused(|| {
            self.terminals_rest() && look() && self.terminals_rest() && self.log.is_some_and(|log| self.directory.while_closed(&self.id, log, work))
        });
        ran.unwrap_or(false)
    }
}

#[async_trait]
impl TempSessions for CoreTempSessions {
    async fn known_ids(&self) -> Result<Vec<String>, String> {
        known_ids(&self.held, &self.index).await
    }

    async fn standing(&self, id: &str) -> Result<Standing, String> {
        use mixdog_core_session::session::sub_agent_retention::member;
        use mixdog_core_session::session::turn_ended_at;
        let header = self.directory.try_stored_header(&ThreadId::from(id)).await.map_err(|error| format!("{error:?}"))?;
        let header = header.ok_or_else(|| "its record was not read".to_owned())?;
        let Some(agent) = member(id, &header) else { return Ok(Standing::Conversation) };
        let ended = agent.last_active.max(turn_ended_at(&header));
        let mut heard = true;
        for parent in &agent.parent_ids {
            heard = heard && self.directory.heard_by(&ThreadId::from(parent.as_str()), ended).await;
        }
        Ok(Standing::Agent { heard })
    }

    async fn last_worked(&self, id: &str) -> Result<SystemTime, String> {
        use mixdog_core_session::session::sub_agent_retention::activity_at;
        use mixdog_core_session::session::turn_ended_at;
        let header = self.directory.try_stored_header(&ThreadId::from(id)).await.map_err(|error| format!("{error:?}"))?;
        let header = header.ok_or_else(|| "its record was not read".to_owned())?;
        let at = activity_at(&header).max(turn_ended_at(&header));
        if at > 0.0 && at.is_finite() { Ok(SystemTime::UNIX_EPOCH + Duration::from_millis(at as u64)) } else { Err("its record tells no time".to_owned()) }
    }

    async fn above(&self, id: &str) -> Result<(Vec<String>, SystemTime), String> {
        use mixdog_core_session::session::sub_agent_retention::made_at;
        use mixdog_core_session::session::sub_agent_retention::member;
        use mixdog_core_session::session::turn_ended_at;
        let mut made = None;
        let mut above = vec![id.to_owned()];
        let mut at = 0;
        while let Some(id) = above.get(at).cloned() {
            let header = self.directory.try_stored_header(&ThreadId::from(id.as_str())).await.map_err(|error| format!("{error:?}"))?;
            let header = header.ok_or_else(|| format!("{id} is gone"))?;
            made.get_or_insert_with(|| made_at(&header));
            if let Some(agent) = member(&id, &header) {
                if agent.parent_ids.is_empty() {
                    return Err(format!("no conversation above {id} is known"));
                }
                let ended = agent.last_active.max(turn_ended_at(&header));
                for parent in agent.parent_ids {
                    if !self.directory.heard_by(&ThreadId::from(parent.as_str()), ended).await {
                        return Err(format!("{parent} has not read the report of {id}"));
                    }
                    if !above.contains(&parent) {
                        above.push(parent);
                    }
                }
            }
            at += 1;
        }
        above.remove(0);
        Ok((above, SystemTime::UNIX_EPOCH + Duration::from_millis(made.unwrap_or_default() as u64)))
    }

    async fn began(&self, id: &str, since: SystemTime) -> Result<u64, String> {
        // Answers once the index holds all that was written.
        self.directory.transcript_tail_items(&ThreadId::from(id), 1).await.map_err(|error| format!("{error:?}"))?;
        let since = since.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis() as u64;
        // The names of turns sort by the time they began.
        let turn = uuid::Builder::from_unix_timestamp_millis(since, &[0; 10]).into_uuid().to_string();
        let dated = |turn: &str| uuid::Uuid::parse_str(turn).is_ok_and(|turn| turn.get_version_num() == 7);
        self.read_log(id, move |log| log.turn_by(&turn, dated)).await
    }

    async fn said(&self, id: &str, from: u64) -> Result<Said, String> {
        let read = move |log: &mut SessionLog| {
            let Some((name, written)) = log.written(from, SAID_PORTION)? else { return Ok(None) };
            let mut said = Said { log: name, next: from, whole: written.len() < SAID_PORTION, texts: Vec::new() };
            for at in written {
                said.next = at.ordinal() + 1;
                let message = log.read(at);
                if message.is_null() {
                    return Ok(None);
                }
                said.texts.extend(told_in(&message));
            }
            Ok(Some(said))
        };
        self.read_log(id, read).await?.ok_or_else(|| "a message is kept apart or damaged".to_owned())
    }

    async fn in_use(&self, id: &str) -> bool {
        let thread = ThreadId::from(id);
        self.directory.goes_on(&thread).await
            || self.exec.may_use_temp(&thread)
            || self.terminal.tabs().session_tabs(id).iter().any(|tab| tab.running)
            || self.earlier_command_runs(&thread).await
    }

    fn watch(&self, id: &str) -> Arc<dyn UnusedTemp> {
        Arc::new(CoreTemp::watch(&self.exec, &self.terminal, &self.directory, ThreadId::from(id)))
    }

    async fn prune_results(&self, own: &str, listed: bool, candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool {
        let ownership = self.ownership.clone();
        let ours = Arc::new(move || ownership.revalidate().is_ok());
        self.directory.prune_stored_tool_results(&ThreadId::from(own), listed, candidates, ours, cancel).await
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One entry directly in a session's TEMP.
struct Entry {
    name: OsString,
    bytes: u64,
    /// The latest of any change in it and of its arrival in TEMP, as the file system tells: the order entries go in.
    changed: SystemTime,
    /// That, or the first sweep that saw it when later: what its age counts from.
    touched: SystemTime,
}

/// What a session's TEMP holds.
#[derive(Default)]
struct Held {
    entries: Vec<Entry>,
    /// Entries part of which cannot be read: they stay.
    unmeasured: usize,
}

/// A conversation's TEMP after its own rules: what stays in it.
struct Left {
    id: String,
    folder: PathBuf,
    watch: Arc<dyn UnusedTemp>,
    entries: Vec<Entry>,
}

pub struct TempSweeper {
    data_dir: PathBuf,
    lane: MaintenanceIo,
    ownership: Arc<dyn Ownership>,
    /// Off while an earlier version's sessions convert: what their transcripts reference is not known until then.
    migration_ready: Arc<AtomicBool>,
    sessions: Arc<dyn TempSessions>,
    /// Sessions whose TEMP could not be judged yet, and when each is looked at again.
    owed: Mutex<HashMap<String, tokio::time::Instant>>,
    aside: aside::Aside,
    /// One sweep at a time.
    #[allow(clippy::disallowed_types, reason = "held across a whole sweep, which awaits lane jobs")]
    sweeping: tokio::sync::Mutex<()>,
}

/// The sweeper as the low-disk check calls it: waited for until the core serves, since an answer of nothing freed would keep
/// the check from asking again until some session worked.
pub struct LateTemps(pub tokio::sync::watch::Receiver<Option<Arc<TempSweeper>>>, pub Arc<crate::storage::Work>);

#[async_trait]
impl mixdog_core_base::disk_watch::Reclaim for LateTemps {
    async fn reclaim_for_space(&self, cancel: &CancellationToken) -> Option<u64> {
        let (mut bound, stop) = (self.0.clone(), self.1.stop.child_token());
        let reclaim = self.1.during(async {
            let sweeper = tokio::select! {
                biased;
                () = stop.cancelled() => return Some(0),
                bound = bound.wait_for(Option::is_some) => bound.ok().and_then(|sweeper| sweeper.clone()),
            };
            match sweeper {
                Some(sweeper) => sweeper.reclaim_for_space(&stop).await,
                None => Some(0),
            }
        });
        let mut reclaim = std::pin::pin!(reclaim);
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                stop.cancel();
                reclaim.await
            }
            freed = &mut reclaim => freed,
        }
    }
}

impl TempSweeper {
    #[allow(clippy::disallowed_types, reason = "see TempSweeper::sweeping")]
    pub fn new(data_dir: &Path, lane: MaintenanceIo, ownership: Arc<dyn Ownership>, migration_ready: Arc<AtomicBool>, sessions: Arc<dyn TempSessions>) -> Self {
        let sweeping = tokio::sync::Mutex::new(());
        Self { data_dir: data_dir.to_path_buf(), lane, ownership, migration_ready, sessions, owed: Mutex::default(), aside: aside::Aside::default(), sweeping }
    }

    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn sessions(&self) -> &Arc<dyn TempSessions> {
        &self.sessions
    }

    /// Sweeps until `stop`: every TEMP hourly, those that could not be judged then when they are due, and daily the tool results
    /// along with them, all first once the start has settled.
    pub async fn run(self: Arc<Self>, _started: crate::startup::Started, stop: CancellationToken) {
        let mut temps_due = tokio::time::Instant::now() + crate::session_sweep::CLEANUP_INTERVAL;
        let mut tick = mixdog_rt::time::interval_at(tokio::time::Instant::now() + RETRY_EVERY, RETRY_EVERY);
        tick.set_missed_tick_behavior(mixdog_rt::time::MissedTickBehavior::Delay);
        let mut retired = false;
        loop {
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                _ = tick.tick() => {}
            }
            let pass = Pass::new(STANDING, &stop);
            let now = tokio::time::Instant::now();
            {
                let _one = self.sweeping.lock().await;
                if now >= temps_due {
                    self.sweep_standing(&pass).await;
                    temps_due = now + TEMPS_EVERY;
                } else {
                    self.sweep_owed(&pass).await;
                }
                self.sweep_aside(true, &pass).await;
            }
            for _ in 0..RETIRED_STEPS {
                retired = retired || self.retire(RETIRED_STEP, &pass).await;
            }
            let bytes = pass.freed();
            if bytes > 0 {
                tracing::info!(bytes, "files no longer needed were removed");
            }
        }
    }

    /// Every TEMP, and the results where a day went by since they were swept.
    async fn sweep_standing(&self, pass: &Pass) {
        let results = self.results_due(pass).await;
        if self.sweep(results, pass).await {
            let (mark, now, ownership) = (self.results_mark(), mixdog_rt::time::epoch_ms(pass.now).to_string(), self.ownership.clone());
            let marked = on_lane(self.lane, &pass.cancel, move |lane| {
                if ownership.revalidate().is_err() {
                    return Ok(());
                }
                mark.parent().map_or(Ok(()), |folder| mixdog_statefile::create_dir_all(lane, folder))?;
                mixdog_statefile::write_file(lane, &mark, now.as_bytes(), &mixdog_statefile::Opts::default()).map(drop).map_err(std::io::Error::other)
            });
            if let Ok(Err(error)) = marked.await {
                tracing::warn!(%error, "when the tool results were swept was not kept");
            }
        }
    }

    /// When the results were last swept, in epoch ms.
    fn results_mark(&self) -> PathBuf {
        self.data_dir.join("storage").join("results-swept")
    }

    async fn results_due(&self, pass: &Pass) -> bool {
        let mark = self.results_mark();
        let read = on_lane(self.lane, &pass.cancel, move |lane| mixdog_fsio::read_to_string(lane, &mark).ok()).await.ok().flatten();
        let swept = read.and_then(|at| Some(SystemTime::UNIX_EPOCH + Duration::from_millis(at.trim().parse().ok()?)));
        // A clock that was set back does not put it off.
        swept.is_none_or(|at| pass.now.duration_since(at).map_or(true, |since| since >= RESULTS_EVERY))
    }

    /// Frees what the sweeps would, now. The bytes freed, what was freed before `cancel` fired included; `None` when that is nothing
    /// and something could not be asked.
    pub async fn reclaim_for_space(&self, cancel: &CancellationToken) -> Option<u64> {
        let _one = tokio::select! {
            biased;
            () = cancel.cancelled() => return Some(0),
            one = self.sweeping.lock() => one,
        };
        let pass = Pass::new(STANDING, cancel);
        self.sweep(true, &pass).await;
        self.sweep_aside(false, &pass).await;
        Some(pass.freed()).filter(|freed| *freed > 0 || !pass.untold.load(Ordering::Relaxed))
    }

    fn owe(&self, id: &str, wait: Duration) {
        lock(&self.owed).insert(id.to_owned(), tokio::time::Instant::now() + wait);
    }

    async fn sweep_owed(&self, pass: &Pass) {
        let now = tokio::time::Instant::now();
        let due: Vec<String> = lock(&self.owed).extract_if(|_, at| *at <= now).map(|(id, _)| id).collect();
        for id in due {
            if let Some(folder) = session_scratch_dir(&self.data_dir, &id) {
                self.sweep_session(id, folder, pass).await;
            }
        }
    }

    /// Deletes up to `step` files of the [`RETIRED`] folders. Whether that is over with, for this run of the app: they are gone, or
    /// what is left does not go.
    async fn retire(&self, step: usize, pass: &Pass) -> bool {
        let (data, cancel, freed) = (self.data_dir.clone(), pass.cancel.clone(), pass.freed.clone());
        let job = move |lane: &InLane<MaintenanceIo>| {
            for folder in RETIRED.map(|name| data.join(name)) {
                if remove_some(lane, &data, &folder, step, &cancel, &freed) {
                    return false;
                }
            }
            true
        };
        on_lane(self.lane, &pass.cancel, job).await.unwrap_or(false)
    }

    async fn sweep_previews(&self, pass: &Pass) {
        let (data, asked) = (self.data_dir.clone(), pass.clone());
        let job = move |lane: &InLane<MaintenanceIo>| {
            let root = data.join("previews");
            // The real path, which on Windows reaches below the path limit.
            let Ok(real) = mixdog_fsio::canonicalize(lane, &root) else { return };
            let names = mixdog_statefile::list_dir(lane, &root).unwrap_or_default();
            let mut folders: Vec<_> =
                names.into_iter().filter_map(|name| measure(lane, real.join(&name)).map(|measured| (measured, root.join(name)))).collect();
            folders.sort_by_key(|((_, changed), _)| *changed);
            let mut held: u64 = folders.iter().map(|((bytes, _), _)| bytes).sum();
            for ((bytes, changed), folder) in folders {
                let rest = asked.now.duration_since(changed).unwrap_or_default();
                if rest < asked.limits.previews_untouched && (held <= asked.limits.previews_bytes || rest < asked.limits.quota_rest) {
                    continue;
                }
                if remove_folder(lane, &data, &folder, UNNEEDED, &asked.cancel, &asked.freed) {
                    held -= bytes;
                }
            }
        };
        pass.told(on_lane(self.lane, &pass.cancel, job).await);
    }

    /// Sweeps the previews and every TEMP, and the results before TEMP when `results`, by one reading of the sessions. Whether all
    /// results were judged.
    async fn sweep(&self, results: bool, pass: &Pass) -> bool {
        self.sweep_previews(pass).await;
        let folders = if results { self.result_folders(pass).await } else { None };
        let Some(ids) = pass.told(self.sessions.known_ids().await) else { return false };
        // What no session has a name for goes by this reading, so it is the results that are judged right after it.
        let judged = match folders {
            Some(folders) => self.sweep_results(folders, &ids, pass).await,
            None => false,
        };
        self.aside_is_due(&ids);
        self.sweep_temps(ids, pass).await;
        judged
    }

    async fn sweep_temps(&self, ids: Vec<String>, pass: &Pass) {
        lock(&self.owed).clear();
        let mut sessions = Vec::new();
        for (id, folder) in self.with_temp(ids, pass).await {
            if pass.cancel.is_cancelled() {
                return;
            }
            sessions.extend(self.sweep_session(id, folder, pass).await);
        }
        let total: u64 = sessions.iter().flat_map(|left| &left.entries).map(|entry| entry.bytes).sum();
        let mut over = total.saturating_sub(pass.limits.total_bytes);
        let mut oldest: Vec<(usize, &Entry)> = sessions
            .iter()
            .enumerate()
            .flat_map(|(at, left)| left.entries.iter().map(move |entry| (at, entry)))
            .filter(|(_, entry)| rested(entry, pass))
            .collect();
        oldest.sort_by_key(|(_, entry)| entry.changed);
        let mut going: BTreeMap<usize, Vec<OsString>> = BTreeMap::new();
        for (at, entry) in oldest {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(entry.bytes);
            going.entry(at).or_default().push(entry.name.clone());
        }
        for (at, names) in going {
            let left = &sessions[at];
            // One that stays is looked at by the next sweep.
            let _ = self.free(&left.id, &left.folder, left.watch.clone(), names, pass).await;
        }
    }

    /// The sessions of `ids` whose TEMP holds anything, or whose entries taken out are not all deleted.
    async fn with_temp(&self, ids: Vec<String>, pass: &Pass) -> Vec<(String, PathBuf)> {
        let data = self.data_dir.clone();
        let job = move |lane: &InLane<MaintenanceIo>| {
            let holds = |folder: &Path| {
                let Some(temp) = CommandTemp::of(lane, folder) else { return false };
                let filled =
                    |dir: PathBuf| !is_linked(lane, &data, &dir) && mixdog_fsio::read_dir(lane, &dir).is_ok_and(|mut entries| entries.next().is_some());
                filled(temp.dir()) || filled(temp.taken_out())
            };
            let folders = ids.into_iter().filter_map(|id| session_scratch_dir(&data, &id).map(|folder| (id, folder)));
            folders.inspect(|_| mixdog_rt::job_progress()).filter(|(_, folder)| holds(folder)).collect()
        };
        pass.told(on_lane(self.lane, &pass.cancel, job).await).unwrap_or_default()
    }

    /// A finished sub-agent's TEMP goes whole; of a conversation's go the entries `pass`'s limits for one session name
    /// ([`due`]). What stays of a conversation's; `None` when nothing goes now or stays, or the session is owed.
    async fn sweep_session(&self, id: String, folder: PathBuf, pass: &Pass) -> Option<Left> {
        // The watch comes before every question: what runs or ends after an answer is seen by it.
        let watch = self.sessions.watch(&id);
        if self.sessions.in_use(&id).await {
            self.owe(&id, RETRY_EVERY);
            return None;
        }
        let whole = match self.sessions.standing(&id).await {
            Ok(Standing::Conversation) => false,
            Ok(Standing::Agent { heard: false }) => {
                self.owe(&id, PARENT_EVERY);
                return None;
            }
            Ok(Standing::Agent { heard: true }) => true,
            Err(error) => {
                tracing::debug!(id, error, "a session's TEMP is left: what the session is could not be read");
                return None;
            }
        };
        let (data, scratch, ownership, now) = (self.data_dir.clone(), folder.clone(), self.ownership.clone(), pass.now);
        let looked =
            move |lane: &InLane<MaintenanceIo>| if ownership.revalidate().is_ok() { held(lane, &data, &scratch, !whole, now) } else { Held::default() };
        let Held { entries, unmeasured } = pass.told(on_lane(self.lane, &pass.cancel, looked).await)?;
        if unmeasured > 0 {
            tracing::warn!(id, unmeasured, "entries of a session's TEMP are left: part of them cannot be read");
        }
        let (going, staying) = if whole { (entries, Vec::new()) } else { due(entries, pass) };
        let going = going.into_iter().map(|entry| entry.name).collect();
        if self.free(&id, &folder, watch.clone(), going, pass).await.is_err() {
            self.owe(&id, RETRY_EVERY);
            return None;
        }
        Some(Left { id, folder, watch, entries: staying })
    }

    /// Takes `names` out of the session's TEMP and deletes them, with what an earlier sweep took out and could not delete.
    /// An error when nothing was taken out: the session came into use (`Running`), or this core no longer owns the data directory
    /// or did not get to it (`Unknown`).
    async fn free(&self, id: &str, folder: &Path, watch: Arc<dyn UnusedTemp>, names: Vec<OsString>, pass: &Pass) -> Result<(), ClearRefusal> {
        if !names.is_empty() && self.sessions.in_use(id).await {
            return Err(ClearRefusal::Running);
        }
        let (data, folder, ownership, pass) = (self.data_dir.clone(), folder.to_path_buf(), self.ownership.clone(), pass.clone());
        let (cancel, asked) = (pass.cancel.clone(), pass.clone());
        let job = move |lane: &InLane<MaintenanceIo>| {
            let Some(temp) = CommandTemp::of(lane, &folder) else { return Ok(()) };
            if ownership.revalidate().is_err() {
                return Err(ClearRefusal::Unknown);
            }
            let dir = temp.dir();
            if !names.is_empty() && !watch.while_unused(&mut || take_out(lane, &data, &dir, &temp.taken_out(), &names)) {
                return Err(ClearRefusal::Running);
            }
            remove_taken_out(lane, &data, &temp, &pass);
            Ok(())
        };
        asked.told(on_lane(self.lane, &cancel, job).await).unwrap_or(Err(ClearRefusal::Unknown))
    }

    /// The results in each session's folder; `None` when they cannot be judged now.
    async fn result_folders(&self, pass: &Pass) -> Option<Vec<(String, Vec<(PathBuf, u64)>)>> {
        if !self.migration_ready.load(Ordering::Acquire) {
            return None;
        }
        let data = self.data_dir.clone();
        pass.told(on_lane(self.lane, &pass.cancel, move |lane| results(lane, &data)).await)
    }

    /// `ids` were asked for after `folders` were listed. The folder of a session that is gone goes with the last of its results.
    /// `false` when it stopped before the last of them.
    async fn sweep_results(&self, folders: Vec<(String, Vec<(PathBuf, u64)>)>, ids: &[String], pass: &Pass) -> bool {
        let mut owners: HashMap<String, Vec<&str>> = HashMap::new();
        for id in ids {
            owners.entry(segment_key(&safe_segment(id))).or_default().push(id);
        }
        for (segment, files) in folders {
            if pass.cancel.is_cancelled() || self.ownership.revalidate().is_err() {
                return false;
            }
            let (own, listed) = match owners.get(&segment_key(&segment)).map(Vec::as_slice) {
                None => (segment.as_str(), false),
                Some([own]) => (*own, true),
                // Whose they are is not certain.
                Some(_) => continue,
            };
            let candidates: Vec<PathBuf> = files.iter().map(|(path, _)| path.clone()).collect();
            let known = candidates.is_empty() || self.sessions.prune_results(own, listed, candidates, &pass.cancel).await;
            let (data, folder) = (self.data_dir.clone(), self.data_dir.join("tool-results").join(&segment));
            let gone = move |lane: &InLane<MaintenanceIo>| -> u64 {
                if !listed {
                    remove_if_empty(lane, &data, &folder);
                }
                files.iter().filter(|(path, _)| matches!(mixdog_fsio::exists(lane, path), Ok(false))).map(|(_, bytes)| *bytes).sum()
            };
            pass.freed.fetch_add(pass.told(on_lane(self.lane, &CancellationToken::new(), gone).await).unwrap_or(0), Ordering::Relaxed);
            if !known {
                return false;
            }
        }
        true
    }
}

/// Whether nothing in `entry` changed so lately that a limit of size leaves it.
fn rested(entry: &Entry, pass: &Pass) -> bool {
    pass.now.duration_since(entry.touched).unwrap_or_default() >= pass.limits.quota_rest
}

/// The entries of a conversation's TEMP that go, and those that stay.
fn due(mut entries: Vec<Entry>, pass: &Pass) -> (Vec<Entry>, Vec<Entry>) {
    entries.sort_by_key(|entry| entry.changed);
    let mut held: u64 = entries.iter().map(|entry| entry.bytes).sum();
    entries.into_iter().partition(|entry| {
        let old = pass.now.duration_since(entry.touched).unwrap_or_default() >= pass.limits.untouched;
        let goes = old || (held > pass.limits.session_bytes && rested(entry, pass));
        if goes {
            held -= entry.bytes;
        }
        goes
    })
}

/// When `path` last changed or came to its name: a file unpacked, moved or linked in keeps older times, but not the time the
/// file system noted the change itself. `None` when it cannot be read.
fn arrived_at(lane: &InLane<MaintenanceIo>, path: &Path, meta: &std::fs::Metadata) -> Option<SystemTime> {
    #[cfg(unix)]
    let noted = {
        let _ = (lane, path);
        Some(SystemTime::UNIX_EPOCH + Duration::from_secs(u64::try_from(std::os::unix::fs::MetadataExt::ctime(meta)).unwrap_or(0)))
    };
    #[cfg(windows)]
    let noted = change_time(lane, path);
    noted.map(|noted| noted.max(changed_at(meta)))
}

#[cfg(windows)]
fn change_time(lane: &InLane<MaintenanceIo>, path: &Path) -> Option<SystemTime> {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Storage::FileSystem as fs;
    /// 1970 in the file system's 100 ns ticks since 1601.
    const UNIX_TICKS: u64 = 116_444_736_000_000_000;
    let file = mixdog_fsio::OpenOptions::new()
        .access_mode(fs::FILE_READ_ATTRIBUTES)
        .share_mode(fs::FILE_SHARE_READ | fs::FILE_SHARE_WRITE | fs::FILE_SHARE_DELETE)
        .custom_flags(fs::FILE_FLAG_BACKUP_SEMANTICS | fs::FILE_FLAG_OPEN_REPARSE_POINT)
        .open(lane, path)
        .ok()?;
    let mut info = fs::FILE_BASIC_INFO::default();
    let size = u32::try_from(std::mem::size_of::<fs::FILE_BASIC_INFO>()).ok()?;
    // SAFETY: the handle is open for the call, and `info` is a plain out struct of the size told.
    let read = unsafe { fs::GetFileInformationByHandleEx(file.as_raw_handle(), fs::FileBasicInfo, std::ptr::from_mut(&mut info).cast(), size) };
    let ticks = u64::try_from(info.ChangeTime).unwrap_or(0).saturating_sub(UNIX_TICKS);
    (read != 0).then(|| SystemTime::UNIX_EPOCH + Duration::from_nanos(ticks.saturating_mul(100)))
}

fn changed_at(meta: &std::fs::Metadata) -> SystemTime {
    let time = |at: std::io::Result<SystemTime>| at.unwrap_or(SystemTime::UNIX_EPOCH);
    time(meta.modified()).max(time(meta.created()))
}

/// Whether `path` of the data folder `data` is behind a link below the root of its kind, which itself the person may keep elsewhere.
pub(crate) fn is_linked(lane: &InLane<MaintenanceIo>, data: &Path, path: &Path) -> bool {
    mixdog_statefile::link_below(lane, &mixdog_statefile::kind_root(data, path), path).is_some()
}

/// What the TEMP of the scratch folder `scratch` holds, with sizes and latest changes where `measured`. Nothing through a link,
/// and no entry something is mounted in.
fn held(lane: &InLane<MaintenanceIo>, data: &Path, scratch: &Path, measured: bool, now: SystemTime) -> Held {
    let mut found = Held::default();
    let Some(mut temp) = CommandTemp::of(lane, scratch) else { return found };
    let dir = temp.dir();
    if is_linked(lane, data, &dir) {
        return found;
    }
    // The real path, which on Windows reaches below the path limit.
    let (Ok(real), Ok(listed)) = (mixdog_fsio::canonicalize(lane, &dir), mixdog_fsio::read_dir(lane, &dir)) else { return found };
    let mounts = mixdog_workspace::localfs::mount_points();
    let names: Vec<OsString> = listed.flatten().map(|entry| entry.file_name()).filter(|name| !mounted(mounts.as_deref(), &real.join(name))).collect();
    if !measured {
        found.entries = names.into_iter().map(|name| Entry { name, bytes: 0, changed: SystemTime::UNIX_EPOCH, touched: SystemTime::UNIX_EPOCH }).collect();
        return found;
    }
    let keys: Vec<String> = names.iter().map(|name| name.to_string_lossy().into_owned()).collect();
    let seen = temp.seen(lane, &keys, now);
    for (name, key) in names.into_iter().zip(keys) {
        match measure(lane, real.join(&name)) {
            Some((bytes, changed)) => {
                let touched = seen.get(&key).map_or(changed, |seen| changed.max(*seen));
                found.entries.push(Entry { name, bytes, changed, touched });
            }
            None => found.unmeasured += 1,
        }
    }
    found
}

/// The size of `path` and all below it, links not followed, and when anything of it last changed or came in; `None` when part
/// of it cannot be read. A name that comes into a folder is a change of the folder, so only folders and `path` are asked when.
fn measure(lane: &InLane<MaintenanceIo>, path: PathBuf) -> Option<(u64, SystemTime)> {
    let meta = mixdog_fsio::symlink_metadata(lane, &path).ok()?;
    let (mut bytes, mut touched) = (0u64, arrived_at(lane, &path, &meta)?);
    let mut unread = vec![(path, meta)];
    while let Some((path, meta)) = unread.pop() {
        mixdog_rt::job_progress();
        if !meta.is_dir() {
            bytes = bytes.saturating_add(meta.len());
            touched = touched.max(changed_at(&meta));
            continue;
        }
        touched = touched.max(arrived_at(lane, &path, &meta)?);
        for entry in mixdog_fsio::read_dir(lane, &path).ok()? {
            let path = entry.ok()?.path();
            let meta = mixdog_fsio::symlink_metadata(lane, &path).ok()?;
            unread.push((path, meta));
        }
    }
    Some((bytes, touched))
}

/// Moves `names` from `dir` to `out`. One that cannot move is in use or was mounted on: it stays.
fn take_out(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path, out: &Path, names: &[OsString]) {
    let _ = mixdog_fsio::create_dir(lane, out);
    if [dir, out].into_iter().any(|folder| is_linked(lane, data, folder)) {
        return;
    }
    let (Ok(dir), Ok(out)) = (mixdog_fsio::canonicalize(lane, dir), mixdog_fsio::canonicalize(lane, out)) else { return };
    let mounts = mixdog_workspace::localfs::mount_points();
    for name in names.iter().filter(|name| !mounted(mounts.as_deref(), &dir.join(name))) {
        mixdog_rt::job_progress();
        let id = uuid::Uuid::now_v7().simple().to_string();
        let _ = mixdog_fsio::rename(lane, dir.join(name), out.join(&id[id.len() - 12..]));
    }
}

/// Deletes what was taken out of a session's TEMP. What was taken out is nobody's any more: no command knows its name.
fn remove_taken_out(lane: &InLane<MaintenanceIo>, data: &Path, temp: &CommandTemp, pass: &Pass) {
    remove_folder(lane, data, &temp.taken_out(), UNNEEDED, &pass.cancel, &pass.freed);
}

/// Deletes up to `step` files right in `dir`, and `dir` with its last. Whether to go on: false once nothing is left, or nothing of
/// what is left goes.
fn remove_some(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path, step: usize, stop: &CancellationToken, freed: &AtomicU64) -> bool {
    if is_linked(lane, data, dir) || mixdog_statefile::last_check(lane, data, dir, UNNEEDED).is_err() {
        return false;
    }
    let Ok(listed) = mixdog_fsio::read_dir(lane, dir) else { return false };
    let some: Vec<PathBuf> = listed.flatten().take(step).map(|entry| entry.path()).collect();
    if some.len() < step {
        remove_folder(lane, data, dir, UNNEEDED, stop, freed);
        return false;
    }
    let mut went = false;
    for path in some {
        mixdog_rt::job_progress();
        if stop.is_cancelled() {
            return true;
        }
        let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
        if !meta.is_dir() && mixdog_fsio::remove_file(lane, &path).is_ok() {
            freed.fetch_add(freed_by(&meta), Ordering::Relaxed);
            went = true;
        }
    }
    went
}

/// The results in each folder of `<data>/tool-results`, with their size. Only the files a session's results are, in folders
/// named as sessions' are.
fn results(lane: &InLane<MaintenanceIo>, data: &Path) -> Vec<(String, Vec<(PathBuf, u64)>)> {
    let root = data.join("tool-results");
    let mut found = Vec::new();
    for segment in mixdog_statefile::list_dir(lane, &root).unwrap_or_default() {
        let folder = root.join(&segment);
        if safe_segment(&segment) != segment || is_linked(lane, data, &folder) {
            continue;
        }
        let Ok(listed) = mixdog_fsio::read_dir(lane, &folder) else { continue };
        let size = |path: &Path| {
            mixdog_rt::job_progress();
            Some(mixdog_fsio::symlink_metadata(lane, path).ok().filter(std::fs::Metadata::is_file)?.len())
        };
        let results = listed.flatten().filter(|entry| is_result(&entry.file_name().to_string_lossy())).map(|entry| entry.path());
        let files: Vec<(PathBuf, u64)> = results.filter_map(|path| size(&path).map(|bytes| (path, bytes))).collect();
        found.push((segment, files));
    }
    found
}

#[path = "temp_sweep_aside.rs"]
mod aside;
#[path = "temp_sweep_chosen.rs"]
mod chosen;
pub use chosen::ClearRefusal;
pub use chosen::Scratch;
pub use chosen::ScratchPart;

#[cfg(test)]
#[path = "temp_sweep_tests.rs"]
pub(crate) mod tests;
