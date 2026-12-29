//! The owners of the stores the page lists, one for each kind: what each holds, and the deletion of one chosen item, asked of
//! the owner itself, which judges it again.

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::time::SystemTime;

use async_trait::async_trait;
use mixdog_ai::providers::antigravity_cli::KeptConversation;
use mixdog_ai::providers::antigravity_cli::KeptRemoval;
use mixdog_ai::providers::antigravity_cli::SessionFiles;
use mixdog_ai::providers::antigravity_cli::StoredSession;
use mixdog_app_protocol::v2::storage::StorageItemDetail;
use mixdog_app_protocol::v2::storage::StorageKind;
use mixdog_app_protocol::v2::storage::StorageLoss;
use mixdog_app_protocol::v2::storage::StorageOwner;
use mixdog_app_protocol::v2::storage::StorageRefusal;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::is_room_thread_session_id;
use mixdog_protocol::DomainErrorDetail;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::errors;
use mixdog_services::media::MediaStore;
use mixdog_store::blobs::BlobStore;
use mixdog_store::blobs::Copies;
use mixdog_store::blobs::CopiesRemoved;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::count;
use super::journal::Loss;
use super::on_lane;
use super::refs::Refs;
use crate::temp_sweep::ClearRefusal;
use crate::temp_sweep::Scratch;
use crate::temp_sweep::ScratchPart;
use crate::temp_sweep::TempSweeper;

/// Why an item is not deleted, and in the owner's words where they say more.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(pub StorageRefusal, pub Option<String>);

impl From<StorageRefusal> for Refused {
    fn from(reason: StorageRefusal) -> Self {
        Self(reason, None)
    }
}

/// Why the system did not delete or rename a file, by its answer.
fn refused_by(error: &std::io::Error) -> Refused {
    let reason = if mixdog_fsio::is_held_open(error) {
        StorageRefusal::Locked
    } else if error.kind() == std::io::ErrorKind::NotFound {
        StorageRefusal::Changed
    } else {
        StorageRefusal::Refused
    };
    Refused(reason, Some(error.to_string()))
}

/// A stored conversation, a sub-agent's among them, as the catalog lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Session {
    pub id: String,
    pub title: String,
    pub cwds: Vec<String>,
    pub project: Option<String>,
    /// What the session's own delete is admitted by.
    pub activity: i64,
    pub agent_only: bool,
    pub parent: Option<String>,
    pub retired: bool,
    /// The person wrote nothing in it: a start left empty, or a run of the app itself, which no conversation asked for.
    pub unwritten: bool,
}

impl Session {
    /// A bot's or Mixy's chat, or a room's record: it goes with its owner alone, but for the chat a deleted bot left.
    pub fn is_kept(&self) -> bool {
        (agent_id_of_home_session(&self.id).is_some() || is_room_thread_session_id(&self.id)) && !self.retired
    }

    /// One to clear away with its like, not by itself. A bot's chat and a room are never that.
    pub fn is_unwritten(&self) -> bool {
        self.unwritten && agent_id_of_home_session(&self.id).is_none() && !is_room_thread_session_id(&self.id)
    }

    pub fn owner(&self) -> StorageOwner {
        if agent_id_of_home_session(&self.id).is_some() {
            StorageOwner::Bot
        } else if self.agent_only {
            StorageOwner::Agent
        } else {
            StorageOwner::Conversation
        }
    }
}

/// What the keepers are told of the conversations when they list.
#[derive(Clone, Default)]
pub struct Around {
    pub sessions: Arc<HashMap<String, Session>>,
    /// The sessions this process has, those not stored yet among them ([`crate::temp_sweep::known_ids`]).
    pub held: Arc<Vec<String>>,
    /// `None` before the logs were read the first time.
    pub refs: Option<Arc<Refs>>,
}

impl Around {
    pub fn title(&self, id: &str) -> Option<String> {
        self.sessions.get(id).map(|session| session.title.clone()).filter(|title| !title.is_empty())
    }

