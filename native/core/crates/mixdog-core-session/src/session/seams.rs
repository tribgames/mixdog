//! What a session needs from packages that own the store format, the transcript projection,
//! the run loop and the feed. Each seam is lane-typed: a method that touches storage takes the
//! `InLane` proof of its lane, so it can only run inside a job of that lane (RL §13).
//!
//! Owners: [`ThreadStore`], [`SessionLog`] and [`RecordCodec`] are implemented by
//! `mixdog-store` (WP-STORE: reader, `LogWriter`, frame and record codec); [`Transcript`] by the
//! transcript projection; [`RunFactory`] by `mixdog-agent` (WP-AGENT); [`FeedFactory`] by
//! `core::feed` (WP-FEED).

use std::any::Any;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use mixdog_agent::agent_tool::flow::seams::TurnResult;
use mixdog_app_protocol::v2::thread::TurnInput;
use mixdog_core_api::CoreError;
use mixdog_core_api::Feed;
use mixdog_core_api::FeedView;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ThreadSummary;
use mixdog_protocol::TurnError;
use mixdog_rt::CancellationToken;
use mixdog_rt::CpuInteractive;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_store::encode::Encoded;
use mixdog_store::schema::record::ApprovalRecord;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::ItemRecord;
use mixdog_store::schema::record::ModelSwitchEntry;
use mixdog_store::schema::record::QueueRecord;
use mixdog_store::schema::record::Record;
use mixdog_store::schema::record::RunRecord;
use mixdog_store::schema::record::TurnEndForm;
use mixdog_store::sqlite::CompactionEntry;
use mixdog_store::sqlite::rewind::MessageSpan;
use mixdog_tools::policy::SessionSurface;
use serde_json::Value;
use tokio::sync::watch;

use super::run::RunPort;

type RecordRewriter<'a> = dyn FnMut(&Record) -> Option<Record> + 'a;
/// One record's log payload (FORMAT.md §5.1) and the blobs its body slot references, which
/// are published before the record's barrier (FORMAT.md §4.4).
#[derive(Clone, Debug)]
pub struct EncodedRecord(pub Encoded);

impl EncodedRecord {
    /// Bytes the record takes in the durability window: payload and out-of-line bodies.
    pub fn bytes(&self) -> usize {
        self.0.payload().len() + self.0.blobs().iter().map(|b| b.bytes.len()).sum::<usize>()
    }
}

/// A record handed to the log: the structured record (for the writer's checkpoint fold,
/// FORMAT.md §6.1) and its encoding.
#[derive(Clone, Debug)]
pub struct CommitRecord {
    pub record: Arc<Record>,
    pub encoded: EncodedRecord,
}

/// FORMAT.md §5.1 record encoding with the §4.2 body-slot rule. Runs on cpu-interactive.
pub trait RecordCodec: Send + Sync + 'static {
    /// Fails `itemTooLarge` for a body above `MAX_BLOB_BYTES`.
    fn encode(&self, lane: &InLane<CpuInteractive>, record: &Record) -> Result<EncodedRecord, CoreError>;
}

/// How a barrier failed (SM §8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BarrierError {
    /// Rolled back to the acked end (`RollingBack → Clean`): nothing of the batch is applied.
    Failed { io_kind: Arc<str>, cause: Arc<str> },
    /// The rollback failed too (`PendingRollback`): the batch's outcome is unknown until a
    /// later commit or retry truncates it.
    Indeterminate { io_kind: Arc<str>, cause: Arc<str> },
}

impl BarrierError {
    /// A failure with no error of its own to tell: its cause is its kind.
    pub fn failed(io_kind: &str) -> Self {
        Self::Failed { io_kind: io_kind.into(), cause: io_kind.into() }
    }
}

/// The SM §8 `LogWriter` of one session, owned by its `DurabilityTask` alone (I1, SPEC R26).
/// The task moves it into each io-durability job and gets it back with the result, so one
/// batch is in flight per session and no lock guards it.
pub trait SessionLog: Send + 'static {
    /// One group commit: publish the batch's blobs, place a checkpoint first when one is due
    /// (FORMAT.md §6.1), append the frames, then the barrier (write + `sync_file` +
    /// `Ownership::revalidate`, SPEC R24). A writer in `PendingRollback` first retries its
    /// rollback and fails the batch `Indeterminate`, unwritten, if that fails again.
    /// Returns the ordinal of each record of `batch`, in order.
    fn commit(&mut self, lane: &InLane<DurabilityIo>, batch: &[CommitRecord]) -> Result<Vec<u64>, BarrierError>;

    /// The user's "Retry storage" (SM §8): the `PendingRollback` truncation alone. A writer in
    /// `Clean` answers `Ok`.
    fn retry(&mut self, lane: &InLane<DurabilityIo>) -> Result<(), BarrierError>;

    /// The rewrite a mark owes what the log stored before it (`redactSessionFiles`), with no batch to commit: what
    /// [`Self::commit`] runs before it appends. Nothing for a log that redacts nothing.
    fn redact(&mut self, _lane: &InLane<DurabilityIo>) {}

    /// The writer's clean end, once nothing more is appended ([`super::durability::Retirer`]): the log is closed (a final
    /// checkpoint when one is due, else no frame), and the returned wait resolves `Ok` once the catalog holds the log
    /// through its end with the session's row no longer marked for a writer, committed together. An `Err` names why the
    /// mark stays (a fenced or indeterminate writer, a projection the catalog never took): the next start then reads the
    /// session's log again. A log with no catalog mark has nothing to settle.
    fn retire(self: Box<Self>, _lane: &InLane<DurabilityIo>) -> futures::future::BoxFuture<'static, Result<(), String>> {
        Box::pin(std::future::ready(Ok(())))
    }
}

/// Store-private result of open job J1 (catalog row, reverse scan, tail bytes).
pub struct HeadRead(pub Box<dyn Any + Send>);

/// Store-private result of open job J2 (window rows, open sets, checkpoint-state blob).
pub struct WindowRead(pub Box<dyn Any + Send>);

/// Today's `ingestSessionTurn` (`session-search-ingest.mjs:121`): the session-search copy of what
/// a session stored, after a turn's terminal record is durable.
pub trait TurnIngest: Send + Sync + 'static {
    /// Fire-and-forget; never fails the caller.
    fn ingest_turn(&self, id: &ThreadId);
}

/// A session's stored metadata as today's `readStoredSessionMetadata` gives it
/// [`ThreadStore::copies_of`]: the sessions whose set names the session, the sessions whose set is unknown with the
/// ordinal each is projected to, and the first session the catalog holds as not readable (whether it names the
/// session is not known).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OffloadCopies {
    pub copies: Vec<String>,
    pub unknown: Vec<(String, i64)>,
    pub unreadable: Option<String>,
}

/// (`store-summary-reader.mjs:386`): each field is `x || null`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionMeta {
    /// `session.title || null`.
    pub title: Option<String>,
    /// `session.agent || null`.
    pub agent: Value,
    /// `session.ownerSessionId || session.parentSessionId || null`.
    pub owner_session_id: Value,
    /// `session.sourceType || null`.
    pub source_type: Value,
    /// `Number(session.lastUsedAt) || 0`: every completed turn moves it.
    pub last_used_at: f64,
    /// `knownSessionCwds`' list-row part: `cwd`, `workspace.cwd`, `workspace.projectPath`,
    /// each a non-empty string, once.
    pub cwds: Vec<String>,
    /// The list row itself (`storedSessionRows()`' entry): its `messageCount`, `compactCount`,
    /// `cwd`, `desktopSession` and `workspace`.
    pub row: Value,
}

/// `Number(value) || 0`.
pub(crate) fn last_used(value: Option<&Value>) -> f64 {
    let n = value.map_or(0.0, mixdog_js::to_number);
    if n.is_nan() { 0.0 } else { n }
}

impl SessionMeta {
    /// From the index: the raw title and the list row's `summary` JSON.
    pub fn of(title: Option<String>, summary: &str) -> Self {
        let row: Value = serde_json::from_str(summary).unwrap_or(Value::Null);
        let field = |key: &str| row.get(key).cloned().unwrap_or(Value::Null);
        Self {
            title: title.filter(|title| !title.is_empty()),
            agent: field("agent"),
            owner_session_id: field("ownerSessionId"),
            source_type: field("sourceType"),
            last_used_at: last_used(row.get("lastUsedAt")),
            cwds: super::delete::row_cwds(&row),
            row,
        }
    }
}

