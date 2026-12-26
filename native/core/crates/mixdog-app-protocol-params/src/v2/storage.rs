//! Params, results and notifications of `storage/*`: what the app's data takes on disk, and deleting it by choice.
//!
//! Sizes are the bytes the disk gives to the files, each file once however many names it has. Times are epoch ms.

use mixdog_protocol::OpId;
use mixdog_protocol::ThreadId;
use serde::Deserialize;
use serde::Serialize;

use super::params::has_op_id;

/// What a part of the data folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum StorageKind {
    /// Managed worktrees.
    Worktrees,
    /// The scratch folders of conversations and agents.
    Temporary,
    /// Session logs, the blobs they name and their tool results.
    Conversations,
    /// What connected agent programs keep for their sessions.
    AgentWork,
    /// Pictures and videos the app made.
    Media,
    /// Files attached to prompts.
    Attachments,
    /// The rest: shown, never cleanable as a whole.
    Other,
}

/// Why an item is not deleted, now (`StorageItem.inUse`) or when its turn came (`StorageCleanFailure.reason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum StorageRefusal {
    /// A turn, command, terminal or program works with it, or a window has the conversation open.
    Running,
    /// Made or used moments ago.
    Recent,
    /// A conversation that is still there names it.
    Needed,
    /// An agent's report no parent has read yet.
    Unread,
    /// The worktree holds uncommitted changes nobody agreed to lose (`confirmed` deletes it).
    Uncommitted,
    /// The worktree holds commits nothing else has, and nobody agreed to it (`confirmed` deletes it).
    Unmerged,
    /// It is not what was listed any more.
    Changed,
    /// The system did not let go of a file of it; what went before that is in `freedBytes`.
    Locked,
    /// Whose it is cannot be known now (an update still converts the conversations, or a record cannot be read).
    Unknown,
    /// The owner of the store refused; `message` says why.
    Refused,
    /// The app keeps it, or what holds it is not the app's to judge: it is shown for its size alone.
    Kept,
}

/// Params of `storage/getStorageSummary`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageGetStorageSummaryParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StorageKindUsage {
    pub kind: StorageKind,
    /// What is known so far.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub bytes: u64,
    /// `bytes` is not whole yet.
    pub measuring: bool,
    /// Something of the kind can be chosen for deletion.
    pub cleanable: bool,
}

/// Result of `storage/getStorageSummary`: the last measurement, at once; a stale one is measured again behind it and told by
/// `storage/summary/updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageSummary {
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub total_bytes: u64,
    /// Every kind, always in the same order.
    pub kinds: Vec<StorageKindUsage>,
    /// What the items of `listStorageItems({ safe: true })` free.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub safe_bytes: u64,
    pub safe_count: u32,
    /// Some size is not known yet: the totals are lower bounds.
    pub measuring: bool,
    /// When the last whole measurement ended; absent before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub measured_at: Option<i64>,
    /// The deletion that runs, or the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clean: Option<StorageCleanRun>,
}

/// Which items `storage/listStorageItems` lists: those of `kind`, or with `safe` those of every kind the app itself considers
/// disposable. One of the two is given.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageItemsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StorageKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safe: Option<bool>,
    /// `nextCursor` of the page before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// Default 100, at most 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Params of `storage/listStorageItems`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageListStorageItemsParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub query: StorageItemsQuery,
}

/// Whose an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum StorageOwner {
    Conversation,
    /// A sub-agent of a conversation.
    Agent,
    /// A bot or Mixy.
    Bot,
    /// Its conversation is gone.
    Orphan,
    /// Conversations the person wrote nothing in, listed together as one nameless item.
    Unwritten,
}

/// The quiet facts under an item's name; each one absent when it does not apply or is not known.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageItemDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<StorageOwner>,
    /// The title of the conversation it belongs to, where that is not the item's own name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_title: Option<String>,
    /// The folder a worktree or conversation belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_path: Option<String>,
    /// Worktree: its commits are all in the branch it came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged: Option<bool>,
    /// Worktree: how many of its commits that branch lacks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmerged: Option<u32>,
    /// Worktree: how many files have uncommitted changes, or are ignored by git and made by no install.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<u32>,
    /// Picture, video, attachment: in how many conversations it is shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub last_used_at: Option<i64>,
    /// Temporary: files the conversation set aside to keep, which the app itself removes only with the conversation. Otherwise
    /// it is what the conversation's commands left behind.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_aside: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageItem {
    /// Opaque. It names the item as it was listed: once the item changed, the same thing is listed under another id and this
    /// one is refused as `changed`.
    pub id: String,
    /// Opaque. It names the thing itself: the same for as long as it is there, whatever it is like. Nothing is chosen by it.
    pub subject: String,
    pub kind: StorageKind,
    /// A title, branch or file name; empty when it has none.
    pub name: String,
    pub detail: StorageItemDetail,
    /// What its deletion frees: nothing something else still holds is counted.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub bytes: u64,
    /// `bytes` is not whole yet.
    pub measuring: bool,
    /// The app itself considers it disposable. Never a conversation, picture, video or attachment.
    pub safe: bool,
    /// Why it cannot go now; absent when it can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_use: Option<StorageRefusal>,
}

