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
//! Everything here is blocking file I/O: call it on the maintenance lane.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "every blocking std::fs call in this module is the body of a lane job")]

use indexmap::IndexMap;
use std::path::Path;
use std::path::PathBuf;

use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;

use crate::error::ScmFailure;

pub const STORE_DIR: &str = "worktrees-v1";
const VERSION: u64 = 1;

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
    /// The checkout is being made again: what an interrupted attempt left is discarded.
    #[serde(default)]
    pub restoring: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RetiredLink {
    pub rel: String,
    pub target: String,
}

#[derive(Default, Serialize, Deserialize)]
struct RetiredDocument {
    version: u64,
    entries: Vec<Retired>,
}

pub struct Registry {
    path: PathBuf,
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
            restoring: false,
        };
        registry.retire(entry.clone()).unwrap();
        assert_eq!(registry.read().unwrap().keys().collect::<Vec<_>>(), ["two"]);
        assert_eq!(registry.retired().unwrap(), [entry]);
        registry.unretire(record("one")).unwrap();
        assert_eq!(registry.get("one").unwrap(), Some(record("one")));
        assert!(registry.retired().unwrap().is_empty());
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
        Self { path: data_dir.join(STORE_DIR).join("registry.json") }
    }

    fn parse(bytes: &[u8]) -> Option<Document> {
        // A branch a phone sent cut inside an emoji is stored by Node with half of it: U+FFFD here.
        serde_json::from_slice::<Document>(&mixdog_js::json_well_formed(bytes)).ok()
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
        let doc = Document { version: VERSION, entries: entries.clone() };
        self.write_document(&self.path, &doc, || {
            if self.path.exists() {
                let _ = std::fs::copy(&self.path, self.backup());
            }
        })
    }

    fn write_document(&self, path: &Path, doc: &impl Serialize, before_replace: impl FnOnce()) -> Result<(), ScmFailure> {
        let dir = path.parent().ok_or_else(|| ScmFailure::invalid("dataDir", "a directory"))?;
        std::fs::create_dir_all(dir)?;
        let bytes = serde_json::to_vec_pretty(doc).map_err(|error| ScmFailure::git(error.to_string()))?;
        let temp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        {
            use std::io::Write;
            let mut file = std::fs::File::create(&temp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
        }
        before_replace();
        std::fs::rename(&temp, path)?;
        Ok(())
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

    /// The retired worktrees; a damaged file is set aside (their branches stay, only the folders cannot be made again).
    pub fn retired(&self) -> Result<Vec<Retired>, ScmFailure> {
        let path = self.retired_path();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        if let Ok(doc) = serde_json::from_slice::<RetiredDocument>(&mixdog_js::json_well_formed(&bytes)) {
            return Ok(doc.entries);
        }
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
        std::fs::rename(&path, path.with_extension(format!("json.corrupt-{stamp}")))?;
        Ok(Vec::new())
    }

    fn write_retired(&self, entries: Vec<Retired>) -> Result<(), ScmFailure> {
        self.write_document(&self.retired_path(), &RetiredDocument { version: VERSION, entries }, || {})
    }

    fn drop_retired(&self, id: &str, owner: Option<&str>) -> Result<(), ScmFailure> {
        let mut entries = self.retired()?;
        let before = entries.len();
        entries.retain(|entry| !(entry.record.id == id && entry.record.owner_session_id.as_deref() == owner));
        if entries.len() != before { self.write_retired(entries) } else { Ok(()) }
    }

    /// Writes `entry` over the one of the same worktree and owner.
    pub fn put_retired(&self, entry: Retired) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        let mut entries = self.retired()?;
        entries.retain(|known| !(known.record.id == entry.record.id && known.record.owner_session_id == entry.record.owner_session_id));
        entries.push(entry);
        self.write_retired(entries)
    }

    /// Takes the worktree out of the registry and keeps `entry` to make it again, in one change.
    pub fn retire(&self, entry: Retired) -> Result<(), ScmFailure> {
        let id = entry.record.id.clone();
        // Written first: a stop in between leaves both, and the next pass ends the deletion the record still names.
        self.put_retired(entry)?;
        self.delete(&id)
    }

    /// Puts the checkout made again back into the registry and forgets that it was retired.
    pub fn unretire(&self, record: WorktreeRecord) -> Result<(), ScmFailure> {
        let (id, owner) = (record.id.clone(), record.owner_session_id.clone());
        self.put(record)?;
        self.forget_retired(&id, owner.as_deref())
    }

    pub fn forget_retired(&self, id: &str, owner: Option<&str>) -> Result<(), ScmFailure> {
        let _lock = self.lock()?;
        self.drop_retired(id, owner)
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
        let mut entries = self.read()?;
        if entries.shift_remove(id).is_some() {
            self.write(&entries)?;
        }
        Ok(())
    }
}