/// Today's `onSensitiveValuesMarked(sessionId, listener)` (`sensitive-values.mjs:87`).
pub trait SensitiveMarks: Send + Sync + 'static {
    /// Calls `listener` whenever `thread` gains a sensitive value, until the returned guard
    /// drops.
    fn on_marked(&self, thread: &ThreadId, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send>;
    /// `redactSettledText`: what of streaming `text` can be journaled now, the thread's values redacted; the byte offsets
    /// `places` in the text become those in what is journaled.
    fn redact_settled(&self, thread: &ThreadId, text: &str, places: &mut [usize]) -> String;

    /// `rememberSensitiveValues(sessionId, executionCalls)` (`loop/tool-phase.mjs:49`): the values the sensitive fills of
    /// `calls` (`{name, arguments}` objects, the execution view) carry are marked for `thread`, before any of the calls is
    /// committed or runs. True when the thread gained a value.
    fn remember(&self, thread: &ThreadId, calls: &[Value]) -> bool;

    /// Text of `from` went to `to` (a worker's turn reports to its owner): `from`'s values, now and later, are marked
    /// for `to` and on along `to`'s own carries (`SensitiveStore::carry`).
    fn carry(&self, _from: &ThreadId, _to: &ThreadId) {}

    /// Drops all in-memory state and carry edges for a purged `thread` (collapsing transitive edges).
    fn forget_session(&self, _thread: &ThreadId) {}

    /// The one listener told every thread that gained a value carried from another; `false` when one is set already.
    fn on_carried(&self, _listener: Box<dyn Fn(&ThreadId) + Send + Sync>) -> bool {
        false
    }

    /// Install the durable carry graph at startup, before restoring any pending marks.
    fn restore_carries(&self, _carries: Vec<(String, String)>) {}

    /// Restore an already journaled mark at startup. Returns the sessions that need to be scanned before exposure.
    fn restore(&self, _origin: String, _sessions: Vec<String>, _values: Vec<String>) -> std::collections::BTreeSet<String> {
        std::collections::BTreeSet::new()
    }

    /// The journal the marks and carries are written to before they take effect; `false` when one is bound already.
    fn journal_with(&self, _journal: Arc<dyn mixdog_services::memory::sensitive::MarkJournal>) -> bool {
        false
    }

    /// `record` as the log stores it (`_messageForDisk`, `store/serialize.mjs:33`): every message body it carries (an item's
    /// body and prompt text, an amend's body, a compaction's replacement entries) through the sensitive projection
    /// (`redactSensitiveMessage`, `sensitive-projection.mjs:69`); `None` when it is stored as it is. A body the projection
    /// changes is held in full for the process, as Node's loaded session keeps it ([`Self::held`]).
    fn stored(&self, thread: &ThreadId, record: &Record) -> Option<Record>;

    /// The model rows of `thread` as the process's own copy has them (Node's `session.messages`, which the stored
    /// projection never touches): each row whose stored body was redacted gets back the body it was committed with.
    fn held(&self, thread: &ThreadId, rows: &mut [(mixdog_core_api::ids::ItemId, Value)]);

    /// `redactSensitiveMessages(sessionId, messages)` (`sensitive-projection.mjs:91`).
    fn redacted(&self, thread: &ThreadId, messages: &[Value]) -> Vec<Value>;

    /// How many marks `thread` has taken (0: none); it moves at every mark.
    fn version(&self, _thread: &ThreadId) -> u64 {
        0
    }

    /// `redactSensitiveText(sessionId, text)`.
    fn redact_text(&self, _thread: &ThreadId, text: &str) -> String {
        text.to_owned()
    }

    /// One pass over the records `thread` stored before its newest mark, oldest first (`redactSessionFiles`,
    /// `session-writers.mjs`): each as [`Self::stored`] stores it now, `None` when it stays as it is. A body it changes is
    /// held in full like a new one's; a body it keeps leaves the held copy as it is unless this pass took it.
    fn rewriter<'a>(&'a self, _thread: &ThreadId) -> Box<RecordRewriter<'a>> {
        Box::new(|_| None)
    }
}

pub type CloseSubmit<'a> = dyn FnOnce(Vec<Value>) -> futures::future::BoxFuture<'static, ()> + Send + 'a;

/// Today's `ingestSessionIntoMemory` (`memory-ingest.mjs:15`) when a session closes.
pub trait CloseIngest: Send + Sync + 'static {
    /// Called only after a close is accepted. `None` avoids reading the model context.
    fn prepare<'a>(&'a self, id: &'a ThreadId, cwd: &'a str) -> Option<Box<CloseSubmit<'a>>> {
        Some(Box::new(move |messages| self.ingest(id, cwd, messages)))
    }

    /// Best effort: never fails. `cwd` is the session's; `messages` its model context.
    fn ingest(&self, id: &ThreadId, cwd: &str, messages: Vec<Value>) -> futures::future::BoxFuture<'static, ()>;
}

/// Store-private state of a model-context read between its lane steps.
pub struct ContextRead(pub Box<dyn Any + Send>);

/// What a model-context cpu step leaves.
pub enum ContextStep {
    /// The read continues with another io step.
    More(ContextRead),
    /// A decoded page, oldest first. A stale cursor starts again with `first`, even if the replacement is empty.
    Page { first: bool, rows: Vec<(mixdog_core_api::ids::ItemId, Value)>, next: Option<ContextRead> },
}

/// Store-private position where appends continue (open-for-append happens at the first write).
#[derive(Clone)]
pub struct AppendPosition(pub std::sync::Arc<dyn Any + Send + Sync>);

/// One compaction divider of the restored window (`SqliteStore::dividers`, 1.4.5's
/// "Conversation compacted" row): shown before window row `before` (the window's length:
/// after every row), then the model-switch boundaries anchored on its replacement entries.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowDivider {
    pub before: usize,
    /// The `compacted` frame's ordinal: a boundary on its summary names it.
    pub ordinal: u64,
    pub cid: String,
    pub at: Option<i64>,
    pub model_switches: Vec<ModelSwitchEntry>,
}

/// A decoded log: the state at its newest checkpoint plus the committed frames after it
/// (SPEC R28). The session folds `tail` onto the checkpoint state with the same fold it uses
/// for live records, so a reopened thread equals the thread before it was unloaded.
pub struct OpenedLog {
    /// Folded header at the checkpoint.
    pub header: Header,
    /// The `session` record's `control`: the desktop's control session.
    pub control: bool,
    pub history_rev: u64,
    /// Ordinal of the first history row of the lineage (the target of `thread/clear`).
    pub lineage_start: u64,
    /// Runs `started` without a terminal phase, approvals `requested` and not resolved, and
    /// queue entries not dequeued, as of the checkpoint, with their records.
    pub runs: Vec<(u64, RunRecord)>,
    pub approvals: Vec<(u64, ApprovalRecord)>,
    pub queue: Vec<(u64, QueueRecord)>,
    /// The newest visible, non-superseded rows before the checkpoint, oldest first, bounded
    /// by the UI window (≤ 200 rows, ≤ 2 MiB bodies).
    pub window: Vec<(u64, ItemRecord)>,
    /// The ordinals of the `window` rows a compaction took out of the context: shown marked `archived`.
    pub archived: Vec<u64>,
    /// The compaction dividers among the window's rows, in display order.
    pub dividers: Vec<WindowDivider>,
    /// Rows older than `window` exist.
    pub has_older: bool,
    /// The prompt-history session part as of the checkpoint: the lineage's non-superseded
    /// `user` rows, newest first, deduped, at most 50 (`prompt_history`); read in J2.
    pub prompts: Vec<String>,
    /// The session's `log_id` and the ordinal its next record gets (fork bases).
    pub log_id: String,
    pub next_ordinal: u64,
    /// Committed frames after the checkpoint, in ordinal order.
    pub tail: Vec<(u64, Record)>,
    /// The drafts of `runs` folded over the whole log (a draft may precede the checkpoint), by run id; empty when `tail`
    /// holds every record of the open runs.
    pub drafts: Vec<(String, super::turn_draft::RunDraft)>,
    pub append: AppendPosition,
    /// Why the log takes no write, when it takes none.
    pub damage: Option<LogDamage>,
}

/// Why a stored log takes no write.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LogDamage {
    /// Frames after its newest anchor do not read: [`ThreadStore::repair_log`] cuts them off.
    Frames,
    /// Contents its state needs are gone: no cut brings them back.
    Contents,
}

/// Why [`ThreadStore::repair_log`] left a log as it was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RepairRefused {
    /// [`LogDamage::Contents`].
    ContentsLost,
    /// Another thread continues this one from after the damage: rows written after the repair would be that thread's too.
    Continued,
    /// The log does not end where the caller's thread was read to.
    Changed,
    /// A read or a write failed; it is in the log.
    Failed,
}

/// What a history page shows of one record beyond its rows, as the restored window shows it: whether a compaction took
/// the record out of the model context (1.4.5 `archived`), and the compaction dividers that follow it (each sits at its
/// compaction's own record, so it is shown after the newest row older than that record).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RowDecor {
    pub archived: bool,
    pub dividers_after: Vec<WindowDivider>,
    /// Where the record's turn stores its end, when not on a message of the turn: the record is shown by
    /// [`Transcript::rows_as`] with it.
    pub end: Option<TurnEndForm>,
}

/// One compaction boundary of a page of occurrences ([`ThreadStore::unit_page`]): an occurrence of its own, at the
/// compaction's record.
#[derive(Clone, Debug, PartialEq)]
pub struct PageBoundary {
    /// The `compacted` frame's ordinal.
    pub ordinal: u64,
    pub cid: String,
    pub at: Option<i64>,
    pub model_switches: Vec<ModelSwitchEntry>,
}

/// Where in a thread's history a stored page is read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PageAt {
    /// The newest records.
    Newest,
    /// The oldest records.
    Oldest,
    /// The record of the oldest row a client's id can name, then the records older than it.
    Before(String),
    /// That record, then the records newer than it.
    After(String),
    /// The record at this place, then the records newer than it.
    At(RecordPlace),
}

/// Where a record of a thread's lineage is stored: the log that holds it, and its ordinal there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecordPlace {
    pub session: String,
    pub ordinal: u64,
}