    /// How many of `ids` are conversations that are listed.
    pub fn count<'a>(&self, ids: impl Iterator<Item = &'a str>) -> u32 {
        count(ids.filter(|id| self.sessions.contains_key(*id)).count())
    }

    /// Every session there is.
    pub fn known(&self) -> Vec<StoredSession> {
        let held = self.held.iter().filter(|id| !self.sessions.contains_key(*id)).map(|id| StoredSession { id: id.clone(), cwds: Vec::new() });
        self.sessions.values().map(|session| StoredSession { id: session.id.clone(), cwds: session.cwds.clone() }).chain(held).collect()
    }
}

/// An item as its owner tells it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Found {
    /// Its id on the page, given when it is listed ([`super::house`]).
    pub id: String,
    /// What the owner finds it by.
    pub subject: String,
    /// What it is like now: once it is different, it is not the item that was chosen.
    pub stamp: String,
    pub name: String,
    pub detail: StorageItemDetail,
    pub safe: bool,
    pub in_use: Option<StorageRefusal>,
    pub paths: Vec<PathBuf>,
    /// Paths another item tells the size of, which go with this one.
    pub along: Vec<PathBuf>,
    /// Bytes beside the paths that go with it.
    pub beside: u64,
    /// Whether `beside` is known.
    pub whole: bool,
}

impl Found {
    pub fn new(subject: impl Into<String>, stamp: impl Into<String>) -> Self {
        Self {
            id: String::new(),
            subject: subject.into(),
            stamp: stamp.into(),
            name: String::new(),
            detail: StorageItemDetail::default(),
            safe: false,
            in_use: None,
            paths: Vec::new(),
            along: Vec::new(),
            beside: 0,
            whole: true,
        }
    }
}

pub type Ours = Arc<dyn Fn() -> bool + Send + Sync>;

/// [`Ours`] by a name of its own: the compiler does not prove a future that captures the bare trait object in such a job `Send`.
pub struct StillOurs(pub Ours);

impl StillOurs {
    pub fn holds(&self) -> bool {
        (self.0)()
    }
}

/// One deletion as a keeper is asked for it.
pub struct Removal<'a> {
    pub subject: &'a str,
    /// Whether a stamp is the one the item was listed with.
    pub same: &'a (dyn Fn(&str) -> bool + Send + Sync),
    /// What the person was told goes with it, and agreed to.
    pub loss: Loss,
    pub around: &'a Around,
    /// Whether this core still owns the data folder: asked right before anything goes.
    pub ours: &'a Ours,
    pub cancel: &'a CancellationToken,
}

#[async_trait]
pub trait Keeper: Send + Sync {
    fn kind(&self) -> StorageKind;
    /// Names the keeper in the ids of its items.
    fn tag(&self) -> &'static str;
    /// The entries of the data folder that are of the kind.
    fn roots(&self) -> &'static [&'static str];
    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String>;
    /// Whether what the logs name decides what it lists.
    fn names_refs(&self) -> bool {
        false
    }
    /// Whether the item cannot go at this moment, asked for a page of what was listed as `listed`.
    async fn busy(&self, _subject: &str, listed: Option<StorageRefusal>) -> Option<StorageRefusal> {
        listed
    }
    /// The work that would be lost with the item, looked at now, and what the item is like now ([`Found::stamp`]).
    /// The item's id is the caller's to add.
    async fn loss(&self, _subject: &str, _around: &Around, _cancel: &CancellationToken) -> Option<(String, StorageLoss)> {
        None
    }
    /// Deletes the item, if it is the one that was listed and nothing uses it, and answers once its files are gone. One that is gone
    /// already is deleted.
    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused>;
    /// Where the files of an item lie that was taken away and is not all deleted; `None` when that cannot be told.
    async fn left_of(&self, _subject: &str, _cancel: &CancellationToken) -> Option<Vec<PathBuf>> {
        Some(Vec::new())
    }
}

pub fn millis(at: SystemTime) -> i64 {
    i64::try_from(super::millis(at)).unwrap_or(i64::MAX)
}

