//! The files `agy` keeps of its conversations under our own folders: a database, a brain folder and an annotation each. It
//! removes none at `session/close` or exit, and `agy conversations clean` knows neither our checkpoints nor the processes that
//! have one open, so they go here: with the Mixdog session whose checkpoint names them, or once nothing names them. The logs of
//! its processes go here too.

mod copies;

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::io;
use std::ops::ControlFlow;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_fsio::File;
use mixdog_fsio::OpenOptions;
use mixdog_fsio::ReadProof;
use mixdog_fsio::WriteProof;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use crate::oauth::CredentialIo;

use super::credentials::APP_DATA_DIR;
use super::ephemeral::TempDirGuard;
use super::ephemeral::is_linked;
use super::ephemeral::remove_session_files;
use super::ephemeral::session_paths;
use super::reconcile::sha256_hex;

/// The folder of the official ACP server Mixdog ran before `agy`, in the home it kept for it (`homes/antigravity`).
const SERVER_FOLDER: &str = "antigravity-acp";
/// Our checkpoints (`host::Checkpoint`), in an account's runtime folder.
pub(super) const RECORDS: &str = "mixdog-sessions";
/// The kinds of checkpoint of an earlier turn: a point of a conversation that went on, and the whole copy an earlier version
/// made of it.
pub(super) const POINT: &str = "point";
pub(super) const COPY: &str = "completed";
/// One locked file for each conversation an `agy` process has open.
const CLAIMS: &str = "mixdog-live";
/// Files changed more recently than this may be of a conversation whose process has not named or claimed it yet: `agy` makes
/// them before it tells us their id, and no session can claim them until then. It is also how far apart the passes are:
/// nothing gets old enough sooner.
const MIN_AGE: Duration = Duration::from_secs(60 * 60);
/// The age for what an earlier version left without stating its session or claiming it: the idle time after which a
/// sub-agent's session is deleted (`sub_agent_retention::DELETE_AFTER_MS`).
const UNSTATED_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);
/// The most conversations one lane job removes, so other maintenance gets its turn between two.
const STEP: usize = 100;
/// How long a log stays after its last line. A process at rest ends long before (`host::IDLE_STOP`).
const LOG_AGE: Duration = Duration::from_secs(3 * 24 * 60 * 60);
/// The most logs one lane job removes.
const LOG_STEP: usize = 1000;
/// The most old copies one pass reads, and the rest after each: a conversation has some megabytes.
const COPIES_A_PASS: usize = 100;
const COPY_REST: Duration = Duration::from_secs(2);

/// The conversations of one `agy` process. Each is claimed until the process ended, so no core on this data folder takes its
/// files; those that nothing resumes lose them when the last holder drops this, which is after the process ended.
pub(super) struct ProcessFiles {
    gemini_dir: PathBuf,
    io: Option<CredentialIo>,
    throwaway: Mutex<Vec<TempDirGuard>>,
    claims: Mutex<Vec<(String, File)>>,
}

impl ProcessFiles {
    pub(super) fn new(gemini_dir: &Path, io: Option<CredentialIo>) -> Arc<Self> {
        Arc::new(Self { gemini_dir: gemini_dir.to_path_buf(), io, throwaway: Mutex::default(), claims: Mutex::default() })
    }

    /// Nothing resumes conversation `id`.
    pub(super) fn throw_away(&self, id: &str) {
        let session = TempDirGuard::for_session(&self.gemini_dir, id, self.io);
        self.throwaway.lock().unwrap_or_else(PoisonError::into_inner).push(session);
    }

    /// An error where the conversation could not be claimed: a sweep may take its files, so no process may keep it.
    pub(super) async fn claim(&self, id: &str) -> io::Result<()> {
        let claimed = || self.claims.lock().unwrap_or_else(PoisonError::into_inner);
        // A sweep judges no other name.
        let Some(io) = self.io.filter(|_| is_conversation_id(id) && !claimed().iter().any(|(held, _)| held == id)) else { return Ok(()) };
        let path = self.gemini_dir.join(CLAIMS).join(id);
        let file = io.write_required(move |lane| hold_claim(lane, &path)).await?;
        claimed().push((id.to_owned(), file));
        Ok(())
    }

    /// Removes the throwaway files now, rather than on a task the app's end may cut off.
    pub(super) async fn remove(self) {
        for mut session in self.throwaway.into_inner().unwrap_or_else(PoisonError::into_inner) {
            if let Some(io) = self.io {
                session.cleanup_on_lane(io).await;
            }
        }
    }
}