/// The names of a log's rows, by ordinal, from the bodies below the ordinal `below`.
#[derive(Clone, Debug)]
pub struct RowsNamed {
    pub session: String,
    pub below: u64,
    pub names: Vec<(u64, Vec<String>)>,
}

/// The history revision places were read at, and those of each name asked for.
pub type ItemPlaces = (u64, Vec<Vec<RecordPlace>>);

/// One stored page asked of [`ThreadStore::history_page`]: `records` records at `at` (beside the named record itself).
#[derive(Clone, Debug)]
pub struct PageAsk {
    pub at: PageAt,
    pub records: usize,
}

/// What a page read's job would have had to wait for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HeldBy {
    /// A rewrite holds the logs.
    Rewrite,
    /// An operation that may change the shape of the history (a rewind's append, its rollback, a rewrite's swap) ran on
    /// one of `logs` while they were read or began after: what they held then may be frames no one is ever told were
    /// written. A page is of logs at rest: it is read again once these are.
    Writer { logs: Vec<String> },
    /// The index and the log were not at one history revision for the whole read. `behind`: the logs at rest hold a
    /// write the index lacks; `None`: the history moved under the read, which is asked again as it is.
    Index { behind: Option<Behind> },
}

/// What a page waits for when the logs hold a write the index lacks: whichever comes first of the two changes that make
/// its answer another one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Behind {
    /// The index answers a projection after this mark: the write is among those.
    pub mark: u64,
    /// One of these logs leaves the shape version the page read it at: the write was cut (a rollback run later) or
    /// followed by another.
    pub logs: Vec<(String, u64)>,
}

/// One lineage log's settled state when a page was read (`[thread, base, ...]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineageWatermark {
    pub session: String,
    /// Exclusive fork bound for ancestor base logs (`None` for the thread's own log).
    pub end: Option<u64>,
    /// Settled log version held unchanged across the read.
    pub log_epoch: u64,
    /// Settled index projection sequence for this log, with no projection in flight across the read.
    pub projected: u64,
}

/// Exact snapshot identity a stored page was served from: two pages with equal `Some(watermark)` read the same
/// indexed history and log bytes across the thread and every ancestor base log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PageWatermark {
    /// Rewrite generation held across the read.
    pub rewrite: u64,
    /// History revision of the thread.
    pub rev: u64,
    /// Inherited-history cut (`Fold::base_cut`), if any.
    pub base_cut: Option<u64>,
    /// Settled state of `[thread, base, ...]`, in lineage order.
    pub lineage: Vec<LineageWatermark>,
}

/// The records of a stored page, oldest first.
pub struct PageRows {
    pub rev: u64,
    pub records: Vec<ItemRecord>,
    /// One per record, in the same order; empty for a store that marks none.
    pub decor: Vec<RowDecor>,
    /// Each record's ordinal, in the same order; empty for a store that numbers none.
    pub ordinals: Vec<u64>,
    /// No row is older than `records`.
    pub reaches_start: bool,
    /// No row is newer than `records`.
    pub reaches_end: bool,
    /// How many rows the id can name (see `HistoryAnchor::named`); 1 for a page no id places.
    pub named: u64,
    /// The compaction boundaries among `records` by ordinal, oldest first: those of a page of occurrences
    /// ([`ThreadStore::unit_page`]), which counts each as it counts a record and whose `decor` lists no divider. Empty
    /// for a page of records.
    pub boundaries: Vec<PageBoundary>,
    /// Exact snapshot watermark this page was served from; `None` when a write or projection overlapped the read or
    /// the store cannot prove snapshot identity (such pages are never joined incrementally).
    pub watermark: Option<PageWatermark>,
}

/// What [`ThreadStore::rewind_target`] found.
pub struct StoredRewind {
    /// The history revision the rest was read at.
    pub rev: u64,
    pub target: mixdog_store::sqlite::rewind::RewindTarget,
    pub cut: mixdog_store::sqlite::rewind::RewindCut,
    /// The newest record that shows rows below the target: what the transcript ends with after the rewind.
    pub previous: Option<ItemRecord>,
}

/// One live history row read for an undo scope, including hidden (`visible = false`) rows.
#[derive(Debug, Clone)]
pub struct StoredUndoRow {
    /// Lineage level (`0`: the queried thread; `> 0`: an ancestor base thread).
    pub level: usize,
    /// Session id of the lineage level whose log holds this record.
    pub session: ThreadId,
    pub ordinal: u64,
    pub visible: bool,
    pub archived: bool,
    /// Newest live amend ordinal applied to this row, if any.
    pub amend_ordinal: Option<u64>,
    /// Number of live amends folded onto this row.
    pub amend_count: usize,
    /// Decoded item record with amends and out-of-line slots resolved.
    pub record: ItemRecord,
}

/// Resolution of a user-message position in [`StoredUndoRead`].
#[derive(Debug, Clone)]
#[allow(clippy::large_enum_variant, reason = "one read's answer, moved out once")]
pub enum StoredUndoTarget {
    /// No live history row or pending queue entry matches the position.
    NotFound,
    /// The position names a pending (not yet delivered) queue entry.
    PendingQueue { qid: String },
    /// A live history row was found (visible or hidden), together with the live suffix from it to
    /// the end of history across the stored lineage (visible and hidden).
    Found {
        row: StoredUndoRow,
        /// Live `prompt_occurrences.text` for `row`, when the row has one.
        prompt_text: Option<String>,
        /// True when an earlier live model message row already exists in `row`'s turn.
        has_earlier_turn_message: bool,
        cut: mixdog_store::sqlite::rewind::RewindCut,
        /// Every live history row from `row.ordinal` to the end of history, oldest first,
        /// including hidden (`visible = false`) rows.
        suffix: Vec<StoredUndoRow>,
    },
}

/// Snapshot returned by [`ThreadStore::undo_history`].
#[derive(Debug, Clone)]
pub struct StoredUndoRead {
    pub history_rev: u64,
    pub base_cut: Option<u64>,
    pub observed_tail_ordinal: u64,
    /// `[thread, base, ...]` as `(session, fork_end_exclusive)`.
    pub lineage: Vec<(ThreadId, Option<u64>)>,
    pub target: StoredUndoTarget,
}

/// The rows [`ThreadStore::own_messages`] read, each with its ordinal, and the state of the index just before.
pub struct StoredMessages {
    pub history_rev: u64,
    /// Every record below this ordinal was in the index.
    pub tail_ordinal: u64,
    pub rows: Vec<(u64, ItemRecord)>,
}

/// What [`ThreadStore::history_page`] answers.
pub enum PageRead {
    Rows(PageRows),
    /// The store cannot place the page from its index: the caller decides it from the whole history.
    Unplaced,
    /// The job would have had to wait: it gave its worker back. The caller waits [`ThreadStore::page_held`] off the lane
    /// and asks again.
    Held(HeldBy),
}

/// Store-private continuation of a bounded turn-history scan.
pub struct TurnHistoryCursor(pub Box<dyn Any + Send>);

pub(super) fn turn_read_cancelled() -> CoreError {
    CoreError::Cancelled { by: "caller".into() }
}

pub(super) fn check_turn_read_cancel(cancel: &CancellationToken) -> Result<(), CoreError> {
    if cancel.is_cancelled() { Err(turn_read_cancelled()) } else { Ok(()) }
}

pub struct TurnHistoryChunk {
    /// Newest record first; each record's display rows still run oldest first.
    pub records: Vec<ItemRecord>,
    /// Where each record's turn stores its end ([`RowDecor::end`]), in the order of `records`.
    pub ends: Vec<Option<TurnEndForm>>,
    pub next: Option<TurnHistoryCursor>,
}

/// An op of a thread as its log holds it (P §9.2): the indexed row and the frame that carries it.
#[derive(Debug, Clone, PartialEq)]
pub struct StoredOp {
    pub method: String,
    pub digest: String,
    pub audience: Option<String>,
    pub state: mixdog_store::schema::record::OpState,
    /// The ordinal of the carrying frame: the op's `seq`.
    pub seq: u64,
    /// The response result the mutation record stored (≤ 16 KiB).
    pub result: Option<Value>,
    /// An `op` record's detail: the rejection, or `{effect, target}`.
    pub detail: Option<Value>,
}

/// The members of `header` named in `fields`, in the header's order; `None` for a session kept only to host a worker row.
pub fn header_fields<'a>(header: impl IntoIterator<Item = (&'a String, &'a serde_json::Value)>, fields: &[&str]) -> Option<Header> {
    let mut picked = Header::new();
    for (key, value) in header {
        if key == mixdog_store::archived_agent::WORKER_ROW_ONLY_KEY && value.as_bool() == Some(true) {
            return None;
        }
        if fields.contains(&key.as_str()) {
            picked.insert(key.clone(), value.clone());
        }
    }
    Some(picked)
}

/// Whom [`ThreadStore::watch_context_damage`] tells of a damaged thread.
pub type DamageWatch = Arc<dyn Fn(&ThreadId) + Send + Sync>;