// ---- Worktrees ------------------------------------------------------------------------------------------------------------

/// The managed worktrees, as the worktree list has them.
#[async_trait]
pub trait Checkouts: Send + Sync {
    async fn inspected(&self, cancel: &CancellationToken) -> Result<Vec<Value>, ScmFailure>;
    /// With `chosen` the `work` in it is told as well, by its content.
    async fn inspected_one(&self, id: &str, chosen: bool, cancel: &CancellationToken) -> Result<Option<Value>, ScmFailure>;
    /// Deletes it with no work in it but the one whose stamp is `agreed`; answers what is left when not all of it went.
    async fn delete(&self, id: &str, agreed: Option<String>, ours: &Ours, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure>;
    /// Waits until the files of one that was deleted are gone; what keeps those that stay.
    async fn files_gone(&self, id: &str, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure>;
    /// Where files of one that was deleted still wait to go.
    async fn left_of(&self, id: &str, cancel: &CancellationToken) -> Result<Vec<PathBuf>, ScmFailure>;
}

#[async_trait]
impl Checkouts for mixdog_core_session::project::service::ProjectService {
    async fn inspected(&self, cancel: &CancellationToken) -> Result<Vec<Value>, ScmFailure> {
        self.inspected_worktrees(None, false, cancel).await
    }
    async fn inspected_one(&self, id: &str, chosen: bool, cancel: &CancellationToken) -> Result<Option<Value>, ScmFailure> {
        Ok(self.inspected_worktrees(Some(id), chosen, cancel).await?.pop())
    }
    async fn delete(&self, id: &str, agreed: Option<String>, ours: &Ours, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        let removed = self.delete_chosen_worktree(id, agreed, ours, cancel).await?;
        let left = removed["remaining"].as_array().and_then(|left| left.first());
        let why = left.map(|left| left["error"].as_str().or(left["path"].as_str()).unwrap_or_default().to_owned());
        Ok((removed["removed"] != Value::Bool(true)).then(|| why.unwrap_or_default()))
    }
    async fn files_gone(&self, id: &str, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        self.deleted_worktree_gone(id, cancel).await
    }
    async fn left_of(&self, id: &str, cancel: &CancellationToken) -> Result<Vec<PathBuf>, ScmFailure> {
        self.left_of_deleted_worktree(id, cancel).await
    }
}

pub struct Worktrees(pub Arc<dyn Checkouts>);

impl Worktrees {
    fn found(row: &Value, around: &Around) -> Option<Found> {
        let text = |key: &str| row[key].as_str().unwrap_or_default().to_owned();
        let count = |key: &str| row[key].as_u64().map(|count| u32::try_from(count).unwrap_or(u32::MAX));
        let (dirty, unmerged) = (count("dirty"), count("unmerged"));
        let stamp = format!("{}|{}|{:?}|{:?}|{}", text("path"), text("branch"), dirty, unmerged, text("stamp"));
        let mut found = Found::new(row["id"].as_str()?, stamp);
        let owner = row["ownerSessionId"].as_str();
        found.name = if text("branch").is_empty() { text("id") } else { text("branch") };
        found.paths = vec![PathBuf::from(text("path"))];
        let session = owner.and_then(|id| around.sessions.get(id));
        found.detail = StorageItemDetail {
            owner: owner.map(|_| session.map_or(StorageOwner::Orphan, Session::owner)),
            owner_title: owner.and_then(|id| around.title(id)),
            project_path: row["projectPath"].as_str().map(str::to_owned),
            merged: unmerged.map(|commits| commits == 0),
            unmerged,
            uncommitted: dirty,
            last_used_at: session.map(|session| session.activity).max(row["createdAt"].as_i64()),
            ..StorageItemDetail::default()
        };
        let is = |key: &str| row[key] == Value::Bool(true);
        // One whose deletion was decided and did not finish is deleted on.
        let decided = is("decided");
        let ready = decided || row["state"].as_str() == Some("ready");
        found.in_use = if row["kind"].as_str() == Some("snapshot") || is("pinned") {
            Some(StorageRefusal::Kept)
        } else if is("ownerLive") {
            Some(StorageRefusal::Running)
        } else {
            (!ready).then_some(StorageRefusal::Unknown)
        };
        found.safe = found.in_use.is_none() && is("removable") && !is("favorite") && (decided || dirty == Some(0) && unmerged == Some(0));
        Some(found)
    }

    fn refused(failure: ScmFailure) -> Refused {
        if let Some(DomainErrorDetail::WorktreeBusyJobs { kept: Some(why), .. }) = failure.detail() {
            return match why.as_str() {
                "pinned" => StorageRefusal::Kept,
                "changed" => StorageRefusal::Changed,
                "in-use" => StorageRefusal::Running,
                // A check that did not end, or something nobody can read.
                _ => StorageRefusal::Unknown,
            }
            .into();
        }
        let reason = match failure.code() {
            Some(errors::WORKTREE_DIRTY) => StorageRefusal::Uncommitted,
            Some(errors::WORKTREE_UNMERGED) => StorageRefusal::Unmerged,
            Some(errors::WORKTREE_BUSY_JOBS) => StorageRefusal::Running,
            Some(errors::WORKTREE_REMOVAL_INCOMPLETE) => StorageRefusal::Locked,
            _ => StorageRefusal::Refused,
        };
        Refused(reason, Some(failure.to_string()))
    }

    async fn files_gone(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        match self.0.files_gone(removal.subject, removal.cancel).await.map_err(Self::refused)? {
            None => Ok(()),
            Some(blocker) => Err(Refused(StorageRefusal::Locked, Some(blocker))),
        }
    }
}

#[async_trait]
impl Keeper for Worktrees {
    fn kind(&self) -> StorageKind {
        StorageKind::Worktrees
    }
    fn tag(&self) -> &'static str {
        "w"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["worktrees-v1", "isolated-workers"]
    }

    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let rows = self.0.inspected(cancel).await.map_err(|failure| failure.to_string())?;
        Ok(rows.iter().filter_map(|row| Self::found(row, around)).collect())
    }

