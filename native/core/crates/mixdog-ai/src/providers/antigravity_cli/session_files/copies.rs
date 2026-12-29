//! What an earlier version kept of every finished turn: a whole copy of the conversation. Another conversation of the same
//! Mixdog session often holds that copy step for step, because it went on from there. The copy's checkpoint then becomes a
//! point of that other one, which `agy` can branch from as well, and the sweep takes the copy's files. A copy nothing else
//! holds, the last of a history that was compacted or rewound, stays with its session: without it such a history is sent as
//! text again, and one too long for that not at all.
//!
//! No checkpoint tells which conversation a copy was made of, nor the step it ended at: only the databases do. They are
//! copied as plain files into a folder of ours and read there, so SQLite never opens, locks or adds to one `agy` uses.

use std::collections::HashMap;

#[allow(clippy::disallowed_types, reason = "agy's own database, read in a maintenance-lane job")]
use rusqlite::Connection;
use rusqlite::OpenFlags;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use super::super::acp_wire::forks_at_message;
use super::super::binary::managed_version;
use super::*;

/// The names of the copies' checkpoints that are known to stay, a line each, in an account's runtime folder.
const KEPT: &str = "mixdog-kept-copies";
/// Where one conversation at a time is copied to be read, in an account's runtime folder.
const READING: &str = "mixdog-reading";

/// `steps.step_type` of what the user or Mixdog sent, which begins a turn, and of what the model answered.
const REQUEST: i64 = 14;
const ANSWER: i64 = 15;

/// One step of a conversation: its index, its type and the digest of its payload.
type Step = (i64, i64, [u8; 32]);

/// Copies one file of a conversation into our folder.
pub(super) type CopyFile = fn(&InLane<MaintenanceIo>, &Path, &Path) -> io::Result<u64>;

/// Why a conversation tells nothing now. It is asked again at a later pass.
enum Wait {
    /// It is in use, changed while it was read, or could not be read whole.
    Later,
    /// No other can be read now either.
    Full(io::Error),
}

pub(super) fn is_full(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded)
}

/// One checkpoint of a session, with what it states whole.
struct Named {
    path: PathBuf,
    modified: SystemTime,
    conversation: String,
    digests: Vec<Value>,
    stated: Value,
}

impl Named {
    /// None where it is damaged. One that is gone since it was listed is an error too: a turn may just have taken it.
    fn read(proof: &impl ReadProof, path: PathBuf) -> io::Result<Option<Self>> {
        let modified = mixdog_fsio::symlink_metadata(proof, &path)?.modified()?;
        let Ok(mut stated) = serde_json::from_slice::<Value>(&mixdog_fsio::read(proof, &path)?) else { return Ok(None) };
        let Some(conversation) = stated["conversation_id"].as_str().filter(|id| is_conversation_id(id)).map(str::to_owned) else { return Ok(None) };
        let Value::Array(digests) = stated["message_digests"].take() else { return Ok(None) };
        Ok(Some(Self { path, modified, conversation, digests, stated }))
    }

    fn name(&self) -> String {
        self.path.file_name().unwrap_or_default().to_string_lossy().into_owned()
    }
}

fn modified(proof: &impl ReadProof, path: &Path) -> Option<SystemTime> {
    mixdog_fsio::symlink_metadata(proof, path).ok().filter(|meta| meta.is_file())?.modified().ok()
}

fn is_copy(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|kind| kind == COPY)
}

/// Whether the copies may go: this core owns them, and the installed `agy` can branch at the points they become.
fn may_go(proof: &impl ReadProof, data: &Path, base: &Path) -> bool {
    is_ours(proof, data, &base.join(RECORDS)) && managed_version(proof, data).is_some_and(|version| forks_at_message(&version))
}