/// The lock is shared: only a sweep, which asks for it alone, is kept out. The file's time says when it was last claimed.
fn hold_claim(proof: &impl WriteProof, path: &Path) -> io::Result<File> {
    loop {
        mixdog_fsio::create_dir_all(proof, path.parent().unwrap_or(path))?;
        let file = File::options().create(true).write(true).open(proof, path)?;
        file.lock_shared(proof)?;
        // A sweep that held the claim of an ended process removed the file while this waited.
        if mixdog_fsio::exists(proof, path)? {
            file.set_modified(proof, mixdog_rt::wall_clock!())?;
            return Ok(file);
        }
    }
}

/// The claim at `path`, opened by `how`, held alone: no process has the conversation, and none gets it while the file is held.
/// `WouldBlock` where one has it.
fn ended_claim(proof: &impl WriteProof, path: &Path, how: &mut OpenOptions) -> io::Result<File> {
    let file = how.write(true).open(proof, path)?;
    file.try_lock(proof)?;
    Ok(file)
}

/// Whether `name` is an id `agy` gives a conversation: a lowercase hyphenated UUID. Nothing else in its folders is judged.
fn is_conversation_id(name: &str) -> bool {
    let hex = |b: u8| matches!(b, b'0'..=b'9' | b'a'..=b'f');
    name.len() == 36 && name.bytes().enumerate().all(|(at, b)| if matches!(at, 8 | 13 | 18 | 23) { b == b'-' } else { hex(b) })
}

/// The name of the checkpoint of Mixdog session `session` in folder `cwd`.
pub(super) fn checkpoint_key(session: &str, cwd: &str) -> String {
    sha256_hex(format!("{session}\0{cwd}").as_bytes())
}

/// The checkpoint names `session` can have: a turn whose folder is gone runs in the process's own (`host::resolve_cwd`).
fn checkpoint_keys(session: &str, cwds: &[String]) -> HashSet<String> {
    let own = std::env::current_dir().ok().and_then(|dir| dir.to_str().map(str::to_owned));
    cwds.iter().chain(&own).map(|cwd| checkpoint_key(session, cwd)).collect()
}

/// A Mixdog session the catalog lists, or the process has.
pub struct StoredSession {
    pub id: String,
    /// Every folder it is known to have worked in.
    pub cwds: Vec<String>,
}

struct Owners {
    ids: HashSet<String>,
    /// For the checkpoints of an earlier version, which state no session.
    keys: HashSet<String>,
}

impl Owners {
    fn new(sessions: Vec<StoredSession>) -> Self {
        let keys = sessions.iter().flat_map(|session| checkpoint_keys(&session.id, &session.cwds)).collect();
        Self { ids: sessions.into_iter().map(|session| session.id).collect(), keys }
    }

    fn hold(&self, record: &Record) -> bool {
        match &record.session {
            Some(id) => self.ids.contains(id),
            None => self.keys.contains(&record.key),
        }
    }
}

/// One checkpoint file as it was read.
#[derive(PartialEq, Eq)]
struct Record {
    path: PathBuf,
    key: String,
    conversation: String,
    session: Option<String>,
    modified: SystemTime,
}