/// Result of `storage/listStorageItems`, largest first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageItems {
    pub items: Vec<StorageItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
    /// All the query matches, not this page.
    pub total: u32,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub total_bytes: u64,
    pub measuring: bool,
}

/// A worktree with work in it and what is lost with it, as `storage/previewStorageClean` tells it for the question; sent back as it
/// is in `confirmed` once the person agreed. One that holds other work by the time it is its turn stays.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageLoss {
    pub id: String,
    /// Files with uncommitted changes and those nothing else has; absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncommitted: Option<u32>,
    /// Commits the branch it came from lacks; absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unmerged: Option<u32>,
    /// The first of those `uncommitted` counts that are no `copies`, by their paths below the worktree: at most five, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "codegen", ts(as = "Option<Vec<String>>"))]
    pub files: Vec<String>,
    /// The first of those `uncommitted` counts that are included files (`.env` and the like) edited here, or the last of their
    /// kind as the project changed or lost its own: at most five, sorted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "codegen", ts(as = "Option<Vec<String>>"))]
    pub copies: Vec<String>,
    /// Opaque: stands for this very work, by its content. Without it nothing with work in it is deleted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<String>,
}

/// What `storage/cleanStorage` deletes.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCleanInput {
    /// Ids `listStorageItems` gave, 1 to 5000.
    pub ids: Vec<String>,
    /// Where the choice was made: the list of a kind, or without it the one of all that is safe. It is told on with the run and
    /// decides nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StorageKind>,
    /// Those of `ids` the person agreed to lose although they hold uncommitted or unmerged work: of the preview's `losses`. Every
    /// other one that does stays. The preview itself does not read it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed: Option<Vec<StorageLoss>>,
}

/// Params of `storage/cleanStorage`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCleanStorageParams {
    pub op_id: OpId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub input: StorageCleanInput,
}

has_op_id!(StorageCleanStorageParams);

/// Params of `storage/previewStorageClean`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StoragePreviewStorageCleanParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub input: StorageCleanInput,
}

/// Result of `storage/previewStorageClean`: what a choice comes to, for the question before it is deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCleanPreview {
    /// Those of the ids that are still what was listed and can go as far as the last measurement knows.
    pub count: u32,
    /// What their deletion frees.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub bytes: u64,
    /// In how many different conversations any picture, video or attachment among them is shown; absent while that is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversations: Option<u32>,
    /// The worktrees among the ids that hold work, with what of it is lost, looked at now: what the question names, and what
    /// `confirmed` of `storage/cleanStorage` takes back. One that is not here any more changed since it was listed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "codegen", ts(as = "Option<Vec<StorageLoss>>"))]
    pub losses: Vec<StorageLoss>,
}

/// Params of `storage/cancelStorageClean`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCancelStorageCleanParams {
    pub op_id: OpId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<ThreadId>,
    pub run_id: String,
}

has_op_id!(StorageCancelStorageCleanParams);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum StorageCleanState {
    Running,
    /// Cancelled; the item at work is finished first.
    Stopping,
    /// Every item had its turn.
    Completed,
    /// Ended by a cancel; the items after it are untouched.
    Cancelled,
    /// The app ended before the run did; the items after it are untouched.
    Interrupted,
    /// Ended because its record could not be written; the items after it are untouched.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCleanFailure {
    pub id: String,
    /// Absent when the id names nothing listed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StorageKind>,
    pub name: String,
    pub reason: StorageRefusal,
    /// The owner's own words, for `refused` and `locked`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// One deletion of chosen items, as far as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct StorageCleanRun {
    pub run_id: String,
    /// `input.kind` of the call that started it: the row it belongs to, on every device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<StorageKind>,
    /// Grows with every change of the run.
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub seq: u64,
    pub state: StorageCleanState,
    pub total: u32,
    /// Items that had their turn, the failed ones included.
    pub done: u32,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub freed_bytes: u64,
    /// The name of the item at work.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// Items that stayed.
    pub failed: u32,
    /// The first 200 of them.
    pub failures: Vec<StorageCleanFailure>,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub started_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub finished_at: Option<i64>,
}

/// Result of `storage/cleanStorage`, before the first deletion; how it goes is told by `storage/clean/updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanStarted {
    /// `false`: another run is at work (`run`), and nothing of this call was taken up.
    pub started: bool,
    pub run: StorageCleanRun,
    /// What more could be chosen where this run was started: with `input.kind` the other items of the kind that can go, without
    /// it the other safe ones.
    pub left: u32,
}

/// Result of `storage/cancelStorageClean`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanCancelled {
    /// `false` when no such run is at work.
    pub cancelled: bool,
}

/// Params of `storage/clean/updated`: progress, and the end.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StorageCleanUpdatedParams {
    pub run: StorageCleanRun,
}

/// Params of `storage/summary/updated`: a measurement got further or ended, or something was deleted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct StorageSummaryUpdatedParams {
    pub summary: StorageSummary,
}
