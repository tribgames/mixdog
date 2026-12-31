//! What each stored conversation names of blobs, tool results and media assets, read from the logs once and kept: only a log
//! that grew is read again. It tells what is listed; every deletion asks the owner of the store again.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_store::log_refs::BaseRef;
use mixdog_store::log_refs::DigestKey;
use mixdog_store::log_refs::LogRefs;
use mixdog_store::log_refs::hex_of;
use mixdog_store::log_refs::key_of;
use serde::Deserialize;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::millis;

const VERSION: u32 = 2;
const TURN: Duration = Duration::from_secs(1);
/// Folders beside `sessions` whose logs name blobs too (`blob_gc::collect_blobs`).
const BESIDE: [&str; 3] = ["sessions-rewrite", "migration/stage", "quarantine"];

#[derive(Clone)]
struct Log {
    len: u64,
    modified: u64,
    refs: Arc<LogRefs>,
}

/// By the log file's path below the data folder.
#[derive(Clone)]
pub struct Logs {
    logs: BTreeMap<String, Log>,
    /// The files and folders the last reading could not read or did not come to.
    unread: BTreeSet<String>,
}

/// [`Logs`] in a file: each digest once.
#[derive(Default, Serialize, Deserialize)]
struct Stored {
    version: u32,
    digests: Vec<String>,
    logs: BTreeMap<String, StoredLog>,
}

#[derive(Serialize, Deserialize)]
struct StoredLog {
    len: u64,
    modified: u64,
    base: Option<BaseRef>,
    deleted: Option<bool>,
    slots: Vec<(u32, u64)>,
    digests: Vec<(u32, u64)>,
    results: BTreeMap<String, u64>,
    assets: BTreeMap<String, u64>,
}

/// The logs read together: who names what. A conversation names what its log does and what it reads on from the logs it goes on
/// from; one that is deleted names nothing, whatever is left of its log.
#[derive(Default)]
pub struct Refs {
    /// The slot blobs in the log of each conversation.
    slots: HashMap<String, Vec<(DigestKey, u64)>>,
    /// The conversations whose log another one goes on from.
    bases: HashSet<String>,
    /// Whether every log of a conversation was read.
    whole: bool,
    /// How many conversations' logs, and other logs, name a blob.
    holders: HashMap<DigestKey, u32>,
    /// The conversations that name a tool result of a segment.
    results: HashMap<String, HashSet<String>>,
    assets: HashMap<String, HashSet<String>>,
    /// The conversations that name an attachment or picture.
    attached: HashMap<DigestKey, HashSet<String>>,
}

impl Refs {
    /// The slot blobs of the conversations `ids` nothing else names.
    pub fn only_of(&self, ids: &[&str]) -> Vec<(DigestKey, u64)> {
        let mut named: HashMap<(DigestKey, u64), u32> = HashMap::new();
        for slot in ids.iter().flat_map(|id| self.slots_of(id)) {
            *named.entry(*slot).or_default() += 1;
        }
        named.into_iter().filter(|((digest, _), by)| self.holders.get(digest) == Some(by)).map(|(slot, _)| slot).collect()
    }

    pub fn slots_of(&self, id: &str) -> &[(DigestKey, u64)] {
        self.slots.get(id).map_or(&[], Vec::as_slice)
    }

    /// Whether who names something can be told for certain.
    pub fn is_whole(&self) -> bool {
        self.whole
    }

    /// Whether a conversation other than `id` names a result of the folder `segment`.
    pub fn others_name_results(&self, segment: &str, id: Option<&str>) -> bool {
        self.results.get(segment).is_some_and(|sessions| sessions.iter().any(|session| Some(session.as_str()) != id))
    }

    pub fn asset_holders(&self, asset: &str) -> impl Iterator<Item = &str> {
        self.assets.get(asset).into_iter().flatten().map(String::as_str)
    }

    pub fn attachment_holders(&self, reference: &str) -> impl Iterator<Item = &str> {
        key_of(reference).and_then(|key| self.attached.get(&key)).into_iter().flatten().map(String::as_str)
    }

    /// Whether another conversation goes on from the log of `id`.
    pub fn is_base(&self, id: &str) -> bool {
        self.bases.contains(id)
    }
}