    async fn loss(&self, subject: &str, around: &Around, cancel: &CancellationToken) -> Option<(String, StorageLoss)> {
        let row = self.0.inspected_one(subject, true, cancel).await.ok()??;
        let found = Self::found(&row, around).filter(|found| found.in_use.is_none())?;
        let (uncommitted, unmerged) = (found.detail.uncommitted?, found.detail.unmerged?);
        let some = |count: u32| (count > 0).then_some(count);
        let names = |key: &str| row[key].as_array().into_iter().flatten().filter_map(|name| name.as_str().map(str::to_owned)).collect();
        let loss = StorageLoss {
            id: String::new(),
            uncommitted: some(uncommitted),
            unmerged: some(unmerged),
            files: names("files"),
            copies: names("copies"),
            stamp: row["work"].as_str().map(str::to_owned),
        };
        (uncommitted > 0 || unmerged > 0).then_some((found.stamp, loss))
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        let row = self.0.inspected_one(removal.subject, false, removal.cancel).await.map_err(Self::refused)?;
        let Some(found) = row.as_ref().and_then(|row| Self::found(row, removal.around)) else { return self.files_gone(removal).await };
        if let Some(reason) = found.in_use {
            return Err(reason.into());
        }
        if !(removal.same)(&found.stamp) {
            return Err(StorageRefusal::Changed.into());
        }
        // Without its stamp, which work was agreed to is not known.
        let known = removal.loss.stamp.is_some();
        let more = |found: Option<u32>, agreed: u64| found.is_none_or(|found| u64::from(found) > if known { agreed } else { 0 });
        if !found.safe && more(found.detail.uncommitted, removal.loss.uncommitted) {
            return Err(StorageRefusal::Uncommitted.into());
        }
        if !found.safe && more(found.detail.unmerged, removal.loss.unmerged) {
            return Err(StorageRefusal::Unmerged.into());
        }
        match self.0.delete(removal.subject, removal.loss.stamp.clone(), removal.ours, removal.cancel).await {
            Ok(None) => self.files_gone(removal).await,
            Ok(Some(left)) => Err(Refused(StorageRefusal::Locked, Some(left))),
            Err(failure) if failure.code() == Some(errors::WORKTREE_MISSING) => self.files_gone(removal).await,
            Err(failure) => {
                let mut refused = Self::refused(failure);
                // What was agreed to is not what keeps it (a repository of its own in it, a merge under way): to be asked again would
                // not help.
                if removal.loss != Loss::default() && matches!(refused.0, StorageRefusal::Uncommitted | StorageRefusal::Unmerged) {
                    refused.0 = StorageRefusal::Refused;
                }
                Err(refused)
            }
        }
    }

