//! The files of the `agy` sessions of ours that nothing resumes. `agy` keeps one conversation database per session under our
//! runtime folder, removes none at `session/close` or exit, and has no call that deletes one.

use std::collections::HashMap;
use std::collections::HashSet;
use std::io;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_fsio::ReadProof;
use mixdog_fsio::WriteProof;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
#[allow(clippy::disallowed_types, reason = "agy's foreign database, read in a maintenance-lane job")]
use rusqlite::Connection;
use rusqlite::OpenFlags;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::oauth::CredentialIo;
use crate::providers::connect::pb::Reader;

use super::ephemeral::TempDirGuard;
use super::ephemeral::is_linked;

pub(super) const PROBE_AGENT_NAME: &str = "mixdog-probe";
pub(super) const PROBE_AGENT_DESCRIPTION: &str = "Mixdog model catalog probe";

/// Stands in an account's runtime folder while no probe's files are left there.
pub(super) const SWEPT_MARK: &str = "mixdog-probes-swept";
/// The most conversations one step of the sweep judges.
const STEP: usize = 500;
/// A probe's files changed more recently than this may be a running probe's.
const MIN_AGE: Duration = Duration::from_secs(60 * 60);
/// Everything the database of a session has in it, in the order of the names.
const SCHEMA: [&str; 11] = [
    "table battle_mode_infos",
    "table executor_metadata",
    "table gen_metadata",
    "index idx_steps_status",
    "index idx_steps_step_type",
    "table parent_references",
    "index sqlite_autoindex_trajectory_meta_1",
    "index sqlite_autoindex_trajectory_metadata_blob_1",
    "table steps",
    "table trajectory_meta",
    "table trajectory_metadata_blob",
];
/// The empty folders `agy` makes in a session's brain folder as it opens the session.
const BRAIN_FOLDERS: [&str; 2] = [".user_uploaded", "scratch"];

/// The conversations of one `agy` process that nothing resumes. Their files go when its last holder drops it, which is
/// after the process ended: until then they are open.
pub(super) struct Throwaway {
    gemini_dir: PathBuf,
    io: Option<CredentialIo>,
    sessions: Mutex<Vec<TempDirGuard>>,
}

impl Throwaway {
    pub(super) fn new(gemini_dir: &Path, io: Option<CredentialIo>) -> Arc<Self> {
        Arc::new(Self { gemini_dir: gemini_dir.to_path_buf(), io, sessions: Mutex::default() })
    }

    pub(super) fn add(&self, session_id: &str) {
        let session = TempDirGuard::for_session(&self.gemini_dir, session_id, self.io);
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner).push(session);
    }

    /// Removes the files now, rather than on a task the app's end may cut off.
    pub(super) async fn remove(self) {
        for mut session in self.sessions.into_inner().unwrap_or_else(PoisonError::into_inner) {
            if let Some(io) = self.io {
                session.cleanup_on_lane(io).await;
            }
        }
    }
}

/// The files of one running model probe. The account's mark is withdrawn while they may be there, so a probe whose own
/// removal never ran (the app ended, or `session/new` was cut off before it named its session) is left to the sweep.
pub(super) struct ProbeFiles {
    gemini_dir: PathBuf,
    io: CredentialIo,
    swept: bool,
    session: Option<TempDirGuard>,
}

impl ProbeFiles {
    pub(super) async fn begin(gemini_dir: PathBuf, io: CredentialIo) -> Self {
        let mark = gemini_dir.join(SWEPT_MARK);
        let swept = io.write_required(move |lane| mixdog_fsio::remove_file(lane, &mark)).await.is_ok();
        Self { gemini_dir, io, swept, session: None }
    }

    pub(super) fn opened(&mut self, session_id: &str) {
        self.session = Some(TempDirGuard::for_session(&self.gemini_dir, session_id, Some(self.io)));
    }

    /// Removes the files, once the probe's process ended.
    pub(super) async fn remove(mut self) {
        let Some(mut session) = self.session.take() else { return };
        let Some(database) = session.session_id().map(|id| database(&self.gemini_dir, id, "")) else { return };
        session.cleanup_on_lane(self.io).await;
        if self.swept {
            let mark = self.gemini_dir.join(SWEPT_MARK);
            let restored =
                self.io.write_required(move |lane| if mixdog_fsio::exists(lane, &database)? { Ok(()) } else { mixdog_fsio::write(lane, &mark, b"") });
            if let Err(error) = restored.await {
                tracing::debug!(target: "mixdog_ai::antigravity_cli", %error, "the probe sweep's mark was not restored");
            }
        }
    }
}

/// Removes the files model probes left, once per account: an earlier version's, and those of a probe whose own removal
/// never ran.
pub struct ProbeLeftovers {
    runtime: PathBuf,
    lane: MaintenanceIo,
    passes: Arc<Mutex<HashMap<PathBuf, Pass>>>,
}

/// Where this process stands in one account's conversations.
#[derive(Default)]
struct Pass {
    /// The last conversation judged, in the order of their names.
    after: Option<String>,
    /// A probe's files were left in place, recent or still open: the account is swept again.
    owed: bool,
}