impl Record {
    /// None where it is gone, or is damaged and only what a cut-off save or claim left. An error where what it names cannot be
    /// told: unreadable, a link, damaged, or of a version this one does not know.
    fn read(proof: &impl ReadProof, path: PathBuf, key: &str) -> io::Result<Option<Self>> {
        #[derive(Deserialize)]
        struct Stated {
            conversation_id: String,
            session: Option<String>,
        }

        let unclear = |why: &str| io::Error::other(format!("checkpoint {}: {why}", path.file_name().unwrap_or_default().display()));
        let found = mixdog_fsio::symlink_metadata(proof, &path).and_then(|meta| {
            let bytes = if meta.is_file() { Some(mixdog_fsio::read(proof, &path)?) } else { None };
            Ok((meta.modified()?, bytes))
        });
        let (modified, bytes) = match found {
            Ok((modified, Some(bytes))) => (modified, bytes),
            Ok((_, None)) => return Err(unclear("not a file of its own")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(unclear(&error.to_string())),
        };
        match serde_json::from_slice::<Stated>(&bytes) {
            Ok(Stated { conversation_id: conversation, session }) if is_conversation_id(&conversation) => {
                Ok(Some(Self { key: key.to_owned(), conversation, session, modified, path }))
            }
            _ if is_cut_off(&path) => Ok(None),
            _ => Err(unclear("not understood")),
        }
    }

    /// Whether the file is still the one that was read.
    fn is_unchanged(&self, proof: &impl ReadProof) -> bool {
        matches!(Self::read(proof, self.path.clone(), &self.key), Ok(Some(found)) if found == *self)
    }

    /// A young one is owned whatever it states: its turn may just be taking it.
    fn is_owned(&self, owners: &Owners, now: SystemTime) -> bool {
        let settled = if self.session.is_some() { MIN_AGE } else { UNSTATED_AGE };
        now.duration_since(self.modified).unwrap_or_default() < settled || (!is_cut_off(&self.path) && owners.hold(self))
    }
}

/// Puts a checkpoint at `path` whole or not at all.
pub(super) fn write_record(proof: &impl WriteProof, path: &Path, bytes: &[u8]) -> io::Result<()> {
    mixdog_fsio::create_dir_all(proof, path.parent().unwrap_or(path))?;
    let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
    let result = mixdog_fsio::write(proof, &tmp, bytes).and_then(|()| mixdog_fsio::rename(proof, &tmp, path));
    if result.is_err() {
        let _ = mixdog_fsio::remove_file(proof, &tmp);
    }
    result
}

/// Whether `path` is what a save or a claim of a checkpoint left when it was cut off: no turn looks for a file of that name.
fn is_cut_off(path: &Path) -> bool {
    path.extension().is_some_and(|kind| kind == "tmp" || kind == "claimed")
}

/// The checkpoints in `base` whose key is `wanted`.
fn records(proof: &impl ReadProof, base: &Path, wanted: impl Fn(&str) -> bool) -> io::Result<Vec<io::Result<Record>>> {
    let dir = base.join(RECORDS);
    let keyed = |name: String| {
        let key = name.split('.').next().filter(|key| wanted(key))?;
        Record::read(proof, dir.join(&name), key).transpose()
    };
    Ok(names(proof, &dir)?.into_iter().filter_map(keyed).collect())
}

/// The names in `dir`; none when it is not there.
fn names(proof: &impl ReadProof, dir: &Path) -> io::Result<Vec<String>> {
    match mixdog_fsio::read_dir(proof, dir) {
        Ok(entries) => entries.map(|entry| Ok(entry?.file_name().to_string_lossy().into_owned())).collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// A conversation `agy` keeps for a Mixdog session, or for none any more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptConversation {
    /// The folder of the account it is in.
    pub account: String,
    pub id: String,
    /// The stored session whose checkpoint names it.
    pub session: Option<String>,
    /// Whether nothing resumes it: no stored session does, and none that is not stored yet may.
    pub unowned: bool,
    /// Its files and folders, those that are there or not.
    pub paths: Vec<PathBuf>,
    /// The latest change of anything of it.
    pub changed: Option<SystemTime>,
}

/// What came of [`SessionFiles::remove_kept`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeptRemoval {
    Gone,
    /// An `agy` process has it open.
    Open,
    Changed,
    /// The system did not let go of some of its files.
    Held,
    /// What names it cannot be told now.
    Unknown,
}

/// What a removal freed, and how many conversations it had to leave.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Freed {
    pub conversations: usize,
    pub files: usize,
    pub bytes: u64,
    /// Conversations nothing owns whose files, or some of them, could not be removed: a later pass tries again.
    pub refused: usize,
}

impl Freed {
    fn add(&mut self, other: Self) {
        self.conversations += other.conversations;
        self.files += other.files;
        self.bytes += other.bytes;
        self.refused += other.refused;
    }

    fn log(&self, why: &str) {
        if *self != Self::default() {
            let Self { conversations, files, bytes, refused } = self;
            mixdog_rt::node_stderr!(
                "[antigravity.files] {why}: removed {files} file(s), {bytes} bytes, of {conversations} conversation(s); {refused} could not be removed yet"
            );
        }
    }
}

/// A conversation nothing owns, and the checkpoints that still name it.
struct Unowned {
    data: PathBuf,
    base: PathBuf,
    folder: &'static str,
    id: String,
    records: Vec<Record>,
}