    async fn left_of(&self, subject: &str, cancel: &CancellationToken) -> Option<Vec<PathBuf>> {
        self.0.left_of(subject, cancel).await.ok()
    }
}

// ---- Temporary files ------------------------------------------------------------------------------------------------------

pub struct Temporary(pub Arc<TempSweeper>);

fn refusal_of(refusal: ClearRefusal) -> StorageRefusal {
    match refusal {
        ClearRefusal::Running => StorageRefusal::Running,
        ClearRefusal::Unread => StorageRefusal::Unread,
        ClearRefusal::Changed => StorageRefusal::Changed,
        ClearRefusal::Unknown | ClearRefusal::Cancelled => StorageRefusal::Unknown,
        ClearRefusal::Held => StorageRefusal::Locked,
        ClearRefusal::Kept => StorageRefusal::Kept,
    }
}

const PARTS: [(ScratchPart, &str); 4] =
    [(ScratchPart::Temp, "temp"), (ScratchPart::SetAside, "aside"), (ScratchPart::Orphan, "gone"), (ScratchPart::Unnamed, "named")];

impl Temporary {
    async fn found(&self, scratch: Scratch, around: &Around) -> Found {
        let part = PARTS.iter().find(|(part, _)| *part == scratch.part).map_or("", |(_, name)| *name);
        let mut found = Found::new(format!("{part}/{}", scratch.folder), scratch.stamp.clone());
        match self.0.judge(&scratch).await {
            Ok(safe) => found.safe = safe,
            Err(refusal) => found.in_use = Some(refusal_of(refusal)),
        }
        let session = scratch.session.as_ref().and_then(|id| around.sessions.get(id));
        found.name = match (session, scratch.part) {
            (Some(session), _) => session.title.clone(),
            (None, ScratchPart::Unnamed) => scratch.folder,
            (None, _) => String::new(),
        };
        let owner = match scratch.part {
            ScratchPart::Orphan => Some(StorageOwner::Orphan),
            ScratchPart::Unnamed => None,
            ScratchPart::Temp | ScratchPart::SetAside => session.map(Session::owner),
        };
        found.detail = StorageItemDetail {
            owner,
            project_path: session.and_then(|session| session.project.clone()),
            last_used_at: session.map(|session| session.activity).max(Some(millis(scratch.changed))),
            set_aside: (scratch.part == ScratchPart::SetAside).then_some(true),
            ..StorageItemDetail::default()
        };
        found.paths = scratch.paths;
        found
    }
}

#[async_trait]
impl Keeper for Temporary {
    fn kind(&self) -> StorageKind {
        StorageKind::Temporary
    }
    fn tag(&self) -> &'static str {
        "t"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["scratch"]
    }

    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let parts = self.0.scratch(cancel).await.ok_or("whose the scratch folders are cannot be told now")?;
        let mut found = Vec::new();
        for part in parts {
            if cancel.is_cancelled() {
                break;
            }
            found.push(self.found(part, around).await);
        }
        Ok(found)
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        let part = removal.subject.split_once('/').and_then(|(part, folder)| Some((PARTS.iter().find(|(_, name)| *name == part)?.0, folder)));
        let Some((part, folder)) = part else { return Err(StorageRefusal::Changed.into()) };
        let freed = Arc::new(AtomicU64::new(0));
        let cleared = self.0.clear(folder, part, |found| (removal.same)(&found.stamp), removal.cancel, &freed).await;
        cleared.map_err(|refusal| refusal_of(refusal).into())
    }
}