/// The thread store's open and create paths (FORMAT.md §6.3, SPEC R28).
pub trait ThreadStore: Send + Sync + 'static {
    /// J1. `threadNotFound` for an unknown id.
    fn read_head(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<HeadRead, CoreError>;

    /// A stored session's whole header (its folded record), read without opening the thread:
    /// `threadNotFound` for an unknown or deleted one.
    fn read_header(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Header, CoreError>;

    /// The members of [`read_header`](Self::read_header) named in `fields`; `None` for a session kept only to host a
    /// worker row, which has no record a listing reads. A store that knows when a session's log was last written keeps
    /// the answer until then: the same few members of a finished worker are asked for again and again, and each was the
    /// whole header (a prompt and tool catalog of megabytes) read and decoded.
    fn read_header_fields(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, fields: &'static [&'static str]) -> Result<Option<Header>, CoreError> {
        Ok(header_fields(&self.read_header(lane, id)?, fields))
    }

    /// The header members named in `fields` (each one of `mixdog_store::worker::LISTED_FIELDS`) that a listing reads of a
    /// stored session, from the index and without opening its log; the members it does not name are not built. The outer
    /// `None`: the index cannot answer for the session and [`read_header`](Self::read_header) is the source; the inner
    /// `None`: a session kept only to host a worker row. One answer per session, in order and in one index read, run as
    /// the caller's lane job (a full lane is waited out where the job is queued).
    fn listed_rows(&self, _lane: &InLane<InteractiveIo>, ids: &[ThreadId], _fields: &[&str]) -> Result<Vec<Option<Option<Header>>>, CoreError> {
        Ok(vec![None; ids.len()])
    }

    /// The ids of the entries a stored session's queue holds, in order, read without opening the thread: `threadNotFound` for an
    /// unknown or deleted one.
    fn queued_ids(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError>;

    /// The `log_id` of a session `read_header` found, or of a base, deleted or not.
    fn read_log_id(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<String, CoreError>;

    /// J2.
    fn read_window(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, head: &HeadRead) -> Result<WindowRead, CoreError>;

    /// Frame scan, CRC and record parse of both reads.
    fn decode(&self, lane: &InLane<CpuInteractive>, id: &ThreadId, head: HeadRead, window: WindowRead) -> Result<OpenedLog, CoreError>;

    /// The lineage's non-superseded `user` rows, oldest first: the whole transcript today's
    /// `recomputePromptHistory` scans (a thread's prompt-history session part).
    fn user_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<ItemRecord>, CoreError>;

    /// The lineage's whole history, oldest first, as the transcript pages it (archived rows
    /// included): the session's whole stored conversation (`readSessionHistory`), with the
    /// history revision it is read at (it moves on every rewind and clear).
    fn history_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<(u64, Vec<ItemRecord>), CoreError>;

    /// Whether any visible `Form::Message` row in the thread's live lineage (archived by
    /// compaction included) is a qualifying user message: inline bodies are judged by `predicate`,
    /// and an out-of-line `user` body (`Slot::Blob`, over 256 KiB) counts without resolving it.
    fn any_user_message(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, predicate: &mut dyn FnMut(&Value) -> bool) -> Result<bool, CoreError> {
        let (_, rows) = self.history_rows(lane, id)?;
        Ok(rows.iter().any(|row| {
            row.form == mixdog_store::schema::record::Form::Message
                && match &row.body {
                    mixdog_store::schema::blob::Slot::Inline(body) => predicate(body),
                    mixdog_store::schema::blob::Slot::Blob(_) => row.role.as_ref().is_some_and(|role| role.as_str() == "user"),
                }
        }))
    }

    /// Visible `Form::Display` `turndone` rows that may need a turn-changes amend, oldest first.
    /// With `checkpoint_id = Some(cp)`, scans newest-first and stops at the matching checkpoint's
    /// `turndone` row; with `None`, collects every `turndone` row carrying `"changes"`.
    fn turn_end_rows_for_amend(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, checkpoint_id: Option<&str>) -> Result<Vec<ItemRecord>, CoreError> {
        let target_cp = checkpoint_id.map(str::trim);
        if target_cp == Some("") {
            return Ok(Vec::new());
        }
        let (_, rows) = self.history_rows(lane, id)?;
        let matches_turndone = |record: &ItemRecord| -> bool {
            if record.form != mixdog_store::schema::record::Form::Display {
                return false;
            }
            let mixdog_store::schema::blob::Slot::Inline(Value::Object(body)) = &record.body else {
                return false;
            };
            if body.get("kind").and_then(Value::as_str) != Some("turndone") {
                return false;
            }
            match target_cp {
                Some(cp) => body.get("checkpointId").and_then(Value::as_str).map(str::trim) == Some(cp),
                None => body.contains_key("changes"),
            }
        };
        if target_cp.is_some() {
            return Ok(rows.into_iter().rev().find(matches_turndone).into_iter().collect());
        }
        Ok(rows.into_iter().filter(matches_turndone).collect())
    }

    /// Resolve `shown` and read the live suffix from it to the end of history across the stored
    /// lineage, **including hidden (`visible = false`) rows** and compaction-archived prompts.
    ///
    /// Intentionally has no default implementation so no store can silently fall back to
    /// visible-only reads.
    fn undo_history(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<StoredUndoRead, CoreError>;

    /// The live model messages of `span` in thread `id`'s own log, **including hidden (`visible = false`) rows** and those a
    /// compaction took out of the model context. No default, as [`undo_history`](Self::undo_history) has none.
    fn own_messages(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, span: MessageSpan) -> Result<StoredMessages, CoreError>;

    /// A bounded scan of the same records as [`Self::history_rows`], newest first. `None` means the store cannot
    /// provide one consistent scan; the caller discards any partial result and uses the whole-history read.
    fn turn_history_chunk(
        &self,
        _lane: &InLane<InteractiveIo>,
        _id: &ThreadId,
        _after: Option<TurnHistoryCursor>,
        cancel: &CancellationToken,
    ) -> Result<Option<TurnHistoryChunk>, CoreError> {
        check_turn_read_cancel(cancel)?;
        Ok(None)
    }

    /// The authoritative read for an item-bearing turn page or an invalidated scan.
    fn turn_history_full(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        cancel: &CancellationToken,
    ) -> Result<(Vec<ItemRecord>, Vec<RowDecor>), CoreError> {
        check_turn_read_cancel(cancel)?;
        let (_, records, decor, _) = self.history_tail_decor(lane, id, usize::MAX)?;
        check_turn_read_cancel(cancel)?;
        Ok((records, decor))
    }

    /// [`history_rows`](Self::history_rows) of the newest `rows` rows only (oldest first), with whether they are all of
    /// the history: a page of the transcript reads the rows it shows, not the whole conversation.
    fn history_tail(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, rows: usize) -> Result<(u64, Vec<ItemRecord>, bool), CoreError> {
        let (rev, mut all) = self.history_rows(lane, id)?;
        let complete = all.len() <= rows;
        all.drain(..all.len().saturating_sub(rows));
        Ok((rev, all, complete))
    }

    /// The records (by ordinal) among the window's rows that a reopened window shows as taken out of the model context
    /// (`OpenedLog::archived`), read once the index holds every write acked so far. Empty for a store that marks none.
    fn window_archived(&self, _lane: &InLane<InteractiveIo>, _id: &ThreadId) -> Result<Vec<u64>, CoreError> {
        Ok(Vec::new())
    }

    /// [`history_tail`](Self::history_tail) with each record's [`RowDecor`] (one per record; empty for a store that marks none).
    fn history_tail_decor(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, rows: usize) -> Result<(u64, Vec<ItemRecord>, Vec<RowDecor>, bool), CoreError> {
        let (rev, records, complete) = self.history_tail(lane, id, rows)?;
        Ok((rev, records, Vec::new(), complete))
    }

    /// One stored page of the transcript: the records `ask` names and no others, so a page costs what it shows whatever
    /// the thread holds, read as one job that waits for nothing (it answers [`PageRead::Held`] instead), reports each
    /// record to `ctl` and stops once `ctl` is cancelled. A store without an index of its rows gives its newest records
    /// and leaves every other place to the whole history.
    fn history_page(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, ask: &PageAsk, ctl: &super::read_trace::ReadCtl) -> Result<PageRead, CoreError> {
        ctl.check()?;
        if ask.at != PageAt::Newest {
            return Ok(PageRead::Unplaced);
        }
        let (rev, records, decor, complete) = self.history_tail_decor(lane, id, ask.records)?;
        Ok(PageRead::Rows(PageRows {
            rev,
            records,
            decor,
            ordinals: Vec::new(),
            reaches_start: complete,
            reaches_end: true,
            named: 1,
            boundaries: Vec::new(),
            watermark: None,
        }))
    }

    /// [`history_page`](Self::history_page) over the occurrences of the transcript: each record that is shown, and
    /// each compaction that lists a divider as a boundary of its own at the compaction's ordinal
    /// ([`PageRows::boundaries`]), in one log order. `ask.records` counts occurrences, and `ask.at` names one by its
    /// position, a boundary's included, to read back from or on from. A store that numbers no records has no
    /// boundaries to place: its page of records.
    fn unit_page(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, ask: &PageAsk, ctl: &super::read_trace::ReadCtl) -> Result<PageRead, CoreError> {
        self.history_page(lane, id, ask, ctl)
    }

    /// The record that stores the result of each tool call of `calls`, in the thread's current lineage, oldest first,
    /// with the history revision they were read at: whatever distance lies between a call and its result. Each call
    /// is named with the ordinal of the record that shows it (a page's unit), which places its turn; one with no
    /// stored result has no record. A store without an index of its rows finds none.
    fn call_results(&self, _lane: &InLane<InteractiveIo>, _id: &ThreadId, _calls: &[(u64, String)]) -> Result<(u64, Vec<ItemRecord>), CoreError> {
        Ok((0, Vec::new()))
    }

    /// For each of `asked` (an id a client holds for a row, and the ids a call it names may be stored under),
    /// the records that can show the row, oldest first. `None`: the store indexes no rows.
    fn item_places(&self, _lane: &InLane<InteractiveIo>, _id: &ThreadId, _asked: &[(String, Vec<String>)]) -> Result<Option<ItemPlaces>, CoreError> {
        Ok(None)
    }

    /// The next names of the thread's rows the index does not hold yet, read from the stored bodies in one bounded job, for
    /// [`put_names`](Self::put_names); `None` once it holds them all. An index written by an earlier build lacks those of a reply's
    /// later parts.
    fn missing_names(&self, _lane: &InLane<InteractiveIo>, _id: &ThreadId) -> Result<Option<RowsNamed>, CoreError> {
        Ok(None)
    }

    /// Writes `names` to the index; the next [`missing_names`](Self::missing_names) goes on after them.
    fn put_names(&self, _names: RowsNamed) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// The thread's live prompts a rewind can name, older than the ordinal `before`, newest first, with the history
    /// revision they were read at.
    fn rewind_targets(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(u64, Vec<mixdog_store::sqlite::rewind::RewindTarget>), CoreError>;

    /// The prompt a client's id `shown` names in the stored history, however old, with what a rewind to it removes;
    /// `None` when no live prompt is named. The one resolver of a rewind's target.
    fn rewind_target(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<Option<StoredRewind>, CoreError>;

    /// Resolves once a page read's job of thread `id` has nothing to wait for: no rewrite holds the logs, every write of
    /// the thread sent to the index before this was asked has been through its writer, a hold of its log released (with
    /// no bound: each answer is the wait's progress, and its end is the last of them or the projector's), and the index is
    /// not repairing the thread's rows. Other threads' writes queued at the index writer are not waited for.
    fn page_ready(&self, _id: &ThreadId) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// Resolves once what held a page read's job has changed, so that the page asked again is another answer: the logs of
    /// a [`HeldBy::Writer`] at rest; for a [`Behind`], a projection answered after its mark or one of its logs moved.
    /// At once for the others ([`page_ready`](Self::page_ready) waits for a rewrite). An error when the change can no
    /// longer come: the index projector stopped.
    fn page_held(&self, _by: &HeldBy) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        Box::pin(std::future::ready(Ok(())))
    }

    /// P §9.2 thread-scope lookup: the stored record of op `op` of thread `id` (the index
    /// holds every barrier acked so far), `None` when the thread never recorded it.
    fn thread_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<StoredOp>, CoreError>;

    /// Whether thread `id`'s journal holds a record of op `op`, as the authority for that operation: the record, or
    /// `None` only when the journal is known to hold none. An index derived from the journal answers only while it is
    /// known level with it; where it may lack the thread's rows the journal itself is read, and what cannot be
    /// established is an error, never `None`. Every store states its own answer.
    fn committed_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<StoredOp>, CoreError>;

    /// The answer the first acceptance of client submission `submission` of thread `id` got (`{kind:"started", turnId}` or
    /// `{kind:"queued", queuedId}`), once the index holds every barrier acked so far; `None` when the thread never accepted it.
    /// A store that keeps no submission index answers `None`.
    fn submission(&self, _lane: &InLane<InteractiveIo>, _id: &ThreadId, _submission: &str) -> Result<Option<Value>, CoreError> {
        Ok(None)
    }

    /// The ops of thread `id` that were fenced (P §9.4), read once when the thread loads.
    fn fenced_ops(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError>;

    /// The live history row `iid` of the lineage with its ordinal, as the transcript reads it;
    /// `None` when no live row has that id.
    fn history_row(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<(u64, ItemRecord)>, CoreError>;

    /// The live `compacted` frame of the lineage whose replacement holds the entry `iid` (a
    /// compaction summary has no history row), with its ordinal and `cid`: a `model_switch`
    /// anchor on it is `{iid, ordinal}`. The newest such frame; `None` when no live one
    /// holds it.
    fn compaction_entry(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<CompactionEntry>, CoreError>;

    /// The io step of a model-context read (the lineage's model rows since its last
    /// compaction, as acked so far): `None` starts the read; a stale page restarts it.
    fn context_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, read: Option<ContextRead>) -> Result<ContextRead, CoreError>;

    /// How many rows [`context_io`](Self::context_io) and [`context_cpu`](Self::context_cpu) would read: the length of the
    /// model context, answered without reading, decoding or returning a row.
    fn context_len(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<usize, CoreError>;

    /// The length of the thread's model context as its log holds it now, when the store keeps it in memory (counted
    /// once, then followed through the thread's own commits): no lane, no index, no log. A number to show: it may be
    /// ahead of the rows the index has taken so far, so a caller that reads rows by it asks
    /// [`context_len`](Self::context_len). `None`: nothing kept answers, and [`context_len`](Self::context_len) counts.
    fn context_len_kept(&self, _id: &ThreadId) -> Option<usize> {
        None
    }

    /// [`context_io`](Self::context_io)'s first step for the rows from the `skip`th on only (as
    /// [`context_len`](Self::context_len) counts them): the read's later steps are the same, and its rows are the context's
    /// without its first `skip`, with no frame of those read.
    fn context_from_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, skip: usize) -> Result<ContextRead, CoreError>;

    /// [`context_io`](Self::context_io)'s first step for a reader that takes what is readable: a row the log's damage took is
    /// read as a stand-in (`mixdog_store::context::lost_body`) where another read fails.
    fn context_past_damage_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<ContextRead, CoreError> {
        self.context_io(lane, id, None)
    }

    /// `told` hears of every thread one of whose context reads met damage of its log. The newest watcher is the one told.
    fn watch_context_damage(&self, _told: DamageWatch) {}

    /// One index read of a session's metadata; `None` when the catalog does not list it.
    fn session_meta(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<Option<SessionMeta>, CoreError>>;

    /// The sessions, not deleted, whose header carries `child`'s archived agent result (one index range).
    fn archived_agent_parents(&self, child: &ThreadId) -> futures::future::BoxFuture<'static, Result<Vec<ThreadId>, CoreError>>;

    /// Resolves once the index holds every write acknowledged so far (the exact class: an error when it is behind past
    /// the bound, or when a write of `id` failed to go in). A store without an index holds its writes at once.
    fn indexed(&self, _id: &ThreadId) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        Box::pin(async { Ok(()) })
    }

    /// The copies of `id`'s conversation the catalog lists: the sessions whose reference set names `id`
    /// (`mixdog_store::offload_sources`: an inheritance's heir, a clear's fork, the copies of those, a session
    /// migrated naming `id`'s sidecars), once the catalog holds every acked projection, without opening any session;
    /// and every other session whose set is unknown (its header holds none: an older build's), with the ordinal it is
    /// projected to, for the caller to scan; and the first session it could not read (whether that one names `id` is
    /// not known). An error when the catalog cannot answer, or a copy naming `id` is still being made
    /// (`offloadInheriting` by this boot).
    fn copies_of(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<OffloadCopies, CoreError>>;

    /// Stores what a scan of `session`'s transcript at `ordinal` names (the sessions whose sidecars it may name), for a
    /// session [`ThreadStore::copies_of`] answered as unknown.
    fn record_offload_scan(&self, session: &str, ordinal: i64, sources: Vec<String>) -> futures::future::BoxFuture<'static, Result<(), CoreError>>;

    /// After a delete mark is acked: the index takes every projection acked so far, then the
    /// fork-aware purge removes each deleted session no live lineage reads (files and index
    /// rows). The ids it removed.
    fn purge_deleted(&self) -> futures::future::BoxFuture<'static, Result<Vec<String>, CoreError>>;

    /// Resolves once no sensitive rewrite holds the reads and the index holds the writes of thread `id` acknowledged so far
    /// (within the exact class's bound): a read of the thread awaits it before it takes an io-interactive thread, so a read
    /// issued during a rewrite, or behind its thread's own writes, waits off the lane instead of filling it. Other threads'
    /// writes are not waited for. Stores that never rewrite resolve at once.
    fn unheld(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, ()> {
        self.unheld_all(std::slice::from_ref(id))
    }

    /// Thread `id` is loaded in the directory: the store may retain read caches (`shapes`, `picked`) until [`Self::forget`].
    fn retain(&self, _id: &ThreadId) {}

    /// Thread `id` was unloaded or deleted: what the store kept of it for its reads goes (a read after this keeps its own).
    fn forget(&self, _id: &ThreadId) {}

    /// [`unheld`](Self::unheld) of every thread of `ids` in one wait, within one bound for all of them.
    fn unheld_all(&self, _ids: &[ThreadId]) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(std::future::ready(()))
    }

    /// Resolves once `id` is no longer held for a sensitive rewrite this start still runs: it was released (its record
    /// reads again), or its rewrite failed (its reads are refused as failed until the next start). A read refused as
    /// `coreMigrating` of kind `sensitiveRewrite` was told to wait, not that it failed: a caller that must answer with
    /// the record awaits this and reads again. Stores that never rewrite resolve at once.
    fn rewritten(&self, _id: &ThreadId) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(std::future::ready(()))
    }

    /// The cpu step of a model-context read.
    fn context_cpu(&self, lane: &InLane<CpuInteractive>, read: ContextRead) -> Result<ContextStep, CoreError>;

    /// Open for append under the writer claim (tmp sweep, torn-tail truncation, SM §8
    /// `Opening`), at the thread's first write.
    fn open_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, at: AppendPosition) -> Result<Box<dyn SessionLog>, BarrierError>;

    /// [`open_log`](Self::open_log) for the delete mark alone, which a log that takes no other write takes past its damage.
    fn open_log_to_delete(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, at: AppendPosition) -> Result<Box<dyn SessionLog>, BarrierError> {
        self.open_log(lane, id, at)
    }

    /// The user's repair of the thread's damaged log (FORMAT.md §3.4), with no writer of it open: what the log and the index
    /// hold from the damage on is gone after it, kept aside, and the next write at `at` opens the log anew. `kept_end`: the
    /// ordinal after the last record the loaded thread holds. The damage is the one found now; a log cut by a repair that
    /// failed after it is finished. Answers the ordinal the log was cut at.
    fn repair_log(&self, _lane: &InLane<DurabilityIo>, _id: &ThreadId, _at: &AppendPosition, _kept_end: u64) -> Result<u64, RepairRefused> {
        Err(RepairRefused::Failed)
    }

    /// A new session: publishes `log.000000` whose first frame is `session` (`publish_file`).
    /// Returns the writer and the session frame's ordinal.
    fn create_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, session: &CommitRecord) -> Result<(Box<dyn SessionLog>, u64), BarrierError>;

    /// A write of a run's draft file beside the thread's log (`mixdog_store::draft_file`).
    fn draft_write(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, write: &super::turn_draft::DraftWrite) -> Result<(), CoreError>;
}

/// One item a history row shows.
#[derive(Clone, Debug, PartialEq)]
pub enum Shown {
    /// A new item.
    Item(ThreadItem),
    /// Facts for an item an earlier row showed (a tool result for its call's `ToolCall`):
    /// merged into that item by [`merge_update`]; nothing when that item is not in view.
    Update(ThreadItem),
}

/// Whether `update` is for the item `existing`. A tool card is keyed by its provider call id (`run.callId`, Node's
/// `pendingToolCalls` key); every other item by its id.
pub fn updates(existing: &ThreadItem, update: &ThreadItem) -> bool {
    match (existing, update) {
        (ThreadItem::ToolCall { run: held, .. }, ThreadItem::ToolCall { run: new, .. }) => new.call_id.is_some() && held.call_id == new.call_id,
        _ => existing.id() == update.id(),
    }
}

/// A `ToolCall` update keeps the call (name, input, meta) and takes the result's output and
/// every `ToolRun` fact the update sets; any other update replaces the item.
pub fn merge_update(existing: &ThreadItem, update: &ThreadItem) -> ThreadItem {
    match (existing, update) {
        (ThreadItem::ToolCall { id, name, input, output, run, meta }, ThreadItem::ToolCall { output: new_output, run: new_run, meta: new_meta, .. }) => {
            // The result decides how the call ended (`Failed` for an error result), as a restore attaching it does
            // (`attachRestoredToolResult`); the rest of the call's meta stays.
            let mut meta = meta.clone();
            if new_meta.status.is_some() {
                meta.status = new_meta.status;
            }
            let mut run = run.clone();
            overlay(&mut run.call_id, &new_run.call_id);
            overlay(&mut run.result, &new_run.result);
            overlay(&mut run.raw_result, &new_run.raw_result);
            overlay(&mut run.is_error, &new_run.is_error);
            overlay(&mut run.started_at, &new_run.started_at);
            overlay(&mut run.completed_at, &new_run.completed_at);
            overlay(&mut run.ui_diff, &new_run.ui_diff);
            overlay(&mut run.tool_meta, &new_run.tool_meta);
            overlay(&mut run.count, &new_run.count);
            overlay(&mut run.completed_count, &new_run.completed_count);
            overlay(&mut run.aggregate, &new_run.aggregate);
            overlay(&mut run.live, &new_run.live);
            ThreadItem::ToolCall { id: id.clone(), name: name.clone(), input: input.clone(), output: new_output.clone().or_else(|| output.clone()), run, meta }
        }
        _ => update.clone(),
    }
}

fn overlay<T: Clone>(slot: &mut Option<T>, value: &Option<T>) {
    if value.is_some() {
        slot.clone_from(value);
    }
}

/// The display projection of history rows and queue entries (P §5.3). Runs on cpu-interactive
/// for live records and for the window of an open, so both paths show the same item.
pub trait Transcript: Send + Sync + 'static {
    /// The items a history row shows, in order (today's per-message rows: an assistant reply,
    /// its tool calls, its turn end, its status rows); empty for a row without one. Ids are
    /// stable per record, so a reopened thread shows the same items.
    fn items(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord) -> Vec<Shown>;

    /// The items of `items` that are rows (no result updates), each with the byte length of the
    /// display row it stands for: what a history page's byte budget counts (Node measures
    /// `JSON.stringify` of the transcript row).
    fn rows(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord) -> Vec<(ThreadItem, usize)>;

    /// [`items`](Self::items) of a record whose turn stores its end as `end` (the turn's `started` record,
    /// `RunRecord::end`; `None`: on the message it ended on). The form is the turn's durable mark, whatever build
    /// reads it: a message of a turn with a display end shows no end of its own, and the turn's end is the display
    /// record written for it.
    fn items_as(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord, end: Option<TurnEndForm>) -> Vec<Shown> {
        let _ = end;
        self.items(lane, record)
    }

    /// [`rows`](Self::rows), as [`items_as`](Self::items_as).
    fn rows_as(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord, end: Option<TurnEndForm>) -> Vec<(ThreadItem, usize)> {
        let _ = end;
        self.rows(lane, record)
    }

    /// The `queued` row of a queue entry (`thread/queue/changed`).
    fn queued(&self, qid: &str, entry: &Value) -> Value;

    /// The history-row body of a user prompt (the model message the run reads back). `originals_missing`: how many of its
    /// images go with only their smaller copy ([`super::staged_originals::drop_missing`]), recorded with the message.
    fn user_message(&self, input: &TurnInput, originals_missing: u32) -> Value;

    /// The thread's list row as the snapshot's `thread` field carries it.
    fn summary(&self, id: &ThreadId, header: &Header) -> ThreadSummary;
}

/// The session's tool-policy surface (`mixdog_tools::policy::SessionSurface`) derived from its
/// header (`schemaAllowedTools`, `disallowedTools`, `toolSpec`, scope and owner) and the live
/// settings, agent and project policy (today's `stageToolAvailability`,
/// `preDispatchDenyForSession`). The per-tool `connector_disabled` / `project_disabled` flags
/// depend on the called tool: the tool executor sets them per call.
pub trait ToolSurfaceSource: Send + Sync + 'static {
    fn surface(&self, thread: &ThreadId, header: &Header) -> SessionSurface;
}

/// The tool fields of a new Lead thread's header: Node's `createSession` tool surface
/// (`resolveSessionToolSurface`: `tools`, `toolSpec`, `disallowedTools`) followed by
/// `seedToolSurface` (`applyDeferredToolSurface`: the deferred catalog and the callable names).
/// `thread/start` writes the returned header as the thread's first record. Fails when the
/// session's tools cannot be resolved (the skills of its folder cannot be read).
#[async_trait::async_trait]
pub trait NewThreadTools: Send + Sync + 'static {
    async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String>;

    /// [`seed`](Self::seed) for the desktop's control thread (`thread/start{kind:"control"}`), which
    /// Node runs as the separate `ensureControlSession` runtime: a thread that is seeded like any other
    /// unless its owner says otherwise.
    async fn seed_control(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
        self.seed(thread, header).await
    }

    /// The tool and prompt fields of a new agent-owned session's header (a delegated worker's): Node's `createSession`
    /// gives every session its tool surface and prompt identity, a worker's included (`resolveSessionToolSurface` with
    /// `ownerIsAgent`, `composeSessionSystem`'s `promptIdentity`). The session runs in its creator's MCP scope, the one
    /// its header names, so the seed opens none and nothing is abandoned with it. An owner with no surface to give
    /// returns the header as it is.
    async fn seed_agent(&self, _thread: &ThreadId, header: &Header) -> Result<Header, String> {
        Ok(header.clone())
    }

    /// [`seed`](Self::seed) for an imported conversation (`createImportedSession`): Node makes it with the manager's
    /// `createSession`, so it begins with its tool surface and prompt, from the importing runtime's Lead options less
    /// their `mcpScopeId` (`importedSessionOptions`). The seed opens no MCP scope (the header's stays null: the default
    /// scope's servers are read) and nothing is abandoned with it; the resume that opens the session gives it a scope.
    async fn seed_imported(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
        self.seed(thread, header).await
    }

    /// `thread` is about to be created, before its route is adopted: the config the session is created against is the one
    /// now (Node's `createSession` runs before the draft's `setRoute` saves the route, so the draft's change reaches the
    /// session as a change of settings at its first turn).
    fn creating(&self, _thread: &ThreadId) {}

    /// `thread` was seeded and then not created (`thread/start` failed in between): whatever the
    /// seed opened for it is released. Called once per such thread, never for a created one.
    fn abandon(&self, _thread: &ThreadId) {}

    /// `thread`'s slot left the directory (it unloaded, was closed or deleted, its actor ended, or its open failed): what
    /// this process remembered of its surface goes with it. A reload brings the surface to its key once more, as for a
    /// thread first seen here.
    fn unloaded(&self, _thread: &ThreadId) {}
}

/// A thread whose tools are being seeded, and whatever the seed opened for it. Dropped before
/// [`keep`](Self::keep) (the seed failed, the create was refused, the request was cancelled before the
/// thread existed, or the thread's first record failed), it abandons the thread. The thread's actor
/// owns it from the moment the thread is published, so a caller that goes away after that cannot
/// release the scope of a thread that is created; the actor keeps it once the first record is
/// durable, and from then on the thread's close or delete releases the scope.
pub(crate) struct SeededThread {
    tools: std::sync::Arc<dyn NewThreadTools>,
    id: ThreadId,
    created: bool,
}

impl SeededThread {
    pub(crate) fn new(tools: std::sync::Arc<dyn NewThreadTools>, id: ThreadId) -> Self {
        Self { tools, id, created: false }
    }

    /// The thread was created: its close or delete releases what the seed opened.
    pub(crate) fn keep(mut self) {
        self.created = true;
    }
}

impl Drop for SeededThread {
    fn drop(&mut self) {
        if !self.created {
            self.tools.abandon(&self.id);
        }
    }
}

/// The route a new Lead thread begins on. Node's session takes it from the runtime's route
/// (`rt.route`, `session-options.mjs`): the default the config resolves to (`resolveRoute(config, {})`,
/// `boot/config.mjs`), or the new task's draft pick, the task's own route (the Lead route only
/// while none is configured). The route is therefore settled before the
/// session's first record is composed, and the record then carries it.
///
/// `thread/start` adopts the route under the id the thread will have, composes the thread from it
/// ([`NewThreadTools`]), and seats it on the created thread's header. A thread's runtime also boots on
/// a route outside `thread/start` ([`boot`](Self::boot)): a session created on its creator's route,
/// and a stored thread resumed from its record.
#[async_trait::async_trait]
pub trait NewThreadRoute: Send + Sync + 'static {
    /// Makes `draft` (else the default route) the live route of `thread`, which does not exist yet.
    /// Answers the live route the thread then has (the record's create-only route keys are made
    /// from it, `new_route::create_keys`). Fails with the text of the refusal; the thread is then
    /// not created.
    async fn adopt(&self, thread: &ThreadId, draft: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String>;

    /// [`adopt`](Self::adopt) for the desktop's control session, which is created before any model is chosen
    /// (`ensureControlSession`; only a turn needs a model, `resolveMissingRouteModelForFirstTurn`): the live route is
    /// readied when it has a model and answered as it is when it has none.
    async fn adopt_control(&self, thread: &ThreadId) -> Result<serde_json::Map<String, Value>, String>;

    /// The created, still empty `thread` takes its live route onto its header.
    async fn seat(&self, thread: &ThreadId) -> Result<(), String>;

    /// The live route of `thread` becomes the route its header names, when it names a model: a session created on its
    /// creator's route (a task, a heartbeat run, a delegated worker, a home or room seat: Node boots its runtime with that route,
    /// `createRuntime({ provider, model, … })`) before it is composed, and a stored thread opened for use (a resume's
    /// `setRoute(resumedRoute)`). A route set on the thread in this process stands; an owner with no live route boots nothing.
    fn boot(&self, _thread: &ThreadId, _header: &Header) {}

    /// A thread opened for use takes the effort fields its booted route lacks (`resume`'s `routePreparation`, which Node's
    /// desktop runs after the resume answers): not awaited by the open.
    async fn prepare(&self, _thread: &ThreadId) {}
}

/// The new task's draft workflow and orchestration mode (`configureDraft`, session-host-lifecycle.ts:765-778): the host calls
/// `invokeSession(sessionId, 'setWorkflow', [workflowId])` and `invokeSession(sessionId, 'setOrchestrationMode', [mode])` with no
/// options, which are `thread/setWorkflow` and `thread/setOrchestrationMode` of the new thread as a client calls them.
#[async_trait::async_trait]
pub trait DraftSettings: Send + Sync + 'static {
    async fn set_workflow(&self, thread: &ThreadId, workflow_id: &str) -> Result<(), mixdog_core_api::CoreError>;
    async fn set_orchestration_mode(&self, thread: &ThreadId, mode: &str) -> Result<(), mixdog_core_api::CoreError>;
}