impl ProbeLeftovers {
    pub fn new(data_dir: &Path, lane: MaintenanceIo) -> Self {
        Self { runtime: data_dir.join("acp-agents").join("runtime"), lane, passes: Arc::default() }
    }

    /// One bounded step, from where the last one stopped. An account that is done costs one look at its mark.
    pub async fn reap(&self, cancel: &CancellationToken) {
        self.reap_at(mixdog_rt::wall_clock!(), cancel).await;
    }

    /// [`Self::reap`] judging a file's age at `now`; how many conversations it removed.
    async fn reap_at(&self, now: SystemTime, cancel: &CancellationToken) -> usize {
        let (runtime, passes, stop) = (self.runtime.clone(), Arc::clone(&self.passes), cancel.clone());
        let step = move |lane: &mixdog_rt::InLane<MaintenanceIo>| {
            let mut passes = passes.lock().unwrap_or_else(PoisonError::into_inner);
            sweep_step(lane, &runtime, &mut passes, now, &stop)
        };
        let Ok(job) = self.lane.submit(cancel, step) else { return 0 };
        match job.await {
            Ok(Ok(0)) | Err(_) => 0,
            Ok(Ok(removed)) => {
                tracing::info!(target: "mixdog_ai::antigravity_cli", removed, "removed the conversation files of ended model probes");
                removed
            }
            Ok(Err(error)) => {
                tracing::warn!(target: "mixdog_ai::antigravity_cli", %error, "the files of ended model probes could not be swept");
                0
            }
        }
    }
}

fn conversations_dir(gemini_dir: &Path) -> PathBuf {
    gemini_dir.join("antigravity-cli").join("conversations")
}

fn database(account: &Path, id: &str, suffix: &str) -> PathBuf {
    conversations_dir(account).join(format!("{id}.db{suffix}"))
}

fn brain_dir(account: &Path, id: &str) -> PathBuf {
    account.join("antigravity-cli").join("brain").join(id)
}

fn sweep_step(proof: &impl WriteProof, runtime: &Path, passes: &mut HashMap<PathBuf, Pass>, now: SystemTime, cancel: &CancellationToken) -> io::Result<usize> {
    let (mut left, mut removed) = (STEP, 0);
    if is_linked(proof, runtime, runtime) {
        return Ok(0);
    }
    for name in names(proof, runtime)? {
        let account = runtime.join(name);
        let mark = account.join(SWEPT_MARK);
        if left == 0 || cancel.is_cancelled() {
            break;
        }
        if !is_linked(proof, runtime, &mark) && mixdog_fsio::is_dir(proof, &account) && !mixdog_fsio::exists(proof, &mark)? {
            removed += sweep_account(proof, &account, passes.entry(account.clone()).or_default(), &mut left, now, cancel)?;
        }
    }
    Ok(removed)
}

fn sweep_account(proof: &impl WriteProof, account: &Path, pass: &mut Pass, left: &mut usize, now: SystemTime, cancel: &CancellationToken) -> io::Result<usize> {
    let conversations = conversations_dir(account);
    if is_linked(proof, account, &conversations) || is_linked(proof, account, &account.join("mixdog-sessions")) {
        return Ok(0);
    }
    let mut ids: Vec<String> = names(proof, &conversations)?
        .iter()
        .filter_map(|name| name.strip_suffix(".db"))
        .filter(|id| pass.after.as_deref().is_none_or(|after| *id > after))
        .map(str::to_owned)
        .collect();
    ids.sort_unstable();
    let named = named_conversations(proof, account)?;
    let mut removed = 0;
    for id in ids {
        if *left == 0 || cancel.is_cancelled() {
            return Ok(removed);
        }
        *left -= 1;
        mixdog_rt::job_progress();
        let store = database(account, &id, "");
        if !named.contains(&id) && !is_linked(proof, account, &store) && is_unused_probe(&store, &id) {
            match is_idle(proof, account, &id, now) {
                Ok(true) if remove_probe(proof, account, &id).is_ok() => removed += 1,
                Ok(_) => pass.owed = true,
                Err(_) => {}
            }
        }
        pass.after = Some(id);
    }
    if !std::mem::take(pass).owed {
        mixdog_fsio::write(proof, account.join(SWEPT_MARK), b"")?;
    }
    Ok(removed)
}

