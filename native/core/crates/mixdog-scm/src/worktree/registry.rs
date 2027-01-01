//! The durable registry of managed worktrees: `<dataDir>/worktrees-v1/registry.json`, one record
//! per worktree keyed by its slug. Writes are atomic (temp file, then rename) and keep the
//! replaced version as `registry.json.bak`. A damaged registry never blocks worktree work: its
//! bytes are kept aside as `registry.json.corrupt-<ts>`, the last good copy is restored when
//! there is one, and otherwise the registry starts empty (worktree folders on disk are never
//! touched by that). Several cores may share one data dir: every change reads, edits and writes
//! under the OS lock of `registry.lock`.
//!
//! `retired.json` beside it holds the worktrees the cleanup took from a conversation that is still
//! kept, with what makes the same checkout again. They are no registry records: an earlier version
//! would roll such a record back (and could delete its branch), and it does not read this file.
//!
//! `archived.json` is the journal of those the cleanup took with uncommitted changes or unmerged commits: what it saved, where,
//! and how far it got. An earlier version, which would make them again without their changes, does not read it and finds a
//! checkout that is missing.
//!
//! Everything here is blocking file I/O: call it on the maintenance lane.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use indexmap::IndexMap;
use std::collections::BTreeSet;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

use crate::error::ScmFailure;
use crate::worktree::paths::learn;

pub const STORE_DIR: &str = "worktrees-v1";
const VERSION: u64 = 1;
/// The `state` of a record whose checkout is being archived; `extra.archiving` names the attempt. It is stored as `ready` with that
/// mark: an earlier version removes what is in a state it does not know.
pub const ARCHIVING: &str = "archiving";

/// One registry entry. Fields the engine does not interpret are kept and written back.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorktreeRecord {
    pub id: String,
    pub repo_common_dir: String,
    pub project_path: String,
    pub path: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub base_commit: Option<String>,
    pub created_at: i64,
    #[serde(default)]
    pub owner_session_id: Option<String>,
    /// `creating`, `ready`, `deleting` or `recovery`.
    pub state: String,
    #[serde(default)]
    pub merge_target: Option<String>,
    #[serde(default)]
    pub shared_session_ids: Vec<String>,
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

#[derive(Serialize, Deserialize)]
struct Document {
    version: u64,
    entries: IndexMap<String, WorktreeRecord>,
}

/// A worktree the idle cleanup removed: the record as it was, and what makes its checkout again.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Retired {
    pub record: WorktreeRecord,
    /// The branch checked out in the folder and its commit when the folder went.
    pub branch: String,
    pub head: String,
    #[serde(default)]
    pub retired_at: i64,
    /// Installed dependency folders (forward-slash, relative to the session's folder in the checkout).
    #[serde(default)]
    pub installed: Vec<String>,
    /// Ignored links the checkout held besides the recorded ones.
    #[serde(default)]
    pub links: Vec<RetiredLink>,
    /// The attempt to make the checkout again that has not ended: it names the folder the attempt builds in and signs the
    /// checkout it puts in place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<String>,
    /// The work saved with it, which `archived.json` tells: never written to `retired.json`.
    #[serde(skip)]
    pub saved: Option<Saved>,
}

impl Retired {
    fn is(&self, id: &str, owner: Option<&str>) -> bool {
        self.record.id == id && self.record.owner_session_id.as_deref() == owner
    }

    fn same(&self, other: &Self) -> bool {
        self.is(&other.record.id, other.record.owner_session_id.as_deref())
    }
}

/// The uncommitted state of an archived checkout: a commit of it at a ref of its own.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Saved {
    pub token: String,
    pub reference: String,
    pub commit: String,
    /// Stands for the names, kinds and bytes of all files saved.
    pub fingerprint: String,
    /// How many changed files and unmerged commits it held.
    pub dirty: u64,
    pub unmerged: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The folder is where it was or beside it, and nothing may be deleted.
    Moving,
    /// What stands beside its place was found to be what was saved: it can go.
    Retired,
    /// The folder is gone.
    Done,
    /// The checkout was made again and is in the registry: what was saved can go.
    Restored,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Archive {
    pub phase: Phase,
    pub entry: Retired,
    pub saved: Saved,
    /// Until the folder is gone, or was found to differ.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub left: Option<Left>,
}