// ---- Agent work -----------------------------------------------------------------------------------------------------------

pub struct AgentWork {
    pub files: SessionFiles,
}

impl AgentWork {
    fn stamp(kept: &KeptConversation) -> String {
        format!("{:?}|{:?}|{}", kept.changed.map(millis), kept.session, kept.unowned)
    }

    fn found(kept: KeptConversation, around: &Around) -> Found {
        let mut found = Found::new(format!("{}/{}", kept.account, kept.id), Self::stamp(&kept));
        let session = kept.session.as_ref().and_then(|id| around.sessions.get(id));
        found.name = session.map(|session| session.title.clone()).unwrap_or_default();
        found.detail = StorageItemDetail {
            owner: Some(session.map_or(StorageOwner::Orphan, Session::owner)),
            project_path: session.and_then(|session| session.project.clone()),
            last_used_at: kept.changed.map(millis),
            ..StorageItemDetail::default()
        };
        found.safe = kept.unowned;
        // What a conversation goes on with is no more to choose than what one not stored yet may.
        found.in_use = (!kept.unowned).then_some(if session.is_some() { StorageRefusal::Needed } else { StorageRefusal::Recent });
        found.paths = kept.paths;
        found
    }
}

#[async_trait]
impl Keeper for AgentWork {
    fn kind(&self) -> StorageKind {
        StorageKind::AgentWork
    }
    fn tag(&self) -> &'static str {
        "g"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["acp-agents"]
    }

    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let kept = self.files.kept(around.known(), cancel).await.ok_or("whose the agents' conversations are cannot be told now")?;
        Ok(kept.into_iter().map(|kept| Self::found(kept, around)).collect())
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        let kept = self.files.kept(removal.around.known(), removal.cancel).await.ok_or(StorageRefusal::Unknown)?;
        let Some(kept) = kept.into_iter().find(|kept| format!("{}/{}", kept.account, kept.id) == removal.subject) else { return Ok(()) };
        if !(removal.same)(&Self::stamp(&kept)) {
            return Err(StorageRefusal::Changed.into());
        }
        if let Some(reason) = Self::found(kept.clone(), removal.around).in_use {
            return Err(reason.into());
        }
        match self.files.remove_kept(kept, removal.around.known(), removal.ours.clone(), removal.cancel).await {
            KeptRemoval::Gone => Ok(()),
            KeptRemoval::Open => Err(StorageRefusal::Running.into()),
            KeptRemoval::Changed => Err(StorageRefusal::Changed.into()),
            KeptRemoval::Held => Err(StorageRefusal::Locked.into()),
            KeptRemoval::Unknown => Err(StorageRefusal::Unknown.into()),
        }
    }
}

// ---- Pictures and videos --------------------------------------------------------------------------------------------------

pub struct Media(pub Arc<MediaStore>);

/// How much of a prompt names the picture it made.
const NAME_CHARS: usize = 80;

impl Media {
    fn stamp(entry: &Value) -> String {
        format!("{}|{}|{}", entry["file"], entry["createdAt"], entry["bytes"])
    }
}

