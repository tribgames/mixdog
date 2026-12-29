//! The stored conversations and what only they hold: their logs, their tool results, and the blobs no other log names. Deleted
//! as their own list deletes them.

use std::collections::HashMap;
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
use mixdog_store::agent_mode::is_agent_owner;
use mixdog_store::log_refs::hex_of;
use mixdog_store::offload_sources::safe_segment;
use mixdog_store::offload_sources::segment_key;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Value;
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

/// The conversations of the catalog rows `rows`. The first message of an agent's session, and the title made of it, are what it
/// was told to do: it is named after its conversation and its tag.
pub(super) fn sessions_of(rows: Vec<serde_json::Map<String, Value>>) -> Vec<Session> {
    let text = |row: &Value, at: &str| row.pointer(at).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
    let mut names: HashMap<String, String> = HashMap::new();
    let mut read = Vec::new();
    for row in rows {
        let activity = mixdog_core_session::session::sub_agent_retention::activity_at(&row) as i64;
        let of_agent = is_agent_owner(&row) || row.get("visibility").and_then(Value::as_str) == Some("agent-only");
        let row = Value::Object(row);
        let id = text(&row, "/id").unwrap_or_default();
        if !of_agent && let Some(name) = text(&row, "/title").or_else(|| text(&row, "/preview")) {
            names.insert(id.clone(), name);
        }
        read.push((id, row, activity, of_agent));
    }
    let session = |(id, row, activity, of_agent): (String, Value, i64, bool)| {
        let parent = text(&row, "/ownerSessionId").or_else(|| text(&row, "/parentSessionId"));
        let name = if of_agent {
            let tag = text(&row, "/agentTag").or_else(|| text(&row, "/agent"));
            parent.as_ref().and_then(|parent| names.get(parent)).map(|name| tag.map_or_else(|| name.clone(), |tag| format!("{name} · {tag}")))
        } else {
            names.get(&id).cloned()
        };
        Session {
            cwds: row_cwds(&row),
            project: text(&row, "/desktopSession/projectPath"),
            activity,
            agent_only: row["visibility"] == "agent-only",
            retired: row["retiredAt"].as_f64().is_some_and(|at| at > 0.0),
            unwritten: if of_agent { parent.is_none() } else { name.is_none() && row["messageCount"].as_f64() == Some(0.0) },
            title: name.unwrap_or_default(),
            parent,
            id,
        }
    };
    read.into_iter().map(session).collect()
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
        Ok(sessions_of(listed.into_iter().map(|listed| listed.row).collect()))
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
            Ok(report) => report.completed().then_some(report.freed_bytes),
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
/// The subject of the conversations nobody wrote in, before their ids.
const UNWRITTEN: &str = "unwritten/";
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

    /// The blobs the conversations of item `subject` hold, by their names: what is looked at once they are gone, for nothing else
    /// may name them then.
    pub fn blobs_of(around: &Around, subject: &str) -> Vec<String> {
        let ids = subject.strip_prefix(UNWRITTEN).unwrap_or(subject);
        let slots = around.refs.iter().flat_map(|refs| ids.split(',').flat_map(|id| refs.slots_of(id)));
        slots.map(|(digest, _)| hex_of(digest)).collect()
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
        self.measured_by(&mut found, &[&session.id], around);
        found
    }

    /// The conversations the person wrote nothing in, as one item: nothing tells one of them from another.
    fn unwritten(&self, mut sessions: Vec<&Session>, around: &Around) -> Found {
        sessions.sort_by(|a, b| a.id.cmp(&b.id));
        let ids: Vec<&str> = sessions.iter().map(|session| session.id.as_str()).collect();
        let mut found = Found::new(format!("{UNWRITTEN}{}", ids.join(",")), "");
        found.detail = StorageItemDetail {
            owner: Some(StorageOwner::Unwritten),
            last_used_at: sessions.iter().map(|session| session.activity).max().filter(|at| *at > 0),
            ..StorageItemDetail::default()
        };
        self.measured_by(&mut found, &ids, around);
        found
    }

    /// Adds to `found` what goes with the conversations `ids`.
    fn measured_by(&self, found: &mut Found, ids: &[&str], around: &Around) {
        found.whole = around.refs.is_some();
        let Some(refs) = &around.refs else { return };
        // A conversation that goes on from one of these reads its log on.
        let ending: Vec<&str> = ids.iter().copied().filter(|id| !refs.is_base(id)).collect();
        found.paths.extend(ending.iter().map(|id| self.data.join("sessions").join(id)));
        found.beside = refs.only_of(&ending).iter().map(|(_, bytes)| bytes.next_multiple_of(UNIT)).sum();
        for id in ids {
            let segment = safe_segment(id);
            if !refs.others_name_results(&segment_key(&segment), Some(id)) {
                found.paths.push(self.data.join("tool-results").join(segment));
            }
            found.along.extend(mixdog_tools::exec::session_scratch_dir(&self.data, id));
        }
    }

    async fn delete(&self, session: &Session, cancel: &CancellationToken) -> Result<(), Refused> {
        match self.sessions.delete(&session.id, session.activity, cancel).await {
            Ok(true) => Ok(()),
            // Its own admission saw what came between.
            Ok(false) => Err(StorageRefusal::Running.into()),
            Err(message) => Err(Refused(StorageRefusal::Refused, Some(message))),
        }
    }

    /// Deletes those of `ids` nobody wrote in or opened since they were listed.
    async fn remove_unwritten(&self, ids: &str, removal: &Removal<'_>) -> Result<(), Refused> {
        let (mut gone, mut stays, mut failed) = (false, None, None);
        for id in ids.split(',') {
            if removal.cancel.is_cancelled() {
                return Err(StorageRefusal::Unknown.into());
            }
            let Some(session) = removal.around.sessions.get(id) else {
                gone = true;
                continue;
            };
            let refused = if session.is_unwritten() { self.busy(id, None).await } else { Some(StorageRefusal::Changed) };
            let deleted = match refused {
                Some(reason) => Err(reason.into()),
                None => self.delete(session, removal.cancel).await,
            };
            match deleted {
                Ok(()) => gone = true,
                Err(refused) if refused.0 == StorageRefusal::Refused => failed = Some(refused),
                Err(refused) => stays = Some(refused),
            }
        }
        // One that is used by now is none of them any more: the rest went as asked.
        failed.or(stays.filter(|_| !gone)).map_or(Ok(()), Err)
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
                    (names.into_iter().filter(|name| mixdog_store::tool_results::is_result(name)).map(|name| folder.join(name)).collect(), stamp)
                });
                found.push(Results { segment, held });
            }
            Ok(found)
        })
        .await
    }

    async fn remove_results(&self, segment: &str, removal: &Removal<'_>) -> Result<(), Refused> {
        let results = self.results(removal.around, removal.cancel).await.and_then(Result::ok).ok_or(StorageRefusal::Unknown)?;
        let data = self.data.clone();
        let folder = data.join("tool-results").join(segment);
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
            crate::temp_sweep::remove_if_empty(lane, &data, &folder);
            !files.iter().all(|path| is_gone(lane, path))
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
        let mut unwritten: Vec<&Session> = Vec::new();
        for session in around.sessions.values() {
            if session.is_unwritten() {
                if self.busy(&session.id, None).await.is_none() {
                    unwritten.push(session);
                }
                continue;
            }
            let mut one = self.found(session, around);
            if one.in_use.is_none() {
                one.in_use = self.busy(&session.id, None).await;
            }
            found.push(one);
        }
        if !unwritten.is_empty() {
            found.push(self.unwritten(unwritten, around));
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
            // An empty folder takes no room, and the sweep of the results takes it away.
            if held.as_ref().is_some_and(|(_, names)| names.is_empty()) {
                continue;
            }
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
        if subject.starts_with(RESULTS) || subject.starts_with(UNWRITTEN) || listed == Some(StorageRefusal::Kept) {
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
        if let Some(ids) = removal.subject.strip_prefix(UNWRITTEN) {
            return self.remove_unwritten(ids, removal).await;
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
        self.delete(session, removal.cancel).await
    }
}