/// The folder task threads run in: Node's `SessionHost.taskWorkspace()` (`session-host.ts`), which creates
/// `<userData>/workspace/unclassified` when missing and answers it as `realpath` prints it. A `thread/start` of
/// `kind: task` without a project begins there, as Node's `resolveSessionWorkspace()` and the control session's
/// `ensureControlSession` (`session-host-transport.ts`) create their sessions with `cwd: await taskWorkspace()`.
#[async_trait::async_trait]
pub trait TaskWorkspace: Send + Sync + 'static {
    async fn path(&self) -> Result<String, String>;
}

/// The agent definitions already own that folder (`AgentDefinitions::task_workspace`, the port of `taskWorkspace()`).
#[async_trait::async_trait]
impl TaskWorkspace for mixdog_core_agents::agents::AgentDefinitions {
    async fn path(&self) -> Result<String, String> {
        self.task_workspace().await.map_err(|error| error.to_string())
    }
}

/// What a `thread/start` and a `thread/fork` of the desktop need of the project side, which the directory cannot build
/// itself (the workspace transitions need the directory). Bound late by the composition.
#[async_trait::async_trait]
pub trait NewThreadPlace: Send + Sync + 'static {
    /// Every registered Project's path (`listProjectsStrict`).
    async fn projects(&self) -> Result<Vec<String>, String>;
    /// `touchProject(path)` of `submitNewTask`: the Project becomes the most recently selected once the first prompt is accepted.
    async fn touch_project(&self, path: &str) -> Result<(), String>;
    /// `createNewTask`'s worktree step, before the first prompt (`session-host-lifecycle.ts:847-897`): the created
    /// `thread` enters the draft's `worktree` (`{branch?, create?, newWorktree?, confirmLarge?, fromDefault?}`) through the
    /// workspace service. `input` is the start's `initialInput` (its prompt titles the worktree, its submission id keys it). The
    /// answer holds a folder the task shares with others on its branch: the caller keeps it until the first turn runs.
    async fn enter_worktree(
        &self,
        thread: &ThreadId,
        worktree: &Value,
        input: Option<&Value>,
        cancel: &CancellationToken,
    ) -> Result<Option<Box<dyn Send>>, CoreError>;
}