/// Removes what a pass that was killed left in `base`.
pub(super) fn clear(proof: &impl WriteProof, data: &Path, base: &Path) -> io::Result<()> {
    for name in names(proof, base)? {
        let path = base.join(&name);
        let is_unsaved = name.starts_with(KEPT) && name.ends_with(".tmp");
        if (name != READING && !is_unsaved) || is_linked(proof, base, &path) || !is_ours(proof, data, &path) {
            continue;
        }
        if is_unsaved { mixdog_fsio::remove_file(proof, &path)? } else { mixdog_fsio::remove_dir_all(proof, &path)? }
    }
    Ok(())
}

/// The checkpoint names in `base` with a copy that is not decided yet.
pub(super) fn undecided(proof: &impl ReadProof, data: &Path, base: &Path) -> io::Result<Vec<String>> {
    if !may_go(proof, data, base) {
        return Ok(Vec::new());
    }
    let kept = kept(proof, base)?;
    let copies = names(proof, &base.join(RECORDS))?.into_iter().filter(|name| is_copy(name) && !kept.contains(name));
    let keys: HashSet<String> = copies.filter_map(|name| Some(name.split('.').next()?.to_owned())).collect();
    Ok(keys.into_iter().collect())
}

fn kept(proof: &impl ReadProof, base: &Path) -> io::Result<HashSet<String>> {
    match mixdog_fsio::read_to_string(proof, base.join(KEPT)) {
        Ok(told) => Ok(told.lines().map(str::to_owned).collect()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(HashSet::new()),
        Err(error) => Err(error),
    }
}

fn keep(proof: &impl WriteProof, base: &Path, name: String) -> io::Result<()> {
    let mut kept: Vec<_> = kept(proof, base)?.into_iter().filter(|name| modified(proof, &base.join(RECORDS).join(name)).is_some()).collect();
    kept.push(name);
    write_record(proof, &base.join(KEPT), kept.join("\n").as_bytes())
}

/// The checkpoints of one name, whose copies are decided one after the other.
pub(super) struct Copies {
    base: PathBuf,
    /// Those with fewer messages first.
    named: Vec<Named>,
    /// The first that was not looked at.
    at: usize,
    kept: HashSet<String>,
    /// The conversations read so far, none where one cannot be made out.
    read: HashMap<String, Option<Vec<Step>>>,
    /// How often one was to be read, whatever came of it.
    tried: usize,
    copy_file: CopyFile,
}

impl Copies {
    pub(super) fn of(proof: &impl ReadProof, base: &Path, key: &str, copy_file: CopyFile) -> io::Result<Self> {
        let dir = base.join(RECORDS);
        let of_key = names(proof, &dir)?.into_iter().filter(|name| name.split('.').next() == Some(key) && !is_cut_off(Path::new(name)));
        let mut named: Vec<_> = of_key.filter_map(|name| Named::read(proof, dir.join(name)).transpose()).collect::<io::Result<_>>()?;
        named.sort_by_key(|one| one.digests.len());
        Ok(Self { base: base.to_path_buf(), named, at: 0, kept: kept(proof, base)?, read: HashMap::new(), tried: 0, copy_file })
    }

    /// Decides copies until one was to be read, and whether any is left to look at.
    pub(super) fn decide(&mut self, proof: &InLane<MaintenanceIo>, data: &Path, now: SystemTime) -> io::Result<bool> {
        if !may_go(proof, data, &self.base) {
            return Ok(false);
        }
        let before = self.tried;
        while self.tried == before {
            let Some(copy) = self.named.get(self.at) else { return Ok(false) };
            let is_young = now.duration_since(copy.modified).unwrap_or_default() < MIN_AGE;
            if !is_copy(&copy.name()) || is_young || self.kept.contains(&copy.name()) {
                self.at += 1;
                continue;
            }
            match self.holder(proof, self.at) {
                Ok(Some((conversation, message))) if self.make_point(proof, self.at, &conversation, &message)? => drop(self.named.remove(self.at)),
                Ok(None) => {
                    keep(proof, &self.base, self.named[self.at].name())?;
                    self.at += 1;
                }
                Ok(Some(_)) | Err(Wait::Later) => self.at += 1,
                Err(Wait::Full(error)) => return Err(error),
            }
        }
        Ok(true)
    }

    /// The longest conversation that holds all of the copy at `at`, and the message the copy ends with in it.
    fn holder(&mut self, proof: &InLane<MaintenanceIo>, at: usize) -> Result<Option<(String, String)>, Wait> {
        let copy = &self.named[at];
        let mut asked = HashSet::from([copy.conversation.clone()]);
        let longer = self.named.iter().rev().filter(|other| other.digests.starts_with(&copy.digests));
        let holders: Vec<String> = longer.map(|other| other.conversation.clone()).filter(|id| asked.insert(id.clone())).collect();
        if holders.is_empty() {
            return Ok(None);
        }
        // Asked before anything is read: a session that is in use would have it read at every pass.
        for id in &asked {
            Files::at_rest(proof, &self.base, id)?;
        }
        let copy = copy.conversation.clone();
        self.see(proof, &copy)?;
        for id in holders {
            self.see(proof, &id)?;
            if let (Some(copy), Some(whole)) = (&self.read[&copy], &self.read[&id])
                && let Some(message) = end_in(copy, whole)
            {
                return Ok(Some((id, message)));
            }
        }
        Ok(None)
    }

    fn see(&mut self, proof: &InLane<MaintenanceIo>, id: &str) -> Result<(), Wait> {
        if !self.read.contains_key(id) {
            mixdog_rt::job_progress();
            self.tried += 1;
            let steps = steps(proof, &self.base, id, self.copy_file)?;
            self.read.insert(id.to_owned(), steps);
        }
        Ok(())
    }

    /// Has the checkpoint of the copy at `at` name message `message` of `conversation`; false where a turn came first.
    fn make_point(&self, proof: &impl WriteProof, at: usize, conversation: &str, message: &str) -> io::Result<bool> {
        let copy = &self.named[at];
        let claim = self.base.join(CLAIMS).join(&copy.conversation);
        let is_new = !mixdog_fsio::exists(proof, &claim)?;
        mixdog_fsio::create_dir_all(proof, self.base.join(CLAIMS))?;
        // A turn about to load the copy claims it first and waits here, for as long as two small files take.
        let _held = match ended_claim(proof, &claim, File::options().create(true)) {
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            held => held?,
        };
        let [holder, ..] = session_paths(&self.base.join(APP_DATA_DIR), conversation);
        let is_same = modified(proof, &copy.path) == Some(copy.modified) && modified(proof, &holder).is_some();
        let made = if is_same { copy.become_point(proof, conversation, message) } else { Ok(()) };
        if is_new {
            let _ = mixdog_fsio::remove_file(proof, &claim);
        }
        made.map(|()| is_same)
    }
}

impl Named {
    fn become_point(&self, proof: &impl WriteProof, conversation: &str, message: &str) -> io::Result<()> {
        let point = self.path.with_extension(POINT);
        // A turn that ended there since has its own.
        if !mixdog_fsio::exists(proof, &point)? {
            let mut stated = self.stated.clone();
            stated["conversation_id"] = conversation.into();
            stated["message_id"] = message.into();
            stated["message_digests"] = self.digests.clone().into();
            write_record(proof, &point, &serde_json::to_vec(&stated)?)?;
        }
        mixdog_fsio::remove_file(proof, &self.path)
    }
}

/// How the files of a conversation no process has were found: the same again after they were copied, the copy is whole.
#[derive(PartialEq, Eq)]
struct Files {
    store: Option<(u64, SystemTime)>,
    log: Option<(u64, SystemTime)>,
    claimed: Option<SystemTime>,
}

impl Files {
    fn at_rest(proof: &impl WriteProof, base: &Path, id: &str) -> Result<Self, Wait> {
        let claim = base.join(CLAIMS).join(id);
        match ended_claim(proof, &claim, &mut File::options()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(Wait::Later),
            _ => {}
        }
        let [store, log, ..] = session_paths(&base.join(APP_DATA_DIR), id);
        let found = |path: &Path| match mixdog_fsio::symlink_metadata(proof, path).and_then(|meta| Ok((meta.len(), meta.modified()?))) {
            Ok(found) => Ok(Some(found)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(_) => Err(Wait::Later),
        };
        Ok(Self { store: found(&store)?, log: found(&log)?, claimed: modified(proof, &claim) })
    }
}

/// The steps of conversation `id`, read in a copy of its files; none where it is gone or its whole files make no sense.
fn steps(proof: &InLane<MaintenanceIo>, base: &Path, id: &str, copy_file: CopyFile) -> Result<Option<Vec<Step>>, Wait> {
    let before = Files::at_rest(proof, base, id)?;
    let ([store, log, ..], dir) = (session_paths(&base.join(APP_DATA_DIR), id), base.join(READING));
    let Some((store_len, _)) = before.store else { return Ok(None) };
    if is_linked(proof, base, &store) || is_linked(proof, base, &dir) {
        return Err(Wait::Later);
    }
    let copy = dir.join("read.db");
    let copied = (|| {
        let _ = mixdog_fsio::remove_dir_all(proof, &dir);
        mixdog_fsio::create_dir_all(proof, &dir)?;
        let is_whole = copy_file(proof, &store, &copy)? == store_len;
        // What a process that was killed had not put into the database yet.
        let log_len = before.log.map_or(0, |(len, _)| len);
        Ok::<_, io::Error>(is_whole && (log_len == 0 || copy_file(proof, &log, &dir.join("read.db-wal"))? == log_len))
    })();
    let steps = match copied {
        Ok(true) if Files::at_rest(proof, base, id).is_ok_and(|after| after == before) => match steps_in(&copy) {
            Ok(steps) => Ok(Some(steps)),
            Err(error) if is_answer(&error) => Ok(None),
            Err(error) if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DiskFull) => Err(Wait::Full(io::ErrorKind::StorageFull.into())),
            Err(_) => Err(Wait::Later),
        },
        Err(error) if is_full(&error) => Err(Wait::Full(error)),
        _ => Err(Wait::Later),
    };
    let _ = mixdog_fsio::remove_dir_all(proof, &dir);
    steps
}

/// Whether the content of the database is what failed, and not the reading of it.
fn is_answer(error: &rusqlite::Error) -> bool {
    use rusqlite::ErrorCode;
    match error.sqlite_error() {
        // `SQLITE_ERROR`: it has no such table or column.
        Some(failed) => failed.extended_code == rusqlite::ffi::SQLITE_ERROR || matches!(failed.code, ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt),
        None => matches!(error, rusqlite::Error::FromSqlConversionFailure(..) | rusqlite::Error::InvalidColumnType(..)),
    }
}

#[allow(clippy::disallowed_types, reason = "a copy of agy's own database, read in a maintenance-lane job")]
fn steps_in(copy: &Path) -> rusqlite::Result<Vec<Step>> {
    let store = Connection::open_with_flags(copy, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    let mut steps = store.prepare("SELECT idx, step_type, step_payload FROM steps ORDER BY idx")?;
    let step = |row: &rusqlite::Row<'_>| {
        let payload = row.get_ref(2)?.as_bytes_or_null()?.unwrap_or_default();
        Ok((row.get(0)?, row.get(1)?, Sha256::digest(payload).into()))
    };
    steps.query_map([], step)?.collect()
}

/// The id of the message `copy` ends with, if `whole` begins with the same steps and only another turn follows them.
fn end_in(copy: &[Step], whole: &[Step]) -> Option<String> {
    let after = whole.strip_prefix(copy)?;
    let last = copy.iter().rfind(|(_, kind, _)| matches!(*kind, REQUEST | ANSWER))?;
    let is_end = last.1 == ANSWER && after.first().is_none_or(|(_, kind, _)| *kind == REQUEST);
    // `agy` names a message by the index of its step.
    is_end.then(|| format!("step-{}", last.0))
}
