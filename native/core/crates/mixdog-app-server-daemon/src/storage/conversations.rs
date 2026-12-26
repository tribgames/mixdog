//! The stored conversations and what only they hold: their logs, their tool results, and the blobs no other log names. Deleted
//! as their own list deletes them.

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_app_protocol::v2::storage::StorageItemDetail;
use mixdog_app_protocol::v2::storage::StorageKind;
use mixdog_app_protocol::v2::storage::StorageOwner;
use mixdog_app_protocol::v2::storage::StorageRefusal;
use mixdog_core_api::domain::ownership::Ownership;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::delete::row_cwds;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_store::log_refs::hex_of;
use mixdog_store::offload_sources::safe_segment;
use mixdog_store::offload_sources::segment_key;
use mixdog_store::sqlite::SqliteStore;
use tokio_util::sync::CancellationToken;

use super::keepers::Around;
use super::keepers::Found;
use super::keepers::Keeper;
use super::keepers::Refused;
use super::keepers::Removal;
use super::keepers::Session;
use super::on_lane;
use crate::temp_sweep::HeldSessions;
use crate::temp_sweep::Standing;
use crate::temp_sweep::TempSessions;

/// The conversations themselves, as the running core has them.
#[async_trait]
pub trait Conversations: Send + Sync {
    /// Whether they may be judged and deleted now: this core owns the data folder, and none is still being converted.
    fn is_ready(&self) -> bool;
    /// Whether this core still owns the data folder: asked before anything of it is deleted or written.
    fn owns(&self) -> bool;
    async fn sessions(&self) -> Result<Vec<Session>, String>;
    /// [`crate::temp_sweep::HeldSessions`], asked before [`Self::sessions`].
    fn held(&self) -> Vec<String>;
    /// Whether anything of the session runs or may use its files; `true` when that is not known.
    async fn in_use(&self, id: &str) -> bool;
    /// The conversations at work now.
    async fn at_work(&self) -> Vec<String>;
    /// Whether the session is an agent's whose report no parent has read yet.
    async fn is_unread(&self, id: &str) -> Result<bool, String>;
    /// `false` when the session's own admission refused.
    async fn delete(&self, id: &str, activity: i64, cancel: &CancellationToken) -> Result<bool, String>;
    /// Deletes those of `candidates`, results of the session `own`, which is gone, that no stored conversation references.
    async fn prune_results(&self, own: &str, candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool;
    /// Takes back those of `blobs` that nothing names any more: the bytes freed, or `None` when it could not be told now.
    async fn collect(&self, blobs: Vec<String>, cancel: &CancellationToken) -> Option<u64>;
}

/// [`Conversations`] of the running core.
pub struct CoreConversations {
    pub data: PathBuf,
    pub lane: MaintenanceIo,
    pub index: Arc<SqliteStore>,
    pub held: HeldSessions,
    pub directory: Arc<SessionDirectory>,
    pub temps: Arc<dyn TempSessions>,
    pub ownership: Arc<dyn Ownership>,
    pub migration_ready: Arc<AtomicBool>,
}

#[async_trait]
impl Conversations for CoreConversations {
    fn is_ready(&self) -> bool {
        self.migration_ready.load(Ordering::Acquire) && self.owns()
    }

    fn owns(&self) -> bool {
        self.ownership.revalidate().is_ok()
    }