/// `refreshEmptySessionToolPolicy()` (`tool-policy-refresh.mjs`): an empty, idle Lead thread's tool surface and prompt are
/// composed again from the settings as they stand now, after `invalidatePreSessionToolSurface()`. `true` is
/// `appliedToCurrentSession`; `false` is a thread with a turn in flight or a conversation (`admitsRefresh`), or one whose record
/// has no prompt identity (an older record: rebuilding would guess away custom instructions).
#[async_trait::async_trait]
pub trait EmptyToolSurface: Send + Sync + 'static {
    async fn refresh_empty(&self, thread: &ThreadId) -> Result<bool, String>;

    /// The same for a thread not stored yet, whose first record keeps the answer: `header` with its prompt and tools composed. It
    /// starts with a conversation, whose thinking is owed a rebind when they are not what `header` came with.
    async fn compose_unstored(&self, _thread: &ThreadId, header: mixdog_store::schema::record::Header) -> Result<mixdog_store::schema::record::Header, String> {
        Ok(header)
    }
}

/// What a room member's thread tells the room it sits in. Each call carries the room id and comes
/// after the thread's view carries the change.
pub trait RoomMemberEvents: Send + Sync + 'static {
    /// `noteMemberRows` (`agent-rooms.ts:424-433`): the handed-off questions the member holds
    /// moved (its approvals section's `handoffQuestions`), so the room is published again.
    fn questions_moved(&self, room_id: &str);
    /// The member's approval `approval_id` resolved: answered by a client on the room log (where
    /// a member's requests are shown, P §8.3) or anywhere else, or ended otherwise. The room stops
    /// showing it at once, as `scheduler.approve` does after its answer (`state.approval = null;
    /// deps.republish`, `agent-room-scheduler.ts:285-286`).
    fn approval_resolved(&self, room_id: &str, approval_id: &str);
    /// A Stop on the room's log (`agentRooms.stop`): `Some` (whether an exchange or a message on its way was stopped, and the
    /// durable member stops it owes); `None` when no room is hosted under `room_id`, which leaves the Stop to the thread.
    fn stop_room(&self, _room_id: &str) -> Option<mixdog_core_api::thread::RoomStopped> {
        None
    }
}