impl Unowned {
    /// Removes its files, its checkpoints last: a removal cut short is found again by either. They stay where a process has it
    /// open, where one of them was changed or it was claimed less than `min_age` ago, and where a checkpoint is no longer the
    /// one that was judged.
    fn remove(&self, proof: &impl WriteProof, now: SystemTime, min_age: Duration) -> Freed {
        let is_old = |changed: SystemTime| min_age.is_zero() || now.duration_since(changed).is_ok_and(|age| age >= min_age);
        let refused = Freed { refused: 1, ..Freed::default() };
        if !is_ours(proof, &self.data, &self.base.join(self.folder)) {
            return refused;
        }
        let claims = self.base.join(CLAIMS);
        let claim = claims.join(&self.id);
        // A turn that gave up meanwhile put its checkpoint back and may have changed nothing else.
        if mixdog_fsio::symlink_metadata(proof, &claim).and_then(|meta| meta.modified()).is_ok_and(|claimed| !is_old(claimed)) {
            return Freed::default();
        }
        let held = mixdog_fsio::create_dir_all(proof, &claims).and_then(|()| ended_claim(proof, &claim, File::options().create(true)));
        let _held = match held {
            Ok(held) => held,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Freed::default(),
            Err(_) => return refused,
        };
        let freed = self.remove_held(proof, is_old).unwrap_or(refused);
        let _ = mixdog_fsio::remove_file(proof, &claim);
        freed
    }

    fn remove_held(&self, proof: &impl WriteProof, is_old: impl Fn(SystemTime) -> bool) -> io::Result<Freed> {
        let paths = session_paths(&self.base.join(self.folder), &self.id);
        let before = Measured::of(proof, &paths)?;
        if !before.newest.is_none_or(is_old) || !self.records.iter().all(|record| record.is_unchanged(proof)) {
            return Ok(Freed::default());
        }
        remove_session_files(proof, &self.base, self.folder, &self.id);
        let left = Measured::of(proof, &paths).unwrap_or(before);
        let gone = left.entries == 0;
        if gone {
            self.drop_records(proof);
        }
        Ok(Freed {
            conversations: usize::from(gone && before.entries > 0),
            files: before.files.saturating_sub(left.files),
            bytes: before.bytes.saturating_sub(left.bytes),
            refused: usize::from(!gone),
        })
    }

    fn drop_records(&self, proof: &impl WriteProof) {
        for record in self.records.iter().filter(|record| record.is_unchanged(proof)) {
            let _ = mixdog_fsio::remove_file(proof, &record.path);
        }
    }
}

#[derive(Clone, Copy, Default)]
struct Measured {
    entries: usize,
    files: usize,
    bytes: u64,
    newest: Option<SystemTime>,
}

impl Measured {
    /// Everything at and below `paths`; a link counts as itself and is not followed.
    fn of(proof: &impl ReadProof, paths: &[PathBuf]) -> io::Result<Self> {
        let (mut measured, mut left) = (Self::default(), paths.to_vec());
        while let Some(path) = left.pop() {
            let meta = match mixdog_fsio::symlink_metadata(proof, &path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                meta => meta?,
            };
            measured.entries += 1;
            measured.newest = measured.newest.max(Some(meta.modified()?));
            if meta.is_dir() {
                left.extend(names(proof, &path)?.into_iter().map(|name| path.join(name)));
            } else {
                measured.files += 1;
                measured.bytes += meta.len();
            }
        }
        Ok(measured)
    }
}

/// Whether a folder of `base` that holds what is judged here is reached through a link: nothing of it is ours to remove then.
fn is_elsewhere(proof: &impl ReadProof, base: &Path, folder: &str) -> bool {
    let app = base.join(folder);
    let held = [app.join("conversations"), app.join("brain"), app.join("annotations"), base.join(RECORDS), base.join(CLAIMS)];
    held.iter().any(|dir| is_linked(proof, base.parent().unwrap_or(base), dir))
}