fn below(data: &Path, path: &Path) -> String {
    path.strip_prefix(data).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// The log files of the conversations `only`, or else all there are, by path below `data`, with their size and time; and what of
/// it could not be read. A link is gone through where conversations are laid out, as what was moved elsewhere names what it did:
/// a listed folder, `sessions/<id>` and the logs in it. Any other is not, and no folder in a `sessions/<id>` is, so the walk ends.
fn listed(lane: &InLane<MaintenanceIo>, data: &Path, only: Option<&[String]>) -> (BTreeMap<String, (u64, u64)>, BTreeSet<String>) {
    let sessions = data.join("sessions");
    let mut folders: Vec<PathBuf> = match only {
        Some(only) => only.iter().map(|id| sessions.join(id)).collect(),
        None => {
            let named = mixdog_statefile::list_dir(lane, data).unwrap_or_default();
            let copies = named.into_iter().filter(|name| name.to_lowercase().starts_with("sessions-backup"));
            BESIDE.iter().map(|name| (*name).to_owned()).chain(copies).map(|name| data.join(name)).chain([sessions.clone()]).collect()
        }
    };
    let (mut logs, mut unread) = (BTreeMap::new(), BTreeSet::new());
    let gone = |error: &std::io::Error| error.kind() == std::io::ErrorKind::NotFound;
    while let Some(dir) = folders.pop() {
        mixdog_rt::job_progress();
        let entries = match mixdog_fsio::read_dir(lane, &dir) {
            Ok(entries) => entries,
            Err(error) => {
                // What a link leads nowhere to is not gone, nor is a conversation behind the link to all of them.
                let cut = |path: &Path| mixdog_fsio::is_symlink(lane, path) && mixdog_fsio::metadata(lane, path).is_err();
                if !gone(&error) || cut(&dir) || (dir.starts_with(&sessions) && cut(&sessions)) {
                    unread.insert(below(data, &dir));
                }
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                unread.insert(below(data, &dir));
                continue;
            };
            let path = entry.path();
            let is_log = entry.file_name().to_string_lossy().starts_with("log.");
            let mut meta = mixdog_fsio::symlink_metadata(lane, &path);
            let linked = meta.as_ref().is_ok_and(std::fs::Metadata::is_symlink);
            if linked {
                if dir != sessions && !(is_log && dir.parent() == Some(sessions.as_path())) {
                    if dir.starts_with(&sessions) {
                        unread.insert(below(data, &path));
                    }
                    continue;
                }
                meta = mixdog_fsio::metadata(lane, &path);
            }
            let meta = match meta {
                Ok(meta) => meta,
                Err(error) => {
                    if linked || !gone(&error) {
                        unread.insert(below(data, &path));
                    }
                    continue;
                }
            };
            if meta.is_dir() {
                if dir == sessions || !dir.starts_with(&sessions) {
                    folders.push(path);
                }
            } else if meta.is_file() && (is_log || !path.starts_with(&sessions)) {
                logs.insert(below(data, &path), (meta.len(), meta.modified().map_or(0, millis)));
            }
        }
    }
    (logs, unread)
}

/// The conversation a log of `sessions/<id>/` is of.
fn session_of(path: &str) -> Option<&str> {
    path.strip_prefix("sessions/")?.split('/').next()
}

impl Logs {
    /// Before the first reading.
    pub fn unread() -> Self {
        Self { logs: BTreeMap::new(), unread: BTreeSet::from(["sessions".to_owned()]) }
    }

    pub fn load(lane: &InLane<MaintenanceIo>, file: &Path) -> Option<Self> {
        let stored: Stored = serde_json::from_slice(&mixdog_fsio::read(lane, file).ok()?).ok()?;
        if stored.version != VERSION {
            return None;
        }
        let digests: Vec<DigestKey> = stored.digests.iter().map(|hex| key_of(hex)).collect::<Option<_>>()?;
        let mut logs = BTreeMap::new();
        for (path, log) in stored.logs {
            let digest = |at: &u32| digests.get(*at as usize).copied();
            let refs = LogRefs {
                base: log.base,
                deleted: log.deleted,
                slots: log.slots.iter().map(|(at, bytes)| Some((digest(at)?, *bytes))).collect::<Option<_>>()?,
                digests: log.digests.iter().map(|(at, ordinal)| Some((digest(at)?, *ordinal))).collect::<Option<_>>()?,
                results: log.results,
                assets: log.assets,
            };
            logs.insert(path, Log { len: log.len, modified: log.modified, refs: Arc::new(refs) });
        }
        Some(Self { logs, unread: BTreeSet::new() })
    }

    pub fn save(&self, lane: &InLane<MaintenanceIo>, file: &Path) -> std::io::Result<()> {
        let mut places: HashMap<DigestKey, u32> = HashMap::new();
        let mut stored = Stored { version: VERSION, ..Stored::default() };
        for (path, log) in &self.logs {
            let mut place = |key: &DigestKey| {
                *places.entry(*key).or_insert_with(|| {
                    stored.digests.push(hex_of(key));
                    u32::try_from(stored.digests.len() - 1).unwrap_or(u32::MAX)
                })
            };
            let kept = StoredLog {
                len: log.len,
                modified: log.modified,
                base: log.refs.base.clone(),
                deleted: log.refs.deleted,
                slots: log.refs.slots.iter().map(|(key, bytes)| (place(key), *bytes)).collect(),
                digests: log.refs.digests.iter().map(|(key, ordinal)| (place(key), *ordinal)).collect(),
                results: log.refs.results.clone(),
                assets: log.refs.assets.clone(),
            };
            stored.logs.insert(path.clone(), kept);
        }
        super::write(lane, file, &serde_json::to_vec(&stored)?)
    }

    /// Reads the logs that changed, of the conversations `only` or else all. Whether any did; `None` when it could not be told or
    /// `stop` fired.
    pub async fn refresh(&mut self, lane: MaintenanceIo, data: &Path, only: Option<Vec<String>>, stop: &CancellationToken) -> Option<bool> {
        let (folder, of) = (data.to_path_buf(), only.clone());
        let (found, unread) = super::on_lane(lane, stop, move |lane| listed(lane, &folder, of.as_deref())).await?;
        let asked = |path: &str| only.as_ref().is_none_or(|only| session_of(path).is_some_and(|id| only.iter().any(|one| one == id)));
        let unread_before = self.unread.clone();
        self.unread.retain(|path| !asked(path));
        self.unread.extend(unread);
        let before = self.logs.len();
        self.logs.retain(|path, _| !asked(path) || found.contains_key(path));
        let mut due: Vec<(String, u64, u64)> = found
            .into_iter()
            .filter(|(path, (len, modified))| !self.logs.get(path).is_some_and(|log| (log.len, log.modified) == (*len, *modified)))
            .map(|(path, (len, modified))| (path, len, modified))
            .collect();
        let changed = !due.is_empty() || self.logs.len() != before;
        // Whoever stops this leaves told what was not come to: who names something is not known for certain until it is read.
        self.unread.extend(due.iter().map(|(path, ..)| path.clone()));
        while !due.is_empty() {
            let (folder, halt) = (data.to_path_buf(), stop.clone());
            let read = super::on_lane(lane, stop, move |lane| {
                let (began, mut read) = (mixdog_rt::time::Instant::now(), Vec::new());
                while began.elapsed() < TURN && !halt.is_cancelled() {
                    let Some((path, len, modified)) = due.pop() else { break };
                    let refs = mixdog_store::log_refs::read(lane, &folder.join(&path)).ok();
                    read.push((path, refs.map(|refs| Log { len, modified, refs: Arc::new(refs) })));
                }
                (due, read)
            });
            let (left, read) = read.await?;
            due = left;
            // One that could not be read is due again the next time.
            for (path, log) in read.into_iter().filter_map(|(path, log)| Some((path, log?))) {
                self.unread.remove(&path);
                self.logs.insert(path, log);
            }
        }
        (!stop.is_cancelled()).then_some(changed || self.unread != unread_before)
    }

    pub fn together(&self) -> Refs {
        let mut whole: BTreeMap<&str, LogRefs> = BTreeMap::new();
        for (path, log) in &self.logs {
            // Another folder's log is a holder of its own.
            whole.entry(session_of(path).unwrap_or(path)).or_default().add((*log.refs).clone());
        }
        let mut refs = Refs { whole: !self.unread.iter().any(|path| path == "sessions" || session_of(path).is_some()), ..Refs::default() };
        for (id, named) in &whole {
            for digest in named.digests.keys() {
                *refs.holders.entry(*digest).or_default() += 1;
            }
            if id.contains('/') {
                continue;
            }
            refs.slots.insert((*id).to_owned(), named.slots.iter().copied().collect());
            if named.deleted == Some(true) {
                continue;
            }
            let (mut at, mut limit, mut cut) = (named, u64::MAX, u64::MAX);
            let mut passed = HashSet::from([*id]);
            loop {
                for (segment, _) in at.results.iter().filter(|(_, ordinal)| **ordinal < limit) {
                    refs.results.entry(segment.clone()).or_default().insert((*id).to_owned());
                }
                for (asset, _) in at.assets.iter().filter(|(_, ordinal)| **ordinal < limit) {
                    refs.assets.entry(asset.clone()).or_default().insert((*id).to_owned());
                }
                for (digest, _) in at.digests.iter().filter(|(_, ordinal)| **ordinal < limit) {
                    refs.attached.entry(*digest).or_default().insert((*id).to_owned());
                }
                let Some(base) = &at.base else { break };
                refs.bases.insert(base.session.clone());
                (limit, cut) = (limit.min(cut).min(base.end), base.cut);
                match whole.get_key_value(base.session.as_str()) {
                    Some((base, next)) if passed.insert(*base) => at = next,
                    _ => {
                        refs.whole = false;
                        break;
                    }
                }
            }
        }
        refs
    }
}