/// `_refreshResumedTools(session, sessionId, preset)` of `resumeSession` (`session-lifecycle.mjs:598-620`):
/// a stored thread opened for use takes the tool surface its stored fields resolve to now
/// (`toolSpec`, `tools`, the agent exposure). `None`: nothing to write, or the surface could not be
/// resolved (the stored one stays, the cause logged).
#[async_trait::async_trait]
pub trait ResumedTools: Send + Sync + 'static {
    async fn refreshed(&self, thread: &ThreadId, header: &Header) -> Option<mixdog_store::schema::record::HeaderChange>;
    /// Releases a scope minted by [`Self::refreshed`] that was not adopted into the thread's header.
    fn discard_scope(&self, _scope: &str) {}
}

/// What a worker's turn carries into its run (`TurnRequest` of the agent tool's flow): set only
/// for a turn a job owns or a follow-up it sends. The session itself calls
/// `hooks.on_terminal_result` with the run's final result (before the turn settles); the run
/// calls `hooks.on_tool_result` per tool result and `hooks.notify` for the worker's own tool
/// completions.
#[derive(Clone)]
pub struct AgentTurn {
    pub kind: mixdog_agent::agent_tool::flow::seams::TurnKind,
    pub hooks: mixdog_agent::agent_tool::flow::seams::TurnHooks,
    /// The job's admitted slot, handed back during provider requests (`RunConfig.slot`).
    pub slot: Option<Arc<dyn mixdog_agent::env::Yielder>>,
    /// `ask`'s `context` option.
    pub context: Option<Value>,
    /// The trusted text a routine's skill is selected from.
    pub skill_selection: Option<String>,
    /// The caller runs the turn's progress watchdog (an agent dispatch, Node's
    /// `startDispatchWatchdog` around `askSession`): the run arms none of its own.
    pub caller_watchdog: bool,
}