fn unowned(proof: &impl WriteProof, data: &Path, base: &Path, folder: &'static str, owners: &Owners, now: SystemTime) -> io::Result<Vec<Unowned>> {
    if mixdog_statefile::link_below(proof, data, base).is_some() || is_elsewhere(proof, base, folder) {
        return Ok(Vec::new());
    }
    let mut found = BTreeMap::<String, Vec<Record>>::new();
    for kind in ["conversations", "brain", "annotations"] {
        for name in names(proof, &base.join(folder).join(kind))? {
            let id = name.split('.').next().unwrap_or_default();
            if is_conversation_id(id) {
                found.entry(id.to_owned()).or_default();
            }
        }
    }
    let mut owned = HashSet::new();
    for record in records(proof, base, |_| true)? {
        // What one that is not understood names is not known: it may be any of them.
        let record = record?;
        if record.is_owned(owners, now) {
            owned.insert(record.conversation);
        } else {
            found.entry(record.conversation.clone()).or_default().push(record);
        }
    }
    found.retain(|id, _| !owned.contains(id));
    Ok(found.into_iter().map(|(id, records)| Unowned { data: data.to_path_buf(), base: base.to_path_buf(), folder, id, records }).collect())
}

/// The conversations in the account's folder `base`, with the session of `sessions` each belongs to.
fn kept_in(proof: &impl ReadProof, base: &Path, sessions: &[StoredSession], now: SystemTime) -> io::Result<Vec<KeptConversation>> {
    if is_elsewhere(proof, base, APP_DATA_DIR) {
        return Ok(Vec::new());
    }
    let app = base.join(APP_DATA_DIR);
    let mut ids = std::collections::BTreeSet::new();
    for kind in ["conversations", "brain", "annotations"] {
        let named = names(proof, &app.join(kind))?.into_iter().map(|name| name.split('.').next().unwrap_or_default().to_owned());
        ids.extend(named.filter(|id| is_conversation_id(id)));
    }
    let known: HashSet<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
    let by_key: BTreeMap<String, &str> =
        sessions.iter().flat_map(|session| checkpoint_keys(&session.id, &session.cwds).into_iter().map(|key| (key, session.id.as_str()))).collect();
    let mut named = BTreeMap::<String, (Option<String>, bool)>::new();
    for record in records(proof, base, |_| true)? {
        let record = record?;
        let owner = match &record.session {
            Some(id) => known.get(id.as_str()).copied(),
            None => by_key.get(&record.key).copied(),
        };
        let settled = if record.session.is_some() { MIN_AGE } else { UNSTATED_AGE };
        let young = now.duration_since(record.modified).unwrap_or_default() < settled;
        let held = named.entry(record.conversation).or_default();
        held.0 = held.0.take().or_else(|| owner.map(str::to_owned));
        held.1 |= young || owner.is_some();
    }
    let kept = ids.into_iter().map(|id| {
        mixdog_rt::job_progress();
        let paths = session_paths(&app, &id).to_vec();
        let changed = Measured::of(proof, &paths)?.newest;
        let (session, held) = named.remove(&id).unwrap_or_default();
        let young = changed.is_some_and(|at| now.duration_since(at).unwrap_or_default() < MIN_AGE);
        let account = base.file_name().unwrap_or_default().to_string_lossy().into_owned();
        Ok(KeptConversation { account, id, session, unowned: !held && !young, paths, changed })
    });
    kept.collect()
}

/// Removes the claims of processes that ended a while ago.
fn drop_ended_claims(proof: &impl WriteProof, base: &Path, now: SystemTime) {
    if is_elsewhere(proof, base, APP_DATA_DIR) {
        return;
    }
    let dir = base.join(CLAIMS);
    for path in names(proof, &dir).unwrap_or_default().iter().filter(|name| is_conversation_id(name)).map(|name| dir.join(name)) {
        let made = mixdog_fsio::symlink_metadata(proof, &path).and_then(|meta| meta.modified());
        if made.is_ok_and(|made| now.duration_since(made).is_ok_and(|age| age >= MIN_AGE))
            && let Ok(_held) = ended_claim(proof, &path, &mut File::options())
        {
            let _ = mixdog_fsio::remove_file(proof, &path);
        }
    }
}

/// The logs of the account's processes that ended a while ago, in the app's folder and in the one `agy` takes without ours.
fn ended_logs(proof: &impl ReadProof, base: &Path, now: SystemTime) -> io::Result<Vec<PathBuf>> {
    let mut ended = Vec::new();
    for dir in [base.join(APP_DATA_DIR).join("log"), base.join(".gemini").join(APP_DATA_DIR).join("log")] {
        if is_linked(proof, base, &dir) {
            continue;
        }
        for path in names(proof, &dir)?.into_iter().filter(|name| name.ends_with(".log")).map(|name| dir.join(name)) {
            let written = mixdog_fsio::symlink_metadata(proof, &path).and_then(|meta| Ok(meta.is_file().then_some(meta.modified()?)));
            if written.is_ok_and(|at| at.is_some_and(|at| now.duration_since(at).is_ok_and(|age| age >= LOG_AGE))) {
                ended.push(path);
            }
        }
    }
    Ok(ended)
}