    async fn sessions(&self) -> Result<Vec<Session>, String> {
        let listed = self.index.list_sessions(true, None, None).await.map_err(|error| error.to_string())?;
        let session = |row: serde_json::Map<String, serde_json::Value>| {
            let activity = mixdog_core_session::session::sub_agent_retention::activity_at(&row) as i64;
            let row = serde_json::Value::Object(row);
            let text = |at: &str| row.pointer(at).and_then(serde_json::Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
            Session {
                id: text("/id").unwrap_or_default(),
                title: ["/title", "/preview", "/agentTag", "/agent"].into_iter().find_map(text).unwrap_or_default(),
                cwds: row_cwds(&row),
                project: text("/desktopSession/projectPath"),
                activity,
                agent_only: row["visibility"] == "agent-only",
                parent: text("/ownerSessionId").or_else(|| text("/parentSessionId")),
                retired: row["retiredAt"].as_f64().is_some_and(|at| at > 0.0),
            }
        };
        Ok(listed.into_iter().map(|listed| session(listed.row)).collect())
    }

    fn held(&self) -> Vec<String> {
        (self.held)()
    }

    async fn in_use(&self, id: &str) -> bool {
        self.temps.in_use(id).await
    }

    async fn at_work(&self) -> Vec<String> {
        let mut at_work = Vec::new();
        for id in self.directory.loaded_ids() {
            if self.temps.in_use(id.as_str()).await {
                at_work.push(id.as_str().to_owned());
            }
        }
        at_work
    }

    async fn is_unread(&self, id: &str) -> Result<bool, String> {
        Ok(matches!(self.temps.standing(id).await?, Standing::Agent { heard: false }))
    }

    async fn delete(&self, id: &str, activity: i64, cancel: &CancellationToken) -> Result<bool, String> {
        self.directory.delete_chosen(id, activity as f64, cancel).await.map_err(|error| error.to_string())
    }

    async fn prune_results(&self, own: &str, candidates: Vec<PathBuf>, cancel: &CancellationToken) -> bool {
        self.temps.prune_results(own, false, candidates, cancel).await
    }

    async fn collect(&self, blobs: Vec<String>, cancel: &CancellationToken) -> Option<u64> {
        let (data, ownership, stop, chosen) = (self.data.clone(), self.ownership.clone(), cancel.clone(), blobs.into_iter().collect::<HashSet<_>>());
        let collected = on_lane(self.lane, cancel, move |lane| mixdog_store::blob_gc::collect_chosen_blobs(lane, &data, &*ownership, &chosen, &stop));
        match collected.await? {
            Ok(report) => report.completed().then_some(report.deleted_bytes),
            Err(error) => {
                tracing::warn!(%error, "the blobs of deleted conversations were not taken back");
                None
            }
        }
    }
}

pub struct ConversationKeeper {
    pub data: PathBuf,
    pub lane: MaintenanceIo,
    pub sessions: Arc<dyn Conversations>,
}

/// The subject of a folder of tool results whose session is gone.
const RESULTS: &str = "results/";
/// Blobs lie in units of this on the usual volumes.
const UNIT: u64 = 4096;

/// A folder of tool results no session there is owns.
struct Results {
    segment: String,
    /// The results in it, and what it is like; `None` when it cannot be read.
    held: Option<(Vec<PathBuf>, String)>,
}

/// The names in `dir`, none where it is not there.
fn names_in(lane: &InLane<MaintenanceIo>, dir: &Path) -> std::io::Result<Vec<String>> {
    match mixdog_statefile::list_dir(lane, dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        listed => listed,
    }
}

/// Whether nothing is at `path`: what cannot be asked may be there.
pub(crate) fn is_gone(lane: &InLane<MaintenanceIo>, path: &Path) -> bool {
    mixdog_fsio::symlink_metadata(lane, path).is_err_and(|error| matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory))
}

impl ConversationKeeper {
    fn stamp(session: &Session) -> String {
        session.activity.to_string()
    }

    /// The blobs conversation `id` holds, by their names: what is looked at once it is gone, for nothing else may name them then.
    pub fn blobs_of(around: &Around, id: &str) -> Vec<String> {
        around.refs.iter().flat_map(|refs| refs.slots_of(id)).map(|(digest, _)| hex_of(digest)).collect()
    }

    fn found(&self, session: &Session, around: &Around) -> Found {
        let mut found = Found::new(session.id.clone(), Self::stamp(session));
        found.name = session.title.clone();
        found.detail = StorageItemDetail {
            owner: Some(session.owner()),
            owner_title: session.parent.as_ref().filter(|_| session.agent_only).and_then(|id| around.title(id)),
            project_path: session.project.clone(),
            last_used_at: (session.activity > 0).then_some(session.activity),
            ..StorageItemDetail::default()
        };
        found.in_use = session.is_kept().then_some(StorageRefusal::Kept);
        found.whole = around.refs.is_some();
        let Some(refs) = &around.refs else { return found };
        // A conversation that goes on from this one reads its log on.
        if !refs.is_base(&session.id) {
            found.paths.push(self.data.join("sessions").join(&session.id));
            found.beside = refs.only_of(&session.id).iter().map(|(_, bytes)| bytes.next_multiple_of(UNIT)).sum();
        }
        let segment = safe_segment(&session.id);
        if !refs.others_name_results(&segment_key(&segment), Some(&session.id)) {
            found.paths.push(self.data.join("tool-results").join(segment));
        }
        found.along = mixdog_tools::exec::session_scratch_dir(&self.data, &session.id).into_iter().collect();
        found
    }

    /// The folders of tool results the sessions there are own, by their keys.
    fn owned_results(around: &Around) -> HashSet<String> {
        around.sessions.keys().chain(&*around.held).map(|id| segment_key(&safe_segment(id))).collect()
    }

    /// The folders of tool results no session there is owns; an error when the folder that holds them cannot be read.
    async fn results(&self, around: &Around, cancel: &CancellationToken) -> Option<std::io::Result<Vec<Results>>> {
        let owned = Self::owned_results(around);
        let data = self.data.clone();
        on_lane(self.lane, cancel, move |lane| {
            let root = data.join("tool-results");
            let mut found = Vec::new();
            for segment in names_in(lane, &root)? {
                mixdog_rt::job_progress();
                let folder = root.join(&segment);
                if safe_segment(&segment) != segment || owned.contains(&segment_key(&segment)) || mixdog_statefile::link_below(lane, &data, &folder).is_some() {
                    continue;
                }
                let held = names_in(lane, &folder).ok().map(|mut names| {
                    names.sort();
                    let stamp = names.join("\n");
                    (names.into_iter().filter(|name| name.ends_with(".txt")).map(|name| folder.join(name)).collect(), stamp)
                });
                found.push(Results { segment, held });
            }
            Ok(found)
        })
        .await
    }