/// What the folder of an archive was compared with, for who deletes it in another run.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Left {
    /// What was not saved.
    pub skipped: BTreeSet<String>,
    /// Stands for the names, kinds, bytes and modes of all other files.
    pub files: String,
    /// The bytes of all files, those not saved included, none of which was written after `before`.
    pub bytes: u64,
    pub before: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetiredLink {
    pub rel: String,
    pub target: String,
    /// `file` or `directory`; an earlier version did not write it down.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct ListDocument<T> {
    version: u64,
    entries: Vec<T>,
}

pub struct Registry {
    path: PathBuf,
    #[cfg(test)]
    full: std::sync::Mutex<Option<Box<dyn Fn() -> bool + Send>>>,
    /// How many renames of a document were made durable.
    #[cfg(test)]
    pub(crate) synced: std::sync::atomic::AtomicUsize,
}

/// A rename is on the disk once its folder is. Elsewhere than on unix a folder has no such call, and some volumes know none either.
fn sync_folder(dir: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Err(error) = std::fs::File::open(dir)?.sync_all()
        && !matches!(error.kind(), std::io::ErrorKind::Unsupported | std::io::ErrorKind::InvalidInput)
    {
        return Err(error);
    }
    let _ = dir;
    Ok(())
}

/// A ready record at `path` for tests of the modules that read records.
#[cfg(test)]
pub(crate) fn test_record(path: &std::path::Path) -> WorktreeRecord {
    WorktreeRecord {
        id: "w".into(),
        repo_common_dir: "/r/.git".into(),
        project_path: "/r".into(),
        path: path.to_string_lossy().into_owned(),
        branch: Some("w".into()),
        base_commit: None,
        created_at: 0,
        owner_session_id: None,
        state: "ready".into(),
        merge_target: None,
        shared_session_ids: Vec::new(),
        extra: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(id: &str) -> WorktreeRecord {
        WorktreeRecord {
            id: id.into(),
            repo_common_dir: "/r/.git".into(),
            project_path: "/r".into(),
            path: format!("/w/{id}"),
            branch: Some(id.into()),
            base_commit: None,
            created_at: 1,
            owner_session_id: None,
            state: "ready".into(),
            merge_target: None,
            shared_session_ids: Vec::new(),
            extra: Map::new(),
        }
    }

    #[test]
    fn records_round_trip_with_unknown_fields_and_survive_damage() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        let mut first = record("one");
        first.extra.insert("projectSubdir".into(), Value::String("pkg".into()));
        registry.put(first.clone()).unwrap();
        registry.put(record("abc")).unwrap();
        assert_eq!(registry.get("one").unwrap(), Some(first));
        assert_eq!(registry.read().unwrap().keys().map(String::as_str).collect::<Vec<_>>(), ["one", "abc"]);
        assert!(!registry.insert(record("abc")).unwrap());
        // A truncated file is set aside and the last good copy restored.
        std::fs::write(dir.path().join(STORE_DIR).join("registry.json"), b"{\"version\":1,\"entr").unwrap();
        let restored = registry.read().unwrap();
        assert_eq!(restored.len(), 1, "the backup holds the state before the last write");
        registry.delete("one").unwrap();
        assert!(registry.get("one").unwrap().is_none());
    }

    /// Every document whose rename is not on the disk could be the earlier one again after a power cut.
    #[test]
    fn the_rename_of_every_document_is_made_durable() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        registry.put(record("one")).unwrap();
        assert_eq!(registry.synced.load(std::sync::atomic::Ordering::SeqCst), 1);
        sync_folder(&dir.path().join(STORE_DIR)).unwrap();
        #[cfg(unix)]
        assert!(sync_folder(&dir.path().join("gone")).is_err());
    }

    /// Two cores on one data directory: no change of either is lost.
    #[test]
    fn changes_of_two_registries_on_one_store_are_all_kept() {
        let dir = tempfile::tempdir().unwrap();
        std::thread::scope(|scope| {
            for name in ["a", "b"] {
                let registry = Registry::new(dir.path());
                scope.spawn(move || (0..20).for_each(|n| registry.put(record(&format!("{name}{n}"))).unwrap()));
            }
        });
        assert_eq!(Registry::new(dir.path()).read().unwrap().len(), 40);
    }

    /// 1.5.9 reads `registry.json` alone: a retired worktree leaves it, no other record changes, and coming back restores it.
    #[test]
    fn a_retired_worktree_is_kept_beside_the_registry_and_comes_back_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        registry.put(record("one")).unwrap();
        registry.put(record("two")).unwrap();
        let entry = Retired {
            record: record("one"),
            branch: "one".into(),
            head: "c".into(),
            retired_at: 1,
            installed: vec!["node_modules".into()],
            links: Vec::new(),
            attempt: None,
            saved: None,
        };
        registry.retire(entry.clone()).unwrap();
        assert_eq!(registry.read().unwrap().keys().collect::<Vec<_>>(), ["two"]);
        assert_eq!(registry.retired().unwrap(), [entry]);
        assert!(!registry.unretire(WorktreeRecord { state: "creating".into(), ..record("two") }).unwrap(), "another's record is never written over");
        assert_eq!(registry.get("two").unwrap(), Some(record("two")));
        assert!(registry.unretire(record("one")).unwrap());
        assert_eq!(registry.get("one").unwrap(), Some(record("one")));
        assert!(registry.retired().unwrap().is_empty());
    }

    /// One worktree in both files, or a damaged file: settled as it is read, and what the registry holds counts.
    #[test]
    fn retired_worktrees_are_settled_against_the_registry_as_they_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let registry = Registry::new(dir.path());
        let entry = |id: &str, owner: &str| Retired {
            record: WorktreeRecord { owner_session_id: Some(owner.into()), ..record(id) },
            branch: id.into(),
            head: "c".into(),
            retired_at: 1,
            installed: Vec::new(),
            links: Vec::new(),
            attempt: None,
            saved: None,
        };
        for id in ["one", "two"] {
            registry.retire(entry(id, "mine")).unwrap();
        }
        registry.put(entry("one", "mine").record).unwrap();
        registry.put(entry("two", "another").record).unwrap();
        assert_eq!(registry.retired().unwrap(), [entry("two", "mine")], "the path another conversation got does not end this one's");
        assert!(!std::fs::read_to_string(registry.retired_path()).unwrap().contains("\"one\""), "settled for every later reader");

        std::fs::write(registry.retired_path(), b"{ cut").unwrap();
        assert_eq!(registry.retired().unwrap(), [entry("two", "mine")], "the last good copy, without what the registry holds");
        std::fs::remove_file(registry.retired_path().with_extension("json.bak")).unwrap();
        std::fs::write(registry.retired_path(), b"{ cut").unwrap();
        assert!(registry.retired().unwrap().is_empty(), "damage is set aside, never an error every turn meets");
        assert_eq!(registry.read().unwrap().len(), 2);
    }

    /// A branch a phone sent cut inside an emoji is stored as a lone surrogate escape: the registry reads it as U+FFFD, reads every
    /// other record whole, and the next write keeps both.
    #[test]
    fn a_registry_holding_half_an_emoji_is_read_whole_and_kept_by_the_next_write() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(STORE_DIR)).unwrap();
        let file = dir.path().join(STORE_DIR).join("registry.json");
        let text = r#"{"version":1,"entries":{"cut":{"id":"cut","repoCommonDir":"/r/.git","projectPath":"/r","path":"/w/cut","branch":"fix-\ud83d","createdAt":1,"state":"ready"}}}"#;
        std::fs::write(&file, text).unwrap();
        let registry = Registry::new(dir.path());
        let read = registry.read().unwrap();
        assert_eq!(read["cut"].branch.as_deref(), Some("fix-\u{fffd}"));
        assert!(registry.insert(record("second")).unwrap());
        let written = Registry::parse(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(written.entries.keys().collect::<Vec<_>>(), ["cut", "second"]);
        assert_eq!(written.entries["cut"].branch.as_deref(), Some("fix-\u{fffd}"));
    }
}