/// Whether this core may take away what is in `dir`, asked right before. Whether it is in use or changed is the caller's to
/// ask.
fn is_ours(proof: &impl ReadProof, data: &Path, dir: &Path) -> bool {
    let last = mixdog_statefile::Last { unused: true, unchanged: true, allowed: true };
    mixdog_statefile::last_check(proof, &mixdog_statefile::kind_root(data, dir), dir, last).is_ok()
}

/// The runtime folder of each account, those reached through a link left out.
fn accounts(proof: &impl ReadProof, data_dir: &Path) -> io::Result<Vec<PathBuf>> {
    let runtime = data_dir.join("acp-agents").join("runtime");
    let linked = |folder: &Path| mixdog_statefile::link_below(proof, data_dir, folder).is_some();
    if linked(&runtime) {
        return Ok(Vec::new());
    }
    let folders = names(proof, &runtime)?.into_iter().map(|name| runtime.join(name));
    Ok(folders.filter(|account| mixdog_fsio::is_dir(proof, account) && !linked(account)).collect())
}

/// Removes the files of conversations nothing resumes any more from the data folder's own `agy` folders.
pub struct SessionFiles {
    data_dir: PathBuf,
    lane: MaintenanceIo,
    retired_server: bool,
    rest: Duration,
    copy_file: copies::CopyFile,
    /// When the next pass is due; none before the first one of this process ended.
    next: Mutex<Option<Instant>>,
}

impl SessionFiles {
    pub fn new(data_dir: &Path, lane: MaintenanceIo) -> Self {
        Self {
            data_dir: data_dir.to_path_buf(),
            lane,
            retired_server: false,
            rest: COPY_REST,
            copy_file: |lane, from, to| mixdog_fsio::copy(lane, from, to),
            next: Mutex::default(),
        }
    }

    /// No agent of this app runs in `homes/antigravity` any more, so a pass removes the conversations left there too. Its
    /// sign-in and settings stay: `credentials::managed_personal_login` reads them.
    #[must_use]
    pub fn with_retired_server(mut self, retired: bool) -> Self {
        self.retired_server = retired;
        self
    }

    pub fn is_due(&self) -> bool {
        self.next.lock().unwrap_or_else(PoisonError::into_inner).is_none_or(|next| Instant::now() >= next)
    }

    /// One pass, `sessions` being every session the catalog lists. One cut short is due again at once and starts over.
    pub async fn sweep(&self, sessions: Vec<StoredSession>, cancel: &CancellationToken) -> Freed {
        self.sweep_at(mixdog_rt::wall_clock!(), sessions, cancel).await
    }