/// The names in `dir`; none when it is not there.
fn names(proof: &impl ReadProof, dir: &Path) -> io::Result<Vec<String>> {
    match mixdog_fsio::read_dir(proof, dir) {
        Ok(entries) => entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// The conversations our stored sessions name (`host::Checkpoint`), whatever state the record is in.
fn named_conversations(proof: &impl ReadProof, account: &Path) -> io::Result<HashSet<String>> {
    #[derive(Deserialize)]
    struct Named {
        conversation_id: String,
    }

    let dir = account.join("mixdog-sessions");
    let mut named = HashSet::new();
    for name in names(proof, &dir)? {
        match mixdog_fsio::read(proof, dir.join(name)) {
            // A record that is not one loads no conversation.
            Ok(bytes) => named.extend(serde_json::from_slice::<Named>(&bytes).ok().map(|record| record.conversation_id)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(named)
}

/// Whether no file of session `id`'s database changed within [`MIN_AGE`]. An error where something stands beside it that a
/// probe's process does not leave, or that cannot be told: those files stay.
fn is_idle(proof: &impl ReadProof, account: &Path, id: &str, now: SystemTime) -> io::Result<bool> {
    let foreign = || io::Error::other("not what a probe leaves");
    let entry = |path: &Path| {
        if is_linked(proof, account, path) {
            return Err(foreign());
        }
        match mixdog_fsio::symlink_metadata(proof, path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            told => told.map(Some),
        }
    };
    let mut pending = false;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let Some(meta) = entry(&database(account, id, suffix))? else { continue };
        if now.duration_since(meta.modified()?).is_ok_and(|age| age >= MIN_AGE) {
            pending |= !suffix.is_empty() && meta.len() > 0;
        } else {
            return Ok(false);
        }
    }
    let annotation = account.join("antigravity-cli").join("annotations").join(format!("{id}.pbtxt"));
    if pending || entry(&database(account, id, ".checkpoints"))?.is_some() || entry(&annotation)?.is_some() {
        return Err(foreign());
    }
    let brain = brain_dir(account, id);
    if entry(&brain)?.is_some() {
        for name in names(proof, &brain)? {
            let folder = brain.join(&name);
            entry(&folder)?;
            if !BRAIN_FOLDERS.contains(&name.as_str()) || !names(proof, &folder)?.is_empty() {
                return Err(foreign());
            }
        }
    }
    Ok(true)
}

/// Removes what [`is_idle`] found, the database first: where a process still has it open Windows refuses, and nothing beside
/// it is touched. The folders go only empty.
fn remove_probe(proof: &impl WriteProof, account: &Path, id: &str) -> io::Result<()> {
    mixdog_fsio::remove_file(proof, database(account, id, ""))?;
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = mixdog_fsio::remove_file(proof, database(account, id, suffix));
    }
    let brain = brain_dir(account, id);
    for folder in BRAIN_FOLDERS.map(|name| brain.join(name)).into_iter().chain([brain]) {
        let _ = mixdog_fsio::remove_dir(proof, folder);
    }
    Ok(())
}

/// Whether what the database of session `id` holds proves it is a model probe of ours that ran nothing: `agy`'s own schema
/// and nothing more, no row of a turn, and metadata that states the probe's agent and this session. A database that cannot
/// be read proves nothing.
#[allow(clippy::disallowed_types, reason = "agy's foreign database, read in a maintenance-lane job")]
fn is_unused_probe(database: &Path, id: &str) -> bool {
    let Ok(mut url) = Url::from_file_path(database) else { return false };
    // Immutable: SQLite takes no lock on the file and writes nothing beside it.
    url.set_query(Some("immutable=1"));
    let read = || -> rusqlite::Result<bool> {
        let db = Connection::open_with_flags(url.as_str(), OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI)?;
        let mut objects = db.prepare("SELECT type || ' ' || name FROM sqlite_master ORDER BY name")?;
        if objects.query_map([], |row| row.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()? != SCHEMA {
            return Ok(false);
        }
        for table in ["steps", "gen_metadata", "executor_metadata", "parent_references", "battle_mode_infos"] {
            if db.query_row(&format!("SELECT EXISTS(SELECT 1 FROM {table})"), [], |row| row.get(0))? {
                return Ok(false);
            }
        }
        let own: bool = db.query_row("SELECT COUNT(*) = 1 AND MAX(cascade_id) = ?1 FROM trajectory_meta", [id], |row| row.get(0))?;
        let sole = "SELECT data FROM trajectory_metadata_blob WHERE id = 'main' AND (SELECT COUNT(*) FROM trajectory_metadata_blob) = 1";
        let metadata: Vec<u8> = db.query_row(sole, [], |row| row.get(0))?;
        // The session's agent is field 4 (its name 1, its description 8), the session's id field 6.
        let agent = field(&metadata, 4).unwrap_or_default();
        let stated = [(field(agent, 1), PROBE_AGENT_NAME), (field(agent, 8), PROBE_AGENT_DESCRIPTION), (field(&metadata, 6), id)];
        Ok(own && stated.into_iter().all(|(value, text)| value == Some(text.as_bytes())))
    };
    read().unwrap_or(false)
}

/// The value of field `number` in the protobuf message `bytes`; none where it is not there exactly once or the message does
/// not parse.
fn field(bytes: &[u8], number: u32) -> Option<&[u8]> {
    let (mut message, mut found) = (Reader::new(bytes), None);
    while let Some((at, value)) = message.next_field().ok()? {
        if at == number && found.replace(value.bytes()).is_some() {
            return None;
        }
    }
    found
}

#[cfg(test)]
#[path = "session_files_tests.rs"]
mod tests;