impl Registry {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(STORE_DIR).join("registry.json"),
            #[cfg(test)]
            full: std::sync::Mutex::default(),
            #[cfg(test)]
            synced: Default::default(),
        }
    }

    /// Every write fails as on a full volume while `full` says so.
    #[cfg(test)]
    pub(crate) fn full_while(&self, full: impl Fn() -> bool + Send + 'static) {
        *self.full.lock().unwrap() = Some(Box::new(full));
    }

    fn parse(bytes: &[u8]) -> Option<Document> {
        // A branch a phone sent cut inside an emoji is stored by Node with half of it: U+FFFD here.
        let mut doc = serde_json::from_slice::<Document>(&mixdog_js::json_well_formed(bytes)).ok()?;
        for record in doc.entries.values_mut().filter(|record| record.state == "ready" && record.extra.contains_key("archiving")) {
            record.state = ARCHIVING.into();
        }
        Some(doc)
    }

    fn backup(&self) -> PathBuf {
        self.path.with_extension("json.bak")
    }

    /// Every record in the order they were added, as Node's object keeps them (the lists show
    /// that order); a damaged registry is set aside and the last good copy restored.
    pub fn read(&self) -> Result<IndexMap<String, WorktreeRecord>, ScmFailure> {
        let bytes = match std::fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(IndexMap::new()),
            Err(error) => return Err(error.into()),
        };
        // The records name their checkouts in this store, whichever way the data directory is spelled.
        if let Some(store) = self.path.parent() {
            learn(store);
        }
        if let Some(doc) = Self::parse(&bytes) {
            return Ok(doc.entries);
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        let aside = self.path.with_extension(format!("json.corrupt-{stamp}"));
        std::fs::rename(&self.path, aside)?;
        match std::fs::read(self.backup()).ok().and_then(|bytes| Self::parse(&bytes)) {
            Some(doc) => {
                self.write(&doc.entries)?;
                Ok(doc.entries)
            }
            None => Ok(IndexMap::new()),
        }
    }

    fn write(&self, entries: &IndexMap<String, WorktreeRecord>) -> Result<(), ScmFailure> {
        let mut doc = Document { version: VERSION, entries: entries.clone() };
        for record in doc.entries.values_mut().filter(|record| record.state == ARCHIVING) {
            record.state = "ready".into();
        }
        self.write_document(&self.path, &doc, || {
            if self.path.exists() {
                let _ = std::fs::copy(&self.path, self.backup());
            }
        })
    }

    fn write_document(&self, path: &Path, doc: &impl Serialize, before_replace: impl FnOnce()) -> Result<(), ScmFailure> {
        let dir = path.parent().ok_or_else(|| ScmFailure::invalid("dataDir", "a directory"))?;
        std::fs::create_dir_all(dir)?;
        #[cfg(test)]
        if self.full.lock().unwrap().as_ref().is_some_and(|full| full()) {
            return Err(std::io::Error::from_raw_os_error(if cfg!(windows) { 112 } else { 28 }).into());
        }
        let bytes = serde_json::to_vec_pretty(doc).map_err(|error| ScmFailure::git(error.to_string()))?;
        let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        let written = std::fs::File::create(&temp).and_then(|mut file| {
            use std::io::Write;
            file.write_all(&bytes)?;
            file.sync_all()
        });
        if let Err(error) = written {
            // On a full volume the half of it would keep the room the next write needs.
            let _ = std::fs::remove_file(&temp);
            return Err(error.into());
        }
        before_replace();
        std::fs::rename(&temp, path)?;
        #[cfg(test)]
        self.synced.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(sync_folder(dir)?)
    }

    /// The lock a change holds from its read to its write, released with the file. A volume
    /// without file locks leaves the change as unguarded as it was before.
    fn lock(&self) -> Result<std::fs::File, ScmFailure> {
        let dir = self.path.parent().ok_or_else(|| ScmFailure::invalid("dataDir", "a directory"))?;
        std::fs::create_dir_all(dir)?;
        let file = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("registry.lock"))?;
        match file.lock() {
            Err(error) if error.kind() != std::io::ErrorKind::Unsupported => Err(error.into()),
            _ => Ok(file),
        }
    }

    fn retired_path(&self) -> PathBuf {
        self.path.with_file_name("retired.json")
    }

    fn archived_path(&self) -> PathBuf {
        self.path.with_file_name("archived.json")
    }

    /// The retired worktrees, settled against the registry: one its own conversation has there again, or a removal still being
    /// ended there, is no longer retired. A damaged file is set aside and the last good copy taken. Those archived with their
    /// work are among them.
    pub fn retired(&self) -> Result<Vec<Retired>, ScmFailure> {
        if !self.retired_path().exists() && !self.archived_path().exists() {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        let mut entries = self.settled_retired()?;
        let taken = self.settled_archives()?.into_iter().filter(|archive| matches!(archive.phase, Phase::Retired | Phase::Done));
        entries.extend(taken.map(|archive| Retired { saved: Some(archive.saved), ..archive.entry }));
        Ok(entries)
    }

    pub fn archives(&self) -> Result<Vec<Archive>, ScmFailure> {
        if !self.archived_path().exists() {
            return Ok(Vec::new());
        }
        let _lock = self.lock()?;
        self.settled_archives()
    }

    /// The archives, for a caller that holds the lock, with what a stop between the two files left undone: the record of a retired
    /// one goes, and one whose restored checkout got its record is restored.
    fn settled_archives(&self) -> Result<Vec<Archive>, ScmFailure> {
        let (mut archives, mut changed) = self.read_list::<Archive>(&self.archived_path())?;
        if archives.is_empty() {
            return Ok(archives);
        }
        let mut records = self.read()?;
        let mut ended = false;
        for archive in &mut archives {
            let Some(record) = records.get(&archive.entry.record.id) else { continue };
            let named = |key: &str| record.extra.get(key).and_then(Value::as_str) == Some(archive.saved.token.as_str());
            if archive.phase != Phase::Moving && record.state == ARCHIVING && named("archiving") {
                records.shift_remove(&archive.entry.record.id);
                ended = true;
            } else if archive.phase != Phase::Restored && named("restoredArchive") {
                archive.phase = Phase::Restored;
                changed = true;
            }
        }
        if changed && let Err(error) = self.write_list(&self.archived_path(), &archives) {
            tracing::warn!("the archived worktrees were not written back: {error}");
        }
        if ended && let Err(error) = self.write(&records) {
            tracing::warn!("the record of an archived worktree is still there: {error}");
        }
        Ok(archives)
    }

    /// Writes down that the checkout of `checked` is about to be moved, before anything is. `false`: its record is another by now.
    pub fn begin_archive(&self, archive: Archive, checked: &WorktreeRecord) -> Result<bool, ScmFailure> {
        let _lock = self.lock()?;
        let mut archives = self.settled_archives()?;
        let mut records = self.read()?;
        let Some(record) = records.get_mut(&checked.id).filter(|record| *record == checked) else { return Ok(false) };
        record.state = ARCHIVING.into();
        record.extra.insert("archiving".into(), Value::String(archive.saved.token.clone()));
        archives.push(archive);
        self.write_list(&self.archived_path(), &archives)?;
        if let Err(error) = self.write(&records) {
            archives.pop();
            if let Err(left) = self.write_list(&self.archived_path(), &archives) {
                tracing::warn!(id = %checked.id, "an archive that did not begin is still written down: {left}");
            }
            return Err(error);
        }
        Ok(true)
    }

    /// Takes the worktree of the archive `token` out of the registry: from here its folder may go.
    pub fn commit_archive(&self, token: &str) -> Result<(), ScmFailure> {
        self.change_archive(token, |archive| {
            archive.phase = Phase::Retired;
            archive.entry.retired_at = mixdog_rt::time::now_ms();
        })?;
        // Ends what is left of its record; where that fails the next reader does.
        if let Err(error) = self.archives() {
            tracing::warn!("the record of an archived worktree is still there: {error}");
        }
        Ok(())
    }

    pub fn change_archive(&self, token: &str, change: impl FnOnce(&mut Archive)) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        let mut archives = self.settled_archives()?;
        let archive = archives.iter_mut().find(|archive| archive.saved.token == token).ok_or_else(|| ScmFailure::git("The archive is not written down."))?;
        change(archive);
        self.write_list(&self.archived_path(), &archives)
    }

    /// The checkout stands at its place again: its record is as it was, and the archive is none.
    pub fn abort_archive(&self, archive: &Archive) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        let mut records = self.read()?;
        let was = &archive.entry.record;
        // As it reads now: an earlier version may have gone on with it meanwhile.
        let mut ready = records.get(&was.id).unwrap_or(was).clone();
        let marked = ready.extra.shift_remove("archiving").is_some();
        if marked || !records.contains_key(&was.id) {
            ready.state = "ready".into();
            records.insert(was.id.clone(), ready);
            self.write(&records)?;
        }
        self.drop_archive_locked(&archive.saved.token).map(|_| ())
    }

    pub fn drop_archive(&self, token: &str) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        self.drop_archive_locked(token).map(|_| ())
    }

    fn drop_archive_locked(&self, token: &str) -> Result<bool, ScmFailure> {
        let mut archives = self.settled_archives()?;
        let before = archives.len();
        archives.retain(|archive| archive.saved.token != token);
        let found = archives.len() != before;
        if found {
            self.write_list(&self.archived_path(), &archives)?;
        }
        Ok(found)
    }

    /// [`Self::retired`] for a caller that holds the lock.
    fn settled_retired(&self) -> Result<Vec<Retired>, ScmFailure> {
        let (stored, damaged) = self.read_list::<Retired>(&self.retired_path())?;
        let records = self.read()?;
        let mut entries = stored.clone();
        entries.retain(|entry| records.get(&entry.record.id).is_none_or(|now| now.owner_session_id != entry.record.owner_session_id));
        if (damaged || entries.len() != stored.len())
            && let Err(error) = self.write_list(&self.retired_path(), &entries)
        {
            tracing::warn!("the retired worktrees were not written back: {error}");
        }
        Ok(entries)
    }

    /// The entries stored at `path`, and whether the file was damaged.
    fn read_list<T: serde::de::DeserializeOwned>(&self, path: &Path) -> Result<(Vec<T>, bool), ScmFailure> {
        let parse = |bytes: Vec<u8>| serde_json::from_slice::<ListDocument<T>>(&mixdog_js::json_well_formed(&bytes)).ok().map(|doc| doc.entries);
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), false)),
            Err(error) => return Err(error.into()),
        };
        if let Some(entries) = parse(bytes) {
            return Ok((entries, false));
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        std::fs::rename(path, path.with_extension(format!("json.corrupt-{stamp}")))?;
        Ok((std::fs::read(path.with_extension("json.bak")).ok().and_then(parse).unwrap_or_default(), true))
    }

    fn write_list<T: Serialize>(&self, path: &Path, entries: &[T]) -> Result<(), ScmFailure> {
        self.write_document(path, &ListDocument { version: VERSION, entries: entries.iter().collect() }, || {
            if path.exists() {
                let _ = std::fs::copy(path, path.with_extension("json.bak"));
            }
        })
    }

    /// Takes the worktree out of the registry and keeps `entry` to make it again, in one change.
    pub fn retire(&self, entry: Retired) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        let (id, owner) = (entry.record.id.clone(), entry.record.owner_session_id.clone());
        let mut entries = self.settled_retired()?;
        entries.retain(|known| !known.is(&id, owner.as_deref()));
        entries.push(entry);
        // Written first: a stop in between leaves both, and the next pass ends the deletion the record still names.
        self.write_list(&self.retired_path(), &entries)?;
        self.drop_record(&id)
    }

    /// Puts the checkout made again back into the registry, and with that it is retired no more. `false`: the id is another's.
    pub fn unretire(&self, record: WorktreeRecord) -> Result<bool, ScmFailure> {
        let _lock = self.lock()?;
        if !self.add_record(record)? {
            return Ok(false);
        }
        if let Err(error) = self.settled_retired().and_then(|_| self.settled_archives()) {
            tracing::warn!("the restored worktree is still listed as retired: {error}");
        }
        Ok(true)
    }

    /// Changes the retired worktree `known`; `false` when there is none such any more.
    pub fn change_retired(&self, known: &Retired, change: impl FnOnce(&mut Retired)) -> Result<bool, ScmFailure> {
        let _lock = self.lock()?;
        if let Some(saved) = &known.saved {
            let mut archives = self.settled_archives()?;
            let taken = |archive: &&mut Archive| archive.saved.token == saved.token && matches!(archive.phase, Phase::Retired | Phase::Done);
            let Some(archive) = archives.iter_mut().find(taken) else { return Ok(false) };
            change(&mut archive.entry);
            self.write_list(&self.archived_path(), &archives)?;
            return Ok(true);
        }
        let mut entries = self.settled_retired()?;
        let Some(entry) = entries.iter_mut().find(|entry| entry.same(known)) else { return Ok(false) };
        change(entry);
        self.write_list(&self.retired_path(), &entries)?;
        Ok(true)
    }

    /// `false`: it was none any more.
    pub fn forget_retired(&self, known: &Retired) -> Result<bool, ScmFailure> {
        let _lock = self.lock()?;
        if let Some(saved) = &known.saved {
            return self.drop_archive_locked(&saved.token);
        }
        let mut entries = self.settled_retired()?;
        let before = entries.len();
        entries.retain(|entry| !entry.same(known));
        let found = entries.len() != before;
        if found {
            self.write_list(&self.retired_path(), &entries)?;
        }
        Ok(found)
    }

    pub fn get(&self, id: &str) -> Result<Option<WorktreeRecord>, ScmFailure> {
        Ok(self.read()?.shift_remove(id))
    }

    pub fn put(&self, record: WorktreeRecord) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        let mut entries = self.read()?;
        entries.insert(record.id.clone(), record);
        self.write(&entries)
    }

    /// Inserts a new record; `false` when the id is already taken.
    pub fn insert(&self, record: WorktreeRecord) -> Result<bool, ScmFailure> {
        let _lock = self.lock()?;
        self.add_record(record)
    }

    fn add_record(&self, record: WorktreeRecord) -> Result<bool, ScmFailure> {
        let mut entries = self.read()?;
        if entries.contains_key(&record.id) {
            return Ok(false);
        }
        entries.insert(record.id.clone(), record);
        self.write(&entries)?;
        Ok(true)
    }

    pub fn delete(&self, id: &str) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        self.drop_record(id)
    }

    fn drop_record(&self, id: &str) -> Result<(), ScmFailure> {
        let mut entries = self.read()?;
        if entries.shift_remove(id).is_some() {
            self.write(&entries)?;
        }
        Ok(())
    }
}