#[async_trait]
impl Keeper for Media {
    fn kind(&self) -> StorageKind {
        StorageKind::Media
    }
    fn tag(&self) -> &'static str {
        "m"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["media"]
    }
    fn names_refs(&self) -> bool {
        true
    }

    async fn list(&self, around: &Around, _: &CancellationToken) -> Result<Vec<Found>, String> {
        let assets = self.0.run(MediaStore::assets_with_paths).await.and_then(|assets| assets).map_err(|error| error.to_string())?;
        let found = assets.into_iter().filter_map(|(entry, path)| {
            let id = entry["id"].as_str()?;
            let mut found = Found::new(id, Self::stamp(&entry));
            let prompt = entry["prompt"].as_str().unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ");
            let file = path.as_ref().and_then(|path| path.file_name()).map(|name| name.to_string_lossy().into_owned());
            found.name = if prompt.is_empty() { file.unwrap_or_default() } else { prompt.chars().take(NAME_CHARS).collect() };
            found.detail = StorageItemDetail {
                conversations: around.refs.as_ref().filter(|refs| refs.is_whole()).map(|refs| around.count(refs.asset_holders(id))),
                last_used_at: entry["createdAt"].as_i64(),
                ..StorageItemDetail::default()
            };
            found.paths = path.into_iter().collect();
            Some(found)
        });
        Ok(found.collect())
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        let assets = self.0.run(MediaStore::assets_with_paths).await.and_then(|assets| assets);
        let assets = assets.map_err(|error| Refused(StorageRefusal::Unknown, Some(error.to_string())))?;
        let Some((entry, _)) = assets.into_iter().find(|(entry, _)| entry["id"].as_str() == Some(removal.subject)) else { return Ok(()) };
        if !(removal.same)(&Self::stamp(&entry)) {
            return Err(StorageRefusal::Changed.into());
        }
        // The catalog is asked again under its lock: the very entry goes, or nothing.
        let ours = StillOurs(removal.ours.clone());
        let deleted = self.0.run(move |store| store.delete_where(|found| ours.holds() && *found == entry)).await.and_then(|deleted| deleted);
        let deleted = deleted.map_err(|error| Refused(StorageRefusal::Refused, Some(error.to_string())))?;
        match deleted.kept.into_iter().next() {
            Some((_, error)) => Err(refused_by(&error)),
            None if deleted.gone.is_empty() => Err(StorageRefusal::Changed.into()),
            None => Ok(()),
        }
    }
}

// ---- Attachments ----------------------------------------------------------------------------------------------------------

/// The copies made of attached files under their own names. The file itself stays with the conversations that name it: a copy
/// is made again when it is read.
pub struct Attachments {
    pub blobs: BlobStore,
    pub lane: MaintenanceIo,
    pub busy: Arc<dyn super::conversations::Conversations>,
}

impl Attachments {
    /// Refuses where who has attachment `reference` cannot be told for certain.
    fn needed(reference: &str, around: &Around) -> Result<(), StorageRefusal> {
        let refs = around.refs.as_ref().filter(|refs| refs.is_whole()).ok_or(StorageRefusal::Unknown)?;
        let known = refs.attachment_holders(reference).all(|id| around.sessions.contains_key(id));
        if known { Ok(()) } else { Err(StorageRefusal::Unknown) }
    }

    fn stamp(copies: &Copies) -> String {
        copies.files.iter().map(|(name, bytes, changed)| format!("{name}|{bytes}|{}\n", millis(*changed))).collect()
    }

    async fn on_lane<R: Send + 'static>(
        &self,
        cancel: &CancellationToken,
        job: impl FnOnce(&InLane<MaintenanceIo>, &BlobStore) -> R + Send + 'static,
    ) -> Option<R> {
        let blobs = self.blobs.clone();
        on_lane(self.lane, cancel, move |lane| job(lane, &blobs)).await
    }
}