    async fn remove_results(&self, segment: &str, removal: &Removal<'_>) -> Result<(), Refused> {
        let results = self.results(removal.around, removal.cancel).await.and_then(Result::ok).ok_or(StorageRefusal::Unknown)?;
        let root = self.data.join("tool-results");
        let folder = root.join(segment);
        let Some(Results { held, .. }) = results.into_iter().find(|found| found.segment == segment) else {
            // Gone, or a session owns it again.
            if Self::owned_results(removal.around).contains(&segment_key(segment)) {
                return Err(StorageRefusal::Changed.into());
            }
            let gone = on_lane(self.lane, removal.cancel, move |lane| is_gone(lane, &folder)).await;
            return if gone == Some(true) { Ok(()) } else { Err(StorageRefusal::Unknown.into()) };
        };
        let (files, stamp) = held.ok_or(StorageRefusal::Unknown)?;
        if !(removal.same)(&stamp) {
            return Err(StorageRefusal::Changed.into());
        }
        if !self.sessions.prune_results(segment, files.clone(), removal.cancel).await {
            return Err(StorageRefusal::Unknown.into());
        }
        let whole = CancellationToken::new();
        let left = on_lane(self.lane, &whole, move |lane| {
            let left = !files.iter().all(|path| is_gone(lane, path));
            let last = mixdog_statefile::Last { unused: true, unchanged: !left, allowed: true };
            if mixdog_statefile::last_check(lane, &root, &folder, last).is_ok() {
                let _ = mixdog_fsio::remove_dir(lane, &folder);
            }
            left
        });
        if left.await.unwrap_or(true) { Err(StorageRefusal::Needed.into()) } else { Ok(()) }
    }
}

#[async_trait]
impl Keeper for ConversationKeeper {
    fn kind(&self) -> StorageKind {
        StorageKind::Conversations
    }
    fn tag(&self) -> &'static str {
        "c"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["sessions", "sessions-rewrite", "blobs", "tool-results"]
    }
    fn names_refs(&self) -> bool {
        true
    }

    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let mut found: Vec<Found> = Vec::new();
        for session in around.sessions.values() {
            let mut one = self.found(session, around);
            if one.in_use.is_none() {
                one.in_use = self.busy(&session.id, None).await;
            }
            found.push(one);
        }
        let Some(refs) = &around.refs else { return Ok(found) };
        let results = match self.results(around, cancel).await.ok_or("the tool results were not read")? {
            Ok(results) => results,
            Err(error) => {
                tracing::warn!(%error, "the tool results of sessions that are gone were not listed");
                return Ok(found);
            }
        };
        for Results { segment, held } in results {
            let unread = held.is_none();
            let mut one = Found::new(format!("{RESULTS}{segment}"), held.map_or_else(String::new, |(_, stamp)| stamp));
            one.detail.owner = Some(StorageOwner::Orphan);
            one.in_use = if refs.others_name_results(&segment_key(&segment), None) {
                Some(StorageRefusal::Needed)
            } else {
                (unread || !refs.is_whole()).then_some(StorageRefusal::Unknown)
            };
            one.safe = one.in_use.is_none();
            one.paths = vec![self.data.join("tool-results").join(segment)];
            found.push(one);
        }
        Ok(found)
    }

    async fn busy(&self, subject: &str, listed: Option<StorageRefusal>) -> Option<StorageRefusal> {
        if subject.starts_with(RESULTS) || listed == Some(StorageRefusal::Kept) {
            return listed;
        }
        if self.sessions.in_use(subject).await {
            return Some(StorageRefusal::Running);
        }
        match self.sessions.is_unread(subject).await {
            Ok(unread) => unread.then_some(StorageRefusal::Unread),
            Err(_) => Some(StorageRefusal::Unknown),
        }
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        if let Some(segment) = removal.subject.strip_prefix(RESULTS) {
            return self.remove_results(segment, removal).await;
        }
        let Some(session) = removal.around.sessions.get(removal.subject) else { return Ok(()) };
        if session.is_kept() {
            return Err(StorageRefusal::Kept.into());
        }
        if let Some(reason) = self.busy(&session.id, None).await {
            return Err(reason.into());
        }
        if !(removal.same)(&Self::stamp(session)) {
            return Err(StorageRefusal::Changed.into());
        }
        match self.sessions.delete(&session.id, session.activity, removal.cancel).await {
            Ok(true) => Ok(()),
            // Its own admission saw what came between.
            Ok(false) => Err(StorageRefusal::Running.into()),
            Err(message) => Err(Refused(StorageRefusal::Refused, Some(message))),
        }
    }
}