/// `session._providerPrefixGuardState`: the request the actor's last completed turn settled on, for the next turn's prefix guard.
/// One actor incarnation owns one and hands it to each of its runs; it goes with the actor however that ends, so a replacement
/// actor starts on no guard (a live session object held it in Node, and it was never stored).
#[derive(Default)]
pub struct PrefixGuardSlot(std::sync::Mutex<KeptPrefixGuard>);

/// The kept guard with the header's `transcriptEpoch` of the turn it was taken for: the epoch the session names after a rewrite
/// (or a route change) is Node's deletion of the state, so a guard kept under another lineage is gone.
#[derive(Default)]
struct KeptPrefixGuard {
    epoch: Option<String>,
    guard: Option<mixdog_agent::prefix_guard::Snapshot>,
}

impl PrefixGuardSlot {
    fn kept(&self) -> std::sync::MutexGuard<'_, KeptPrefixGuard> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The guard a turn on `header` starts with.
    pub fn for_header(&self, header: &Header) -> Option<mixdog_agent::prefix_guard::Snapshot> {
        let epoch = header.get("transcriptEpoch").and_then(Value::as_str).map(str::to_owned);
        let mut kept = self.kept();
        if kept.epoch != epoch {
            kept.guard = None;
            kept.epoch = epoch;
        }
        kept.guard.clone()
    }

    /// What a completed turn settled on (`None`: a failed or cancelled turn, whose transcript is rewritten). The lineage stays
    /// the one the turn started on ([`Self::for_header`]).
    pub fn keep(&self, guard: Option<mixdog_agent::prefix_guard::Snapshot>) {
        self.kept().guard = guard;
    }
}

/// A routine run no host marks as unattended: a fire run from its stored queue entry, which its host no longer waits on, the
/// turn a report of the run's work woke, or the runtime's retry of either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RestoredRoutine {
    pub kind: mixdog_services::bots::RoutineKind,
    /// The bot whose chat runs it; empty in any other thread.
    pub agent_id: String,
    pub name: String,
}

/// What the actor hands a new run.
pub struct RunStart {
    /// The actor incarnation's prefix guard.
    pub prefix_guard: Arc<PrefixGuardSlot>,
    /// The transcript-cache books of the session's store ([`super::SessionDeps::cache_tail`]).
    pub cache_tail: Arc<mixdog_ai::cache_tail::Books>,
    /// The conversation transcripts the turn appends its prompt and assistant texts to.
    pub transcripts: Option<Arc<super::transcript_writer::TranscriptFiles>>,
    /// `Some` for a worker's turn started by `agent_registry::SessionTurns`.
    pub agent_turn: Option<AgentTurn>,
    /// The session's user hooks: the run fires `UserPromptSubmit` after the prompt row and `Stop` after the final text.
    pub lifecycle: Arc<dyn super::lifecycle_hooks::LifecycleHooks>,
    /// A routine fire's trusted skill-selection text (`options.skillSelection`).
    pub skill_selection: Option<String>,
    /// `snapshotPendingGoalReminder`: the Goal's state the turn's tail block carries (after the
    /// deferred tool delta, before the todo start reminder); the actor acknowledges it when the
    /// turn is accepted.
    pub goal_reminder: Option<super::goal_reminder::GoalReminder>,
    /// Where the run records the prompt-settings notice it carried (`snapshotPendingPromptSettingsNotice`, read after
    /// the turn's settings were reconciled); the actor acknowledges it when the turn is accepted.
    pub notice: super::prompt_notice::CarriedNotice,
    /// No person is attached to the turn: a worker's turn, a routine fire (schedule, webhook,
    /// room) or an automatic Goal turn. The progress watchdog stops only such a turn.
    pub unattended: bool,
    /// The run marks itself as this routine's for its own length.
    pub restored_routine: Option<RestoredRoutine>,
    /// `pickDoneVerb(stats.turns)` for the turn (`beginTurn`): the one count of closed turns the session keeps.
    pub verb: &'static str,
    pub thread: ThreadId,
    pub turn: TurnId,
    pub input: TurnInput,
    /// The input row the actor committed for `input`: its item id and `item.body`.
    pub input_item: mixdog_core_api::ids::ItemId,
    pub input_body: Value,
    /// The session header as acked at turn start, with the pending route frozen at admission.
    pub header: Header,
    pub port: RunPort,
    /// The model context before the input row (today's `session.messages` at ask start).
    pub context: super::run::ModelContext,
    /// The session's current tool-policy surface: every `ToolPolicy::authorize` request of the
    /// run carries `borrow()` of it. Re-derived at turn start, on header changes and on
    /// `SessionHandle::refresh_surface`.
    pub surface: watch::Receiver<Arc<SessionSurface>>,
    /// The session cell's progress channel: the run publishes its markers into it
    /// (`run_host::progress::ProgressPublisher`); the worker views read the cell.
    pub progress: watch::Sender<mixdog_core_run::run_host::progress::RunProgress>,
    /// The session cell's working-messages channel: the run publishes the turn's messages
    /// before they are committed (`session.liveTurnMessages`); the route side reads the cell.
    pub turn_messages: watch::Sender<Arc<Vec<super::transcript::LiveRow>>>,
    /// Cancelled by `turn/interrupt` (RL §5.2): every await of the run selects on it.
    pub cancel: CancellationToken,
    /// The same cancellation with the reason it was aborted for (Node's abort texts): the
    /// run's `RunConfig.signal`.
    pub signal: mixdog_agent::cancel::Cancel,
    /// The turn's review: the run calls `start` once its workspace is final and installs
    /// [`super::turn_snapshot::ReviewGate`] so no tool executes before the baseline; the actor
    /// seals it at settle.
    pub review: super::turn_snapshot::TurnSnapshot,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RunOutcome {
    /// The run finished; the final result the loop produced (content, the report, how it ended,
    /// iterations, tool-call total, stop reason).
    Completed(Box<TurnResult>),
    Failed(TurnError),
    /// Stopped by its token.
    Interrupted,
}

/// A run the process died in: no terminal record ends it (recovery at open, `recoverTurnCheckpoint`).
pub struct CrashedRun {
    /// The model context as the log holds it (the run's rows included), oldest first.
    pub context: Vec<(mixdog_core_api::ids::ItemId, Value)>,
    /// The run's input row, when the opened state names it.
    pub input: Option<mixdog_core_api::ids::ItemId>,
    pub draft: super::turn_draft::RunDraft,
}

/// What a crashed run leaves (`replayCheckpoint`): a finished one (`sealed`, its answer committed) stays as it is;
/// otherwise its draft and the marker are finalized as `finalizeTurnInterruptionSnapshot(.., 'process-crash')` does.
#[derive(Default)]
pub struct CrashedRows {
    pub sealed: bool,
    /// The rows to commit, in order.
    pub rows: Vec<super::run::ItemCommit>,
    /// The model context to restart on (a silent compaction), when the finalization changed it.
    pub context: Option<Vec<(mixdog_core_api::ids::ItemId, Value)>>,
    /// The draft's last context reading, restored as `lastContextTokens`: absent, explicitly cleared, or measured.
    pub context_tokens: Option<Option<u64>>,
}

/// The run loop (RL §5.2): owned by the actor, reports only to it.
pub trait RunFactory: Send + Sync + 'static {
    fn start(&self, run: RunStart) -> Pin<Box<dyn Future<Output = RunOutcome> + Send>>;
    /// The rows the crashed `run` leaves; pure work on cpu-interactive.
    fn crashed(&self, run: CrashedRun) -> CrashedRows;
    /// `thread` was just created and nothing has run on it: a route known out of quota is left now for the route its first
    /// turn would take, so the thread is announced on that one. A host with no route to choose leaves it as created.
    fn created(&self, _thread: ThreadId) -> Pin<Box<dyn Future<Output = ()> + Send>> {
        Box::pin(std::future::ready(()))
    }
}

/// The thread feed of one actor instance (`feed.id = threadId`, a fresh epoch per load).
pub trait FeedFactory: Send + Sync + 'static {
    fn thread_feed(&self, id: FeedId, epoch: FeedEpoch, view: Arc<dyn FeedView>) -> Arc<dyn Feed>;
}