#[async_trait]
impl Keeper for Attachments {
    fn kind(&self) -> StorageKind {
        StorageKind::Attachments
    }
    fn tag(&self) -> &'static str {
        "a"
    }
    fn roots(&self) -> &'static [&'static str] {
        &["prompt-attachments"]
    }
    fn names_refs(&self) -> bool {
        true
    }

    async fn list(&self, around: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let copies = self.on_lane(cancel, |lane, blobs| blobs.copies(lane)).await.ok_or("the attachments were not read")?;
        let found = copies.map_err(|error| error.to_string())?.into_iter().filter(|copies| !copies.files.is_empty()).map(|copies| {
            let mut found = Found::new(copies.reference.clone(), Self::stamp(&copies));
            let holders: Vec<&Session> =
                around.refs.iter().flat_map(|refs| refs.attachment_holders(&copies.reference)).filter_map(|id| around.sessions.get(id)).collect();
            let last = holders.iter().max_by_key(|session| session.activity);
            found.name = copies.files[0].0.clone();
            found.in_use = if copies.only { Some(StorageRefusal::Kept) } else { Self::needed(&copies.reference, around).err() };
            found.detail = StorageItemDetail {
                owner: last.map(|session| session.owner()),
                owner_title: last.and_then(|session| around.title(&session.id)),
                conversations: around.refs.as_ref().filter(|refs| refs.is_whole()).map(|_| count(holders.len())),
                last_used_at: last.map(|session| session.activity).max(copies.files.iter().map(|(.., changed)| millis(*changed)).max()),
                ..StorageItemDetail::default()
            };
            found.paths = vec![copies.folder];
            found
        });
        Ok(found.collect())
    }

    async fn remove(&self, removal: &Removal<'_>) -> Result<(), Refused> {
        let reference = removal.subject.to_owned();
        let copies = self.on_lane(removal.cancel, move |lane, blobs| blobs.copies_of(lane, &reference)).await.ok_or(StorageRefusal::Unknown)?;
        let Some(copies) = copies else { return Ok(()) };
        if !(removal.same)(&Self::stamp(&copies)) {
            return Err(StorageRefusal::Changed.into());
        }
        Self::needed(removal.subject, removal.around)?;
        for id in removal.around.refs.iter().flat_map(|refs| refs.attachment_holders(removal.subject)) {
            if self.busy.in_use(id).await {
                return Err(StorageRefusal::Running.into());
            }
        }
        let ours = removal.ours.clone();
        match self.on_lane(removal.cancel, move |lane, blobs| ours().then(|| blobs.remove_copies(lane, &copies))).await.flatten() {
            Some(Ok(CopiesRemoved::Gone)) => Ok(()),
            Some(Ok(CopiesRemoved::Changed)) => Err(StorageRefusal::Changed.into()),
            Some(Ok(CopiesRemoved::Only)) => Err(StorageRefusal::Kept.into()),
            Some(Err(error)) => Err(refused_by(&error)),
            None => Err(StorageRefusal::Unknown.into()),
        }
    }
}

// ---- The rest -------------------------------------------------------------------------------------------------------------

/// Every other entry of the data folder: shown for its size.
pub struct Rest {
    pub data: PathBuf,
    pub lane: MaintenanceIo,
    /// The entries that are of another kind.
    pub others: HashSet<&'static str>,
}

/// The files a database keeps beside its own.
const DATABASE_SUFFIXES: [&str; 3] = ["-wal", "-shm", "-journal"];

#[async_trait]
impl Keeper for Rest {
    fn kind(&self) -> StorageKind {
        StorageKind::Other
    }
    fn tag(&self) -> &'static str {
        "o"
    }
    fn roots(&self) -> &'static [&'static str] {
        &[]
    }

    async fn list(&self, _: &Around, cancel: &CancellationToken) -> Result<Vec<Found>, String> {
        let (data, others) = (self.data.clone(), self.others.clone());
        let names = on_lane(self.lane, cancel, move |lane| mixdog_statefile::list_dir(lane, &data)).await.ok_or("the data folder was not read")?;
        let names = names.map_err(|error| error.to_string())?;
        let whole: HashSet<&str> = names.iter().map(String::as_str).collect();
        let mut entries: HashMap<&str, Found> = HashMap::new();
        for name in names.iter().filter(|name| !others.contains(name.as_str())) {
            let of = DATABASE_SUFFIXES.iter().find_map(|suffix| name.strip_suffix(suffix)).filter(|base| whole.contains(base)).unwrap_or(name);
            let entry = entries.entry(of).or_insert_with(|| Found { name: of.to_owned(), in_use: Some(StorageRefusal::Kept), ..Found::new(of, "") });
            entry.paths.push(self.data.join(name));
        }
        Ok(entries.into_values().collect())
    }

    async fn remove(&self, _: &Removal<'_>) -> Result<(), Refused> {
        Err(StorageRefusal::Kept.into())
    }
}