    /// [`Self::sweep`] judging a file's age at `now`.
    async fn sweep_at(&self, now: SystemTime, sessions: Vec<StoredSession>, cancel: &CancellationToken) -> Freed {
        self.drop_ended_logs(now, cancel).await;
        self.decide_copies(now, cancel).await;
        let (data_dir, retired_server) = (self.data_dir.clone(), self.retired_server);
        let listed = self.on_lane(cancel, move |lane| {
            let mut owners = Owners::new(sessions);
            // One whose catalog row is damaged still has its folder.
            owners.ids.extend(names(lane, &data_dir.join("sessions"))?);
            let mut found = Vec::new();
            for account in accounts(lane, &data_dir)? {
                drop_ended_claims(lane, &account, now);
                found.extend(judged(unowned(lane, &data_dir, &account, APP_DATA_DIR, &owners, now)).into_iter().map(|one| (one, MIN_AGE)));
            }
            if retired_server {
                let home = data_dir.join("acp-agents").join("homes").join("antigravity");
                found.extend(judged(unowned(lane, &data_dir, &home, SERVER_FOLDER, &owners, now)).into_iter().map(|one| (one, UNSTATED_AGE)));
            }
            Ok(found)
        });
        let mut freed = Freed::default();
        let Some(mut found) = listed.await else { return freed };
        while !found.is_empty() && !cancel.is_cancelled() {
            let (step, stop) = (found.split_off(found.len().saturating_sub(STEP)), cancel.clone());
            let removed = self.on_lane(cancel, move |lane| {
                let mut freed = Freed::default();
                for (one, min_age) in step.iter().take_while(|_| !stop.is_cancelled()) {
                    mixdog_rt::job_progress();
                    freed.add(one.remove(lane, now, *min_age));
                }
                Ok(freed)
            });
            match removed.await {
                Some(removed) => freed.add(removed),
                None => break,
            }
        }
        freed.log("conversations nothing resumes");
        if found.is_empty() && !cancel.is_cancelled() {
            *self.next.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now() + MIN_AGE);
        }
        freed
    }

    async fn drop_ended_logs(&self, now: SystemTime, cancel: &CancellationToken) {
        let data_dir = self.data_dir.clone();
        let listed = self.on_lane(cancel, move |lane| {
            let ended = accounts(lane, &data_dir)?.iter().map(|account| ended_logs(lane, account, now)).collect::<io::Result<Vec<_>>>()?;
            Ok(ended.concat())
        });
        let mut ended = listed.await.unwrap_or_default();
        let mut removed = 0;
        while !ended.is_empty() && !cancel.is_cancelled() {
            let (step, data_dir) = (ended.split_off(ended.len().saturating_sub(LOG_STEP)), self.data_dir.clone());
            let gone = self.on_lane(cancel, move |lane| {
                let is_gone = |path: &&PathBuf| {
                    mixdog_rt::job_progress();
                    is_ours(lane, &data_dir, path) && mixdog_fsio::remove_file(lane, path).is_ok()
                };
                Ok(step.iter().filter(is_gone).count())
            });
            removed += gone.await.unwrap_or_default();
        }
        if removed > 0 {
            mixdog_rt::node_stderr!("[antigravity.files] logs of ended processes: removed {removed} file(s)");
        }
    }

    /// Decides what becomes of the copies an earlier version left ([`copies`]), a few in each pass and with a rest between two.
    async fn decide_copies(&self, now: SystemTime, cancel: &CancellationToken) {
        let data_dir = self.data_dir.clone();
        let listed = self.on_lane(cancel, move |lane| {
            let mut found = Vec::new();
            for account in accounts(lane, &data_dir)? {
                judged(copies::clear(lane, &data_dir, &account));
                if !is_elsewhere(lane, &account, APP_DATA_DIR) {
                    found.extend(judged(copies::undecided(lane, &data_dir, &account)).into_iter().map(|key| (account.clone(), key)));
                }
            }
            Ok(found)
        });
        let mut left = COPIES_A_PASS;
        for (account, key) in listed.await.unwrap_or_default() {
            if left == 0 || cancel.is_cancelled() {
                break;
            }
            let copy_file = self.copy_file;
            let mut copies = self.on_lane(cancel, move |lane| copies::Copies::of(lane, &account, &key, copy_file)).await;
            while let Some(mut at) = copies.take().filter(|_| left > 0 && !cancel.is_cancelled()) {
                let data_dir = self.data_dir.clone();
                let decided = self.on_lane(cancel, move |lane| match at.decide(lane, &data_dir, now) {
                    Err(error) if copies::is_full(&error) => Ok(ControlFlow::Break(error)),
                    is_more => Ok(ControlFlow::Continue(is_more?.then_some(at))),
                });
                copies = match decided.await {
                    Some(ControlFlow::Break(error)) => return judged(Err(error)),
                    Some(ControlFlow::Continue(next)) => next,
                    None => None,
                };
                if copies.is_some() {
                    left -= 1;
                    tokio::select! {
                        () = cancel.cancelled() => {}
                        () = mixdog_rt::time::sleep(self.rest) => {}
                    }
                }
            }
        }
    }

    /// Session `session`, which worked in `cwds`, was deleted: its conversations' files go with it. One that cannot go now
    /// keeps its checkpoint: no session it names is there any more, so a later pass takes both.
    pub async fn forget(&self, session: &str, cwds: &[String]) {
        let (data_dir, keys, now) = (self.data_dir.clone(), checkpoint_keys(session, cwds), mixdog_rt::wall_clock!());
        let (session, cancel) = (session.to_owned(), CancellationToken::new());
        let removed = self.on_lane(&cancel, move |lane| {
            let mut freed = Freed::default();
            for base in accounts(lane, &data_dir)? {
                if is_elsewhere(lane, &base, APP_DATA_DIR) {
                    continue;
                }
                for record in judged(records(lane, &base, |key| keys.contains(key))) {
                    mixdog_rt::job_progress();
                    let Some(record) = judged(record.map(Some)) else { continue };
                    if record.session.as_ref().is_some_and(|owner| *owner != session) {
                        continue;
                    }
                    let one =
                        Unowned { data: data_dir.clone(), base: base.clone(), folder: APP_DATA_DIR, id: record.conversation.clone(), records: vec![record] };
                    freed.add(one.remove(lane, now, Duration::ZERO));
                }
            }
            Ok(freed)
        });
        if let Some(freed) = removed.await {
            freed.log("deleted session");
        }
    }

    /// The conversations in the accounts' folders, `sessions` being every session the catalog lists; `None` where they cannot be
    /// told now.
    pub async fn kept(&self, sessions: Vec<StoredSession>, cancel: &CancellationToken) -> Option<Vec<KeptConversation>> {
        self.kept_at(mixdog_rt::wall_clock!(), sessions, cancel).await
    }

    /// [`Self::kept`] judging a file's age at `now`.
    async fn kept_at(&self, now: SystemTime, sessions: Vec<StoredSession>, cancel: &CancellationToken) -> Option<Vec<KeptConversation>> {
        let data_dir = self.data_dir.clone();
        let listed = self.on_lane(cancel, move |lane| {
            let mut found = Vec::new();
            for account in accounts(lane, &data_dir)? {
                found.extend(kept_in(lane, &account, &sessions, now)?);
            }
            Ok(Some(found))
        });
        listed.await.flatten()
    }

    /// Removes the conversation `chosen` names, if nothing resumes it, it still is what was listed and no process has it open.
    /// `ours`: this core still owns the data folder, asked right before.
    pub async fn remove_kept(
        &self,
        chosen: KeptConversation,
        sessions: Vec<StoredSession>,
        ours: Arc<dyn Fn() -> bool + Send + Sync>,
        cancel: &CancellationToken,
    ) -> KeptRemoval {
        self.remove_kept_at(mixdog_rt::wall_clock!(), chosen, sessions, ours, cancel).await
    }

    /// [`Self::remove_kept`] judging a file's age at `now`.
    async fn remove_kept_at(
        &self,
        now: SystemTime,
        chosen: KeptConversation,
        sessions: Vec<StoredSession>,
        ours: Arc<dyn Fn() -> bool + Send + Sync>,
        cancel: &CancellationToken,
    ) -> KeptRemoval {
        let data_dir = self.data_dir.clone();
        let removed = self.on_lane(cancel, move |lane| {
            let base = data_dir.join("acp-agents").join("runtime").join(&chosen.account);
            let Some(found) = kept_in(lane, &base, &sessions, now)?.into_iter().find(|kept| kept.id == chosen.id) else {
                return Ok(Some(KeptRemoval::Gone));
            };
            if !found.unowned || (found.changed, &found.session) != (chosen.changed, &chosen.session) {
                return Ok(Some(KeptRemoval::Changed));
            }
            let records = records(lane, &base, |_| true)?.into_iter().collect::<io::Result<Vec<_>>>()?;
            let records = records.into_iter().filter(|record| record.conversation == chosen.id).collect();
            let one = Unowned { data: data_dir.clone(), base, folder: APP_DATA_DIR, id: chosen.id, records };
            if !ours() {
                return Ok(None);
            }
            Ok(Some(match one.remove(lane, now, Duration::ZERO) {
                Freed { refused: 1.., .. } => KeptRemoval::Held,
                Freed { conversations: 1.., .. } => KeptRemoval::Gone,
                _ => KeptRemoval::Open,
            }))
        });
        removed.await.flatten().unwrap_or(KeptRemoval::Unknown)
    }

    async fn on_lane<R: Send + 'static>(
        &self,
        cancel: &CancellationToken,
        job: impl FnOnce(&InLane<MaintenanceIo>) -> io::Result<R> + Send + 'static,
    ) -> Option<R> {
        judged(self.lane.submit(cancel, job).ok()?.await.ok()?.map(Some))
    }
}

/// What was told, or nothing where it could not be: it is asked again at the next pass.
fn judged<T: Default>(told: io::Result<T>) -> T {
    told.unwrap_or_else(|error| {
        mixdog_rt::node_stderr!("[antigravity.files] left as they are: {error}");
        T::default()
    })
}

#[cfg(test)]
#[path = "session_files_tests.rs"]
mod tests;
