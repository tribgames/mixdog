//! What each stored conversation names of blobs, tool results and media assets, read from the logs once and kept: only a log
//! that grew is read again. It tells what is listed; every deletion asks the owner of the store again.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_store::log_refs::DigestKey;
use mixdog_store::log_refs::LogRefs;
use mixdog_store::log_refs::hex_of;
use mixdog_store::log_refs::key_of;
use serde::Deserialize;
use serde::Serialize;
use tokio_util::sync::CancellationToken;

const VERSION: u32 = 1;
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
#[derive(Clone, Default)]
pub struct Logs(BTreeMap<String, Log>);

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
    base: Option<String>,
    slots: Vec<(u32, u64)>,
    digests: Vec<u32>,
    results: Vec<String>,
    assets: Vec<String>,
}

/// What one conversation names.
#[derive(Clone, Default)]
pub struct Named {
    pub base: Option<String>,
    pub slots: Vec<(DigestKey, u64)>,
    pub digests: Vec<DigestKey>,
}

/// The logs read together: who names what.
#[derive(Default)]
pub struct Refs {
    pub sessions: HashMap<String, Named>,
    /// How many conversations and other logs name a blob.
    holders: HashMap<DigestKey, u32>,
    /// The conversations that name a tool result of a segment.
    results: HashMap<String, HashSet<String>>,
    assets: HashMap<String, HashSet<String>>,
    /// The conversations that name an attachment or picture.
    attached: HashMap<DigestKey, Vec<String>>,
}

impl Refs {
    /// The slot blobs of conversation `id` nothing else names.
    pub fn only_of(&self, id: &str) -> Vec<(DigestKey, u64)> {
        let slots = self.sessions.get(id).into_iter().flat_map(|named| &named.slots);
        slots.filter(|(digest, _)| self.holders.get(digest) == Some(&1)).copied().collect()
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

    /// The conversations whose log another one goes on from.
    pub fn bases(&self) -> HashSet<&str> {
        self.sessions.values().filter_map(|named| named.base.as_deref()).collect()
    }
}

fn millis(at: SystemTime) -> u64 {
    u64::try_from(at.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_millis()).unwrap_or(u64::MAX)
}

/// The log files there are, by path below `data`, with their size and time.
fn listed(lane: &InLane<MaintenanceIo>, data: &Path) -> BTreeMap<String, (u64, u64)> {
    let copies = mixdog_statefile::list_dir(lane, data).unwrap_or_default().into_iter().filter(|name| name.to_lowercase().starts_with("sessions-backup"));
    let mut unread: Vec<PathBuf> =
        BESIDE.iter().map(|name| (*name).to_owned()).chain(copies).chain(["sessions".to_owned()]).map(|name| data.join(name)).collect();
    let mut logs = BTreeMap::new();
    while let Some(dir) = unread.pop() {
        mixdog_rt::job_progress();
        if mixdog_fsio::is_symlink(lane, &dir) {
            continue;
        }
        for entry in mixdog_fsio::read_dir(lane, &dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = mixdog_fsio::symlink_metadata(lane, &path) else { continue };
            if meta.is_dir() {
                unread.push(path);
            } else if meta.is_file()
                && (entry.file_name().to_string_lossy().starts_with("log.") || !path.starts_with(data.join("sessions")))
                && let Ok(below) = path.strip_prefix(data)
            {
                logs.insert(below.to_string_lossy().replace('\\', "/"), (meta.len(), meta.modified().map_or(0, millis)));
            }
        }
    }
    logs
}

/// The conversation a log of `sessions/<id>/` is of.
fn session_of(path: &str) -> Option<&str> {
    path.strip_prefix("sessions/")?.split('/').next()
}

impl Logs {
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
                slots: log.slots.iter().map(|(at, bytes)| Some((digest(at)?, *bytes))).collect::<Option<_>>()?,
                digests: log.digests.iter().map(digest).collect::<Option<_>>()?,
                results: log.results.into_iter().collect(),
                assets: log.assets.into_iter().collect(),
            };
            logs.insert(path, Log { len: log.len, modified: log.modified, refs: Arc::new(refs) });
        }
        Some(Self(logs))
    }

    pub fn save(&self, lane: &InLane<MaintenanceIo>, file: &Path) -> std::io::Result<()> {
        let mut places: HashMap<DigestKey, u32> = HashMap::new();
        let mut stored = Stored { version: VERSION, ..Stored::default() };
        for (path, log) in &self.0 {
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
                slots: log.refs.slots.iter().map(|(key, bytes)| (place(key), *bytes)).collect(),
                digests: log.refs.digests.iter().map(&mut place).collect(),
                results: log.refs.results.iter().cloned().collect(),
                assets: log.refs.assets.iter().cloned().collect(),
            };
            stored.logs.insert(path.clone(), kept);
        }
        super::write(lane, file, &serde_json::to_vec(&stored)?)
    }

    /// Reads the logs that changed. Whether any did; `None` when it could not be told or `stop` fired.
    pub async fn refresh(&mut self, lane: MaintenanceIo, data: &Path, stop: &CancellationToken) -> Option<bool> {
        let folder = data.to_path_buf();
        let found = super::on_lane(lane, stop, move |lane| listed(lane, &folder)).await?;
        let before = self.0.len();
        self.0.retain(|path, _| found.contains_key(path));
        let mut due: Vec<(String, u64, u64)> = found
            .into_iter()
            .filter(|(path, (len, modified))| !self.0.get(path).is_some_and(|log| (log.len, log.modified) == (*len, *modified)))
            .map(|(path, (len, modified))| (path, len, modified))
            .collect();
        let changed = !due.is_empty() || self.0.len() != before;
        while !due.is_empty() {
            let (folder, halt) = (data.to_path_buf(), stop.clone());
            let read = super::on_lane(lane, stop, move |lane| {
                let (began, mut read) = (mixdog_rt::time::Instant::now(), Vec::new());
                while began.elapsed() < TURN && !halt.is_cancelled() {
                    let Some((path, len, modified)) = due.pop() else { break };
                    // One that cannot be read now is due again the next time.
                    if let Ok(refs) = mixdog_store::log_refs::read(lane, &folder.join(&path)) {
                        read.push((path, Log { len, modified, refs: Arc::new(refs) }));
                    }
                }
                (due, read)
            });
            let (left, read) = read.await?;
            due = left;
            self.0.extend(read);
        }
        (!stop.is_cancelled()).then_some(changed)
    }

    pub fn together(&self) -> Refs {
        let mut whole: BTreeMap<&str, LogRefs> = BTreeMap::new();
        for (path, log) in &self.0 {
            // Another folder's log is a holder of its own.
            whole.entry(session_of(path).unwrap_or(path)).or_default().add((*log.refs).clone());
        }
        let mut refs = Refs::default();
        for (id, named) in whole {
            for digest in &named.digests {
                *refs.holders.entry(*digest).or_default() += 1;
            }
            if id.contains('/') {
                continue;
            }
            for segment in named.results {
                refs.results.entry(segment).or_default().insert(id.to_owned());
            }
            for asset in named.assets {
                refs.assets.entry(asset).or_default().insert(id.to_owned());
            }
            for digest in &named.digests {
                refs.attached.entry(*digest).or_default().push(id.to_owned());
            }
            let digests = named.digests.into_iter().collect();
            refs.sessions.insert(id.to_owned(), Named { base: named.base, slots: named.slots.into_iter().collect(), digests });
        }
        refs
    }
}
