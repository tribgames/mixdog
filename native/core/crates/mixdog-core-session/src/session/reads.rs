//! The thread reads: `thread/items/list`, `thread/items/read`, `thread/turns/list`,
//! `thread/attachment/list`, `thread/modelMessages/list` and `thread/finalAnswer/read`.
//!
//! One path for every thread, loaded or not: the directory answers each from the session's
//! stored history (`ThreadStore::history_rows` flushes the projector first, so a loaded
//! thread's acked rows are all there), as Node's `readSessionHistory` / `readSessionFinalAnswer`
//! read stored sessions without loading them. A loaded thread adds only what is live (is a
//! turn running, and which).
//!
//! The rules are Node's where Node has them, over the display row a history item stands for
//! ([`display_row`], Node's transcript row), compared against recorded Node output
//! (`fixtures/session-reads/golden.json`):
//! - the page around a row is `storedHistorySlice({cursor})` (`historyCursorSlice`, `budgetedEdge`);
//! - the final answer is `sessionFinalAnswer` (`session-final-answer.ts`);
//! - the attachment rows are `attachmentHistoryRows`;
//! - the model messages are `readModelMessages` (`session-ops.mjs`).
//!
//! What only the v2 protocol names (`thread/turns/list`, the no-anchor and opaque forms of
//! `thread/items/list`, the attachment and model-message cursors) is decided in
//! `decisions.md` (D-reads-*).

use mixdog_app_protocol::v2::thread::ItemsCursor;
use mixdog_app_protocol::v2::thread::SortDirection;
use mixdog_app_protocol::v2::thread::ThreadFinalAnswerReadParams;
use mixdog_app_protocol::v2::thread::ThreadItemsListParams;
use mixdog_app_protocol::v2::thread::ThreadItemsListResponse;
use mixdog_app_protocol::v2::thread::ThreadItemsReadParams;
use mixdog_app_protocol::v2::thread::ThreadItemsReadResponse;
use mixdog_app_protocol::v2::thread::ThreadModelMessagesListParams;
use mixdog_app_protocol::v2::thread::ThreadPageParams;
use mixdog_app_protocol::v2::thread::ThreadTurnsListParams;
use mixdog_app_protocol::v2::thread::ThreadTurnsListResponse;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::ids::TurnId;
use mixdog_core_base::support::on_lane_wait;
use mixdog_protocol::ItemStatus;
use mixdog_protocol::RoomRowKind;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::Turn;
use mixdog_protocol::TurnEndStatus;
use mixdog_protocol::TurnError;
use mixdog_protocol::TurnStatus;
use mixdog_rt::CancellationToken;
use mixdog_store::schema::record::TurnEndForm;
use serde::de::DeserializeOwned;
use serde_json::Value;
use serde_json::json;

use std::sync::Arc;

use super::SessionDeps;
use super::SessionLanes;
use super::ThreadStore;
use super::Transcript;
use super::directory::DirInner;
use super::read_trace::ReadCtl;
use super::read_trace::ReadTrace;
use super::read_trace::Stage;
use super::seams::PageAsk;
use super::seams::PageAt;
use super::seams::PageRead;
use super::seams::RecordPlace;
use super::seams::check_turn_read_cancel;
use super::seams::turn_read_cancelled;
use super::transcript::displayed_id;
use super::transcript::position_of_id;
use super::transcript::transcript_rows::texts_unshown;
use super::view::meta;

pub(super) const HISTORY_POSITION: &str = "historyPosition";
const HISTORY_CURSOR_PREFIX: &str = "h1:";

pub(super) fn mark_history_position(item: &mut ThreadItem, iid: &str, row: usize) {
    super::view::meta_mut(item).ext.insert(HISTORY_POSITION.into(), json!(format!("{HISTORY_CURSOR_PREFIX}{row}:{iid}")));
}

pub(super) fn history_cursor_iid(cursor: &str) -> Option<&str> {
    let (row, iid) = cursor.strip_prefix(HISTORY_CURSOR_PREFIX)?.split_once(':')?;
    row.parse::<usize>().ok().and_then(|_| (!iid.is_empty()).then_some(iid))
}

fn history_position(item: &ThreadItem) -> Option<&str> {
    meta(item).ext.get(HISTORY_POSITION)?.as_str()
}

fn exact_cursor(cursor: &Option<ItemsCursor>) -> bool {
    matches!(cursor, Some(ItemsCursor::Opaque(value)) if value.starts_with(HISTORY_CURSOR_PREFIX))
}

fn anchor_position<'a>(mut items: impl Iterator<Item = &'a ThreadItem> + Clone, anchor: &str, exact: bool) -> Option<usize> {
    if exact { items.position(|item| history_position(item) == Some(anchor)) } else { position_of_id(items, anchor) }
}

/// `PAGE_MIN_ROWS` (`store-transcript-projection.mjs`): a byte budget never cuts a page below
/// this many rows.
const MIN_ROWS: usize = 8;
/// `CURSOR_PAGE_MAX_ROWS`: the most rows one page carries.
const MAX_ROWS: usize = 512;
/// A turns page without a `limit` (the store's turn query pages by 50).
const TURNS_PAGE: usize = 50;
/// `Number.isSafeInteger`'s top.
const MAX_SAFE: u64 = (1 << 53) - 1;

/// Whether `method` is one of the reads this module answers.
pub(super) fn serves(method: &str) -> bool {
    matches!(
        method,
        "thread/items/list" | "thread/items/read" | "thread/turns/list" | "thread/attachment/list" | "thread/modelMessages/list" | "thread/finalAnswer/read"
    )
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

fn params<T: DeserializeOwned>(req: &CoreRequest, expected: &str) -> Result<T, CoreError> {
    serde_json::from_value(req.params.clone()).map_err(|_| invalid("params", expected))
}

/// A thread's whole stored history as the transcript shows it, oldest first
/// (`readSessionHistory`); the thread need not be loaded.
pub(super) async fn history_items(deps: &SessionDeps, id: &ThreadId) -> Result<Vec<ThreadItem>, CoreError> {
    Ok(history(deps, id).await?.rows.into_iter().map(|(item, _)| item).collect())
}

/// The stored history: each item with the byte length of its display row.
pub(super) struct History {
    pub rows: Vec<(ThreadItem, usize)>,
}

pub(super) async fn history(deps: &SessionDeps, id: &ThreadId) -> Result<History, CoreError> {
    // The whole history is its newest rows without a bound, marked as every page of it is.
    Ok(history_tail(&deps.store, &deps.transcript, deps.lanes, id, usize::MAX).await?.0)
}

fn merge_stored_update(row: &mut ThreadItem, update: &ThreadItem) {
    let provisional_started_at = match &*row {
        ThreadItem::ToolCall { id, run, .. } if id.as_str().starts_with("call:") => run.started_at,
        _ => None,
    };
    *row = super::seams::merge_update(row, update);
    if let (Some(started_at), ThreadItem::ToolCall { run, .. }) = (provisional_started_at, row) {
        run.started_at = Some(started_at);
    }
}

/// A result's text is stated on the run alone, as a stored card states it: every client reads the run's when there is no `output`.
fn state_result_once(row: &mut ThreadItem) {
    if let ThreadItem::ToolCall { output, run, .. } = row
        && let (Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::ToolOutput::Text(text))), Some(mixdog_protocol::MaybeBlob::Inline(result))) =
            (&*output, &run.result)
        && text == result
    {
        *output = None;
    }
}

fn canonical_ids_for(record: &mixdog_store::schema::record::ItemRecord, end: Option<TurnEndForm>, own: &[(ThreadItem, usize)]) -> Vec<ItemId> {
    if let mixdog_store::schema::blob::Slot::Inline(body) = &record.body
        && body.pointer("/meta/transcript/provisionalToolCalls").is_some()
    {
        let canonical = super::transcript::transcript_rows::canonical_row_ids_as(record, body, end);
        return own.iter().enumerate().map(|(i, (item, _))| canonical.get(i).cloned().unwrap_or_else(|| item.id().clone())).collect();
    }
    own.iter().map(|(item, _)| item.id().clone()).collect()
}

/// An item a stored record shows, as `thread/items/read` looks for it.
struct StoredItem {
    item: ThreadItem,
    /// Its pre-substitution canonical item id.
    stored_id: ItemId,
    /// The ordinal of its record; `None` in a store that numbers none.
    ordinal: Option<u64>,
}

/// Records read past an item's own for what follows it: a call's result, then the next record, in most.
const FOLLOWING_RECORDS: usize = 4;

/// The items of the record at `place` as the whole history shows them, with the history revision they were read at. The
/// dividers after its last item ride it, so the records after it are read up to the first that shows a row.
async fn record_items(deps: &SessionDeps, id: &ThreadId, place: &RecordPlace, ctl: &ReadCtl) -> Result<Option<(u64, Vec<StoredItem>)>, CoreError> {
    let mut following = FOLLOWING_RECORDS;
    loop {
        let Some(read) = stored_page(&deps.store, deps.lanes, id, &PageAt::At(place.clone()), following, false, ctl).await? else { return Ok(None) };
        if read.ordinals.first() != Some(&place.ordinal) {
            return Ok(Some((read.rev, Vec::new())));
        }
        let (rev, ordinal) = (read.rev, place.ordinal);
        let (transcript, job) = (deps.transcript.clone(), ctl.clone());
        let page = on_lane_wait(deps.lanes.cpu, &ctl.cancel, move |lane| {
            let _running = job.trace.job();
            job.trace.enter(Stage::Cpu);
            let (mut rows, mut ids, mut whole) = (Vec::new(), Vec::new(), read.reaches_end);
            for (at, record) in read.records.iter().enumerate() {
                job.check()?;
                let end = end_of(&read.decor, at);
                let own = transcript.rows_as(lane, record, end);
                if at == 0 {
                    ids = canonical_ids_for(record, end, &own);
                    whole |= own.is_empty();
                } else if !own.is_empty() {
                    whole = true;
                    break;
                }
                decorate(&mut rows, own, read.decor.get(at));
            }
            job.trace.enter(Stage::Queue);
            let items = rows.into_iter().zip(ids).map(|((item, _), stored_id)| StoredItem { item, stored_id, ordinal: Some(ordinal) });
            Ok::<_, CoreError>(whole.then(|| items.collect::<Vec<_>>()))
        });
        if let Some(items) = page.await?? {
            return Ok(Some((rev, items)));
        }
        following = following.saturating_mul(2);
    }
}

/// Every item of a store that indexes no rows.
async fn unindexed_items(deps: &SessionDeps, id: &ThreadId, ctl: &ReadCtl) -> Result<Vec<StoredItem>, CoreError> {
    let Some(read) = stored_page(&deps.store, deps.lanes, id, &PageAt::Newest, usize::MAX, false, ctl).await? else { return Ok(Vec::new()) };
    let transcript = deps.transcript.clone();
    on_lane_wait(deps.lanes.cpu, &ctl.cancel, move |lane| {
        let (mut rows, mut ids) = (Vec::new(), Vec::new());
        for (at, record) in read.records.iter().enumerate() {
            let end = end_of(&read.decor, at);
            let own = transcript.rows_as(lane, record, end);
            ids.extend(canonical_ids_for(record, end, &own));
            decorate(&mut rows, own, read.decor.get(at));
        }
        rows.into_iter().zip(ids).map(|((item, _), stored_id)| StoredItem { item, stored_id, ordinal: None }).collect()
    })
    .await
}

/// The ids a call named `shown` (`call:<id>`) may be stored under: a card's id can end in a part of its own after the call's.
fn call_ids(shown: &str) -> Vec<String> {
    let Some(call) = shown.strip_prefix("call:").filter(|call| !call.is_empty()) else { return Vec::new() };
    std::iter::once(call).chain(call.match_indices(':').filter(|(at, _)| *at > 0).map(|(at, _)| &call[..at])).map(str::to_owned).collect()
}

/// How `wanted` names the item shown as `shown`, the surest first: the id a client holds for it, its item id, the call it is, the
/// id its record gives it. Of the items it names one way, the oldest is meant.
fn named_as(shown: &ThreadItem, stored_id: Option<&ItemId>, wanted: &str) -> Option<u8> {
    let call = wanted.strip_prefix("call:");
    if displayed_id(shown) == wanted {
        Some(0)
    } else if shown.id().as_str() == wanted {
        Some(1)
    } else if call.is_some() && matches!(shown, ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == call) {
        Some(2)
    } else {
        stored_id.is_some_and(|id| id.as_str() == wanted).then_some(3)
    }
}

/// The item among those of several records that an id names, as they are read, oldest first.
#[derive(Default)]
struct NamedItem(Option<(u8, StoredItem)>);

impl NamedItem {
    /// Whether no item read later can be the one named.
    fn settled(&self) -> bool {
        self.0.as_ref().is_some_and(|(way, _)| *way == 0)
    }
}

fn in_turn(item: &ThreadItem, turn: Option<&TurnId>) -> bool {
    turn.is_none_or(|turn| meta(item).turn_id.as_ref().is_some_and(|of| of.as_str() == turn.as_str()))
}

/// One boundary record of a [`Window`]: its record id and (when the store numbers records) its ordinal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Edge {
    pub iid: String,
    pub ordinal: Option<u64>,
}

/// The rows of one stored page ([`ThreadStore::history_page`]), oldest first.
pub(super) struct Window {
    pub rev: u64,
    pub rows: Vec<(ThreadItem, usize)>,
    /// Each record that shows rows: its ordinal and its rows among `rows`, oldest first. Empty for a store that numbers
    /// no records.
    pub units: Vec<(u64, std::ops::Range<usize>)>,
    /// The rows of the record a cursor named: the last record of a page read back from it, the first of one read on from it.
    pub named_rows: std::ops::Range<usize>,
    /// No row is older than `rows`.
    pub reaches_start: bool,
    /// No row is newer than `rows`.
    pub reaches_end: bool,
    pub named: u64,
    /// The record id of each entry of `units`, in their order.
    pub iids: Vec<String>,
    /// The streamed texts the record of each entry of `units` took that it shows no row of ([`texts_unshown`]).
    pub texts: Vec<Vec<ItemId>>,
    /// The compaction boundaries of a page of occurrences, oldest first ([`PageRows::boundaries`](super::seams::PageRows)).
    pub boundaries: Vec<super::seams::PageBoundary>,
    /// The oldest and newest stored records in this window (including records that emitted no shown rows).
    pub oldest_edge: Option<Edge>,
    pub newest_edge: Option<Edge>,
    /// Row ranges in `rows` emitted by the oldest and newest stored records.
    pub first_rows: std::ops::Range<usize>,
    pub last_rows: std::ops::Range<usize>,
    /// Serialized dividers from leading zero-row records before the first shown row in `rows`.
    pub leading_dividers: Vec<Value>,
    /// Serialized dividers contributed by `RowDecor` on the oldest record (when it emitted shown rows) and any
    /// immediately following zero-row records: excludes any `dividersAfter` already stored on that record itself so
    /// ascending joins never duplicate stored metadata.
    pub boundary_dividers: Vec<Value>,
    /// Exact snapshot watermark the store served this window from (`PageRows::watermark`); `None` when a write or
    /// projection overlapped the read or the store cannot prove snapshot identity, so this window is never joined
    /// incrementally.
    pub watermark: Option<super::seams::PageWatermark>,
}

impl Window {
    /// Prepends an adjacent older window whose newest record matches `self.oldest_edge`, dropping that duplicate
    /// boundary record from `older` and carrying any leading dividers onto the preceding shown row.
    fn prepend_older(&mut self, mut older: Window) {
        older.rows.truncate(older.last_rows.start);
        let added = older.rows.len();
        if let Some((host, _)) = older.rows.last_mut() {
            attach_dividers(host, std::mem::take(&mut self.leading_dividers));
            self.leading_dividers = older.leading_dividers;
        } else {
            older.leading_dividers.extend(std::mem::take(&mut self.leading_dividers));
            self.leading_dividers = older.leading_dividers;
        }
        older.rows.append(&mut self.rows);
        self.rows = older.rows;
        self.named_rows = (self.named_rows.start + added)..(self.named_rows.end + added);
        self.reaches_start = older.reaches_start;
        self.oldest_edge = older.oldest_edge;
    }

    /// Appends an adjacent newer window whose oldest record matches `self.newest_edge`, transferring only the
    /// dividers contributed by `newer` past that boundary record onto `self`'s last shown row before dropping the
    /// duplicate boundary rows.
    fn append_newer(&mut self, mut newer: Window) {
        let drop_prefix = newer.first_rows.end;
        let carried = if drop_prefix > 0 { newer.boundary_dividers } else { newer.leading_dividers };
        if let Some((host, _)) = self.rows.last_mut() {
            attach_dividers(host, carried);
        } else {
            self.leading_dividers.extend(carried);
        }
        self.rows.extend(newer.rows.drain(drop_prefix..));
        self.reaches_end = newer.reaches_end;
        self.newest_edge = newer.newest_edge;
    }
}

/// [`ThreadStore::history_page`] with its records shown as rows; `None` when the store cannot place the page. The wait for
/// the index and for a rewrite is made here, off the lanes: a job that would have waited gives its worker back and is
/// asked again. Each job ends once `ctl` is cancelled.
pub(super) async fn page(
    store: &Arc<dyn ThreadStore>,
    transcript: &Arc<dyn Transcript>,
    lanes: SessionLanes,
    id: &ThreadId,
    at: PageAt,
    records: usize,
    ctl: &ReadCtl,
) -> Result<Option<Window>, CoreError> {
    page_shown(store, transcript, lanes, id, at, records, false, ctl).await
}

/// The position of the record `iid`: the one position its occurrence has, whichever of its rows a reader holds.
pub(super) fn record_position(iid: &str) -> String {
    format!("{HISTORY_CURSOR_PREFIX}0:{iid}")
}

struct SharedItems<'a>(&'a [Arc<ThreadItem>]);

impl serde::Serialize for SharedItems<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Arc::as_ref))
    }
}

/// Borrowed wire view of [`mixdog_app_protocol::v2::thread::TranscriptUnit`]: serializes byte-for-byte identically
/// without cloning retained [`ThreadItem`] payloads.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WireTranscriptUnit<'a> {
    position: &'a str,
    items: SharedItems<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ordinal: Option<u64>,
    #[serde(skip_serializing_if = "<[ItemId]>::is_empty")]
    texts: &'a [ItemId],
}

/// One stored record as the positioned projection holds it: its rows as a page shows them (the archived mark and the
/// dividers that follow it among them), with the results of its calls that later records store.
#[derive(Clone, Debug)]
pub(crate) struct StoredUnit {
    pub ordinal: u64,
    pub position: Arc<str>,
    pub items: Vec<Arc<ThreadItem>>,
    /// The streamed texts the record took that `items` shows no row of ([`texts_unshown`]).
    pub texts: Vec<ItemId>,
    /// The unit's encoded length.
    pub bytes: usize,
}

impl StoredUnit {
    pub(crate) fn new(ordinal: u64, position: impl Into<Arc<str>>, items: Vec<Arc<ThreadItem>>) -> Self {
        let mut unit = Self::unmeasured(ordinal, position, items);
        unit.measure();
        unit
    }

    pub(crate) fn from_items(ordinal: u64, position: impl Into<Arc<str>>, items: Vec<ThreadItem>) -> Self {
        Self::new(ordinal, position, items.into_iter().map(Arc::new).collect())
    }

    pub(crate) fn unmeasured(ordinal: u64, position: impl Into<Arc<str>>, items: Vec<Arc<ThreadItem>>) -> Self {
        Self { ordinal, position: position.into(), items, texts: Vec::new(), bytes: 0 }
    }

    /// The unit of a record that took `texts` and shows no row of them.
    pub(crate) fn taking(mut self, texts: Vec<ItemId>) -> Self {
        if !texts.is_empty() {
            self.texts = texts;
            self.measure();
        }
        self
    }

    pub(crate) fn wire(&self) -> WireTranscriptUnit<'_> {
        WireTranscriptUnit { position: &self.position, items: SharedItems(&self.items), ordinal: Some(self.ordinal), texts: &self.texts }
    }

    pub(crate) fn to_transcript_unit(&self) -> mixdog_app_protocol::v2::thread::TranscriptUnit {
        mixdog_app_protocol::v2::thread::TranscriptUnit {
            position: self.position.to_string(),
            items: self.items.iter().map(|item| (**item).clone()).collect(),
            ordinal: Some(self.ordinal),
            texts: self.texts.clone(),
        }
    }

    pub(crate) fn into_transcript_unit(self) -> mixdog_app_protocol::v2::thread::TranscriptUnit {
        mixdog_app_protocol::v2::thread::TranscriptUnit {
            position: self.position.to_string(),
            items: self.items.into_iter().map(Arc::unwrap_or_clone).collect(),
            ordinal: Some(self.ordinal),
            texts: self.texts,
        }
    }

    pub(crate) fn encoded_bytes(&self) -> usize {
        json_bytes(&self.wire())
    }

    pub(crate) fn measure(&mut self) {
        self.bytes = self.encoded_bytes();
    }
}

/// The records of one stored page as units, oldest first.
pub(super) struct Units {
    pub rev: u64,
    pub units: Vec<StoredUnit>,
    pub reaches_start: bool,
    pub reaches_end: bool,
}

struct ByteCounter(usize);

impl std::io::Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Exact UTF-8 JSON byte length of `value` without allocating a serialized buffer.
pub(crate) fn json_bytes<T: serde::Serialize>(value: &T) -> usize {
    let mut counter = ByteCounter(0);
    serde_json::to_writer(&mut counter, value).map_or(0, |()| counter.0)
}

/// The unit of one compaction boundary.
fn boundary_unit(boundary: &super::seams::PageBoundary) -> StoredUnit {
    let items = super::transcript::boundary_items(&boundary.cid, boundary.at, &boundary.model_switches);
    let position = record_position(items[0].id().as_str());
    StoredUnit::from_items(boundary.ordinal, position, items)
}

/// The one projector from a stored page to units: the one producer of what a positioned subscription holds of the
/// transcript, in a snapshot, in a range it asked for and when a record changes. Each occurrence is a unit with a
/// position of its own and its ordinal: the records that show rows, and each compaction that lists a divider as a unit
/// at the compaction's record (its divider, then the model switches on its replacement). A divider rides no row here,
/// and its position is a cursor like any other: `at` may name it, to read back from or on from, wherever it stands
/// (first, last, directly after another). `records` counts occurrences. A call a row of the page opened takes its
/// result from the record that stores it, in the page or however far after it ([`ThreadStore::call_results`]).
pub(super) async fn transcript_units(
    store: &Arc<dyn ThreadStore>,
    transcript: &Arc<dyn Transcript>,
    lanes: SessionLanes,
    id: &ThreadId,
    at: PageAt,
    records: usize,
    ctl: &ReadCtl,
) -> Result<Option<Units>, CoreError> {
    let Some(mut read) = page_shown(store, transcript, lanes, id, at, records, true, ctl).await? else { return Ok(None) };
    // The calls the page shows without a result, each with the ordinal of the record that shows it.
    let open: Vec<(u64, String)> = read
        .units
        .iter()
        .flat_map(|(ordinal, rows)| {
            read.rows[rows.clone()].iter().filter_map(move |(item, _)| match item {
                ThreadItem::ToolCall { run, .. } if run.result.is_none() => run.call_id.clone().map(|call| (*ordinal, call)),
                _ => None,
            })
        })
        .collect();
    // A page that reaches the newest record holds every record after its calls already.
    if !read.reaches_end && !open.is_empty() {
        for update in &call_updates(store, transcript, lanes, id, read.rev, open, ctl).await?.unwrap_or_default() {
            fold_update(&mut read.rows, update);
        }
    }
    let job = ctl.clone();
    let sized = on_lane_wait(lanes.cpu, &ctl.cancel, move |_lane| {
        let mut units = Vec::with_capacity(read.units.len() + read.boundaries.len());
        // Records and boundaries are one order by ordinal: a boundary stands where its compaction's record does.
        let mut boundaries = read.boundaries.iter().peekable();
        let mut row_slots: Vec<Option<ThreadItem>> = read.rows.into_iter().map(|(item, _)| Some(item)).collect();
        for (((ordinal, rows), iid), texts) in read.units.iter().zip(&read.iids).zip(read.texts) {
            job.check()?;
            while let Some(boundary) = boundaries.next_if(|boundary| boundary.ordinal < *ordinal) {
                units.push(boundary_unit(boundary));
            }
            let items: Vec<Arc<ThreadItem>> = rows.clone().filter_map(|idx| row_slots[idx].take().map(Arc::new)).collect();
            units.push(StoredUnit::new(*ordinal, record_position(iid), items).taking(texts));
        }
        units.extend(boundaries.map(boundary_unit));
        Ok::<_, CoreError>(Units { rev: read.rev, units, reaches_start: read.reaches_start, reaches_end: read.reaches_end })
    });
    Ok(Some(sized.await??))
}

/// What the results of the calls `open` ([`ThreadStore::call_results`]) add to the rows read at history revision `rev`; `None`
/// when the history is at another.
async fn call_updates(
    store: &Arc<dyn ThreadStore>,
    transcript: &Arc<dyn Transcript>,
    lanes: SessionLanes,
    id: &ThreadId,
    rev: u64,
    open: Vec<(u64, String)>,
    ctl: &ReadCtl,
) -> Result<Option<Vec<ThreadItem>>, CoreError> {
    store.unheld(id).await;
    let (reading, thread) = (store.clone(), id.clone());
    let (at, records) = on_lane_wait(lanes.io, &ctl.cancel, move |lane| reading.call_results(lane, &thread, &open)).await??;
    // Records of another history revision answer nothing of this one's rows.
    if at != rev {
        return Ok(None);
    }
    let (transcript, job) = (transcript.clone(), ctl.clone());
    on_lane_wait(lanes.cpu, &ctl.cancel, move |lane| {
        let mut updates = Vec::new();
        for record in &records {
            job.check()?;
            updates.extend(updates_of(transcript.items(lane, record)));
        }
        Ok(Some(updates))
    })
    .await?
}

/// The updates among the items a record shows: facts for rows an earlier record showed.
fn updates_of(shown: Vec<super::seams::Shown>) -> impl Iterator<Item = ThreadItem> {
    shown.into_iter().filter_map(|shown| match shown {
        super::seams::Shown::Update(update) => Some(update),
        super::seams::Shown::Item(_) => None,
    })
}

/// `update` merged into the row of `rows` it is for, when one is there.
fn fold_update(rows: &mut [(ThreadItem, usize)], update: &ThreadItem) {
    if let Some((row, _)) = rows.iter_mut().find(|(row, _)| super::seams::updates(row, update)) {
        merge_stored_update(row, update);
    }
}

/// The stored records of the page at `at`, or of its occurrences, or `None` when the store cannot place it. The wait for
/// the index and for a rewrite is made off the lanes: a job that would have waited gives its worker back and is asked
/// again.
async fn stored_page(
    store: &Arc<dyn ThreadStore>,
    lanes: SessionLanes,
    id: &ThreadId,
    at: &PageAt,
    records: usize,
    occurrences: bool,
    ctl: &ReadCtl,
) -> Result<Option<super::seams::PageRows>, CoreError> {
    // A wait off the lanes ends with the request too.
    let waited = |wait: futures::future::BoxFuture<'static, Result<(), CoreError>>| async move {
        tokio::select! {
            biased;
            () = ctl.cancel.cancelled() => ctl.check(),
            waited = wait => waited,
        }
    };
    loop {
        ctl.trace.enter(Stage::Wait);
        ctl.trace.waiting(waited(store.page_ready(id))).await?;
        ctl.trace.enter(Stage::Queue);
        let (reading, thread, job, ask) = (store.clone(), id.clone(), ctl.clone(), PageAsk { at: at.clone(), records });
        let read = on_lane_wait(lanes.io, &ctl.cancel, move |lane| {
            let _running = job.trace.job();
            job.trace.enter(Stage::Io);
            let read = if occurrences { reading.unit_page(lane, &thread, &ask, &job) } else { reading.history_page(lane, &thread, &ask, &job) };
            job.trace.enter(Stage::Queue);
            read
        })
        .await??;
        match read {
            PageRead::Rows(read) => return Ok(Some(read)),
            PageRead::Unplaced => return Ok(None),
            PageRead::Held(by) => {
                ctl.trace.held();
                ctl.trace.enter(Stage::Wait);
                ctl.trace.waiting(waited(store.page_held(&by))).await?;
            }
        }
    }
}

/// [`stored_page`] with its records shown as rows; on a page of `occurrences`, each row carries the updates its own
/// record stores.
#[allow(clippy::too_many_arguments)]
async fn page_shown(
    store: &Arc<dyn ThreadStore>,
    transcript: &Arc<dyn Transcript>,
    lanes: SessionLanes,
    id: &ThreadId,
    at: PageAt,
    records: usize,
    occurrences: bool,
    ctl: &ReadCtl,
) -> Result<Option<Window>, CoreError> {
    ctl.trace.fetch(records);
    let Some(read) = stored_page(store, lanes, id, &at, records, occurrences, ctl).await? else { return Ok(None) };
    let (transcript, job) = (transcript.clone(), ctl.clone());
    let back = matches!(at, PageAt::Before(_));
    let named = matches!(at, PageAt::Before(_) | PageAt::After(_));
    let shown = on_lane_wait(lanes.cpu, &ctl.cancel, move |lane| {
        let _running = job.trace.job();
        job.trace.enter(Stage::Cpu);
        let mut rows: Vec<(ThreadItem, usize)> = Vec::new();
        let mut units = Vec::new();
        let mut iids = Vec::new();
        let mut texts = Vec::new();
        let mut named_rows = 0..0;
        let mut first_rows = 0..0;
        let mut last_rows = 0..0;
        let mut leading_dividers = Vec::new();
        let mut boundary_dividers = Vec::new();
        let last = read.records.len().saturating_sub(1);
        let edge = |at: usize| {
            read.records
                .get(at)
                .filter(|record| !record.iid.as_str().is_empty())
                .map(|record| Edge { iid: record.iid.as_str().to_owned(), ordinal: read.ordinals.get(at).copied() })
        };
        let oldest_edge = edge(0);
        let newest_edge = (!read.records.is_empty()).then(|| edge(last)).flatten();
        for (at, record) in read.records.iter().enumerate() {
            job.check()?;
            let from = rows.len();
            let decor = read.decor.get(at);
            decorate(&mut rows, transcript.rows_as(lane, record, end_of(&read.decor, at)), decor);
            if at == 0 {
                first_rows = from..rows.len();
            }
            if at == last {
                last_rows = from..rows.len();
            }
            if let Some(decor) = decor.filter(|d| !d.dividers_after.is_empty()) {
                if rows.is_empty() && !(back && at == last) {
                    append_divider_values(&mut leading_dividers, &decor.dividers_after);
                } else if !first_rows.is_empty() && rows.len() == first_rows.end {
                    append_divider_values(&mut boundary_dividers, &decor.dividers_after);
                }
            }
            if let Some(ordinal) = read.ordinals.get(at).filter(|_| rows.len() > from) {
                units.push((*ordinal, from..rows.len()));
                iids.push(record.iid.as_str().to_owned());
                texts.push(texts_unshown(record, rows[from..].iter().map(|(item, _)| item)));
            }
            if named && at == if back { last } else { 0 } {
                named_rows = from..rows.len();
            }
            if occurrences {
                for update in updates_of(transcript.items(lane, record)) {
                    fold_update(&mut rows, &update);
                }
            }
        }
        job.trace.enter(Stage::Queue);
        let (reaches_start, reaches_end) = (read.reaches_start, read.reaches_end);
        let boundaries = read.boundaries;
        let watermark = read.watermark;
        Ok::<_, CoreError>(Window {
            rev: read.rev,
            rows,
            units,
            named_rows,
            reaches_start,
            reaches_end,
            named: read.named,
            iids,
            texts,
            boundaries,
            oldest_edge,
            newest_edge,
            first_rows,
            last_rows,
            leading_dividers,
            boundary_dividers,
            watermark,
        })
    });
    Ok(Some(shown.await??))
}

/// The `ext` member a row carries the compaction dividers shown after it under: the items of each divider (its row, then
/// its model-switch rows), as the restored window shows them between its rows. A page's rows are the records' own, so a
/// divider is no row of a page (a cursor names a stored row) and rides the row it follows.
pub(super) const DIVIDERS_AFTER: &str = "dividersAfter";

fn append_divider_values(out: &mut Vec<Value>, dividers: &[super::seams::WindowDivider]) {
    for divider in dividers {
        let items = std::iter::once(super::transcript::divider_item(&divider.cid, divider.at))
            .chain(super::transcript::divider_model_switches(&divider.cid, &divider.model_switches));
        out.extend(items.map(|item| serde_json::to_value(item).expect("thread items serialize")));
    }
}

fn attach_dividers(host: &mut ThreadItem, dividers: Vec<Value>) {
    if dividers.is_empty() {
        return;
    }
    let ext = &mut super::view::meta_mut(host).ext;
    let mut after = match ext.shift_remove(DIVIDERS_AFTER) {
        Some(Value::Array(after)) => after,
        _ => Vec::new(),
    };
    after.extend(dividers);
    ext.insert(DIVIDERS_AFTER.into(), Value::Array(after));
}

/// A record's `rows` added to the rows `shown` before it, with what its page shows beyond them: `archived` on each row a
/// compaction took out of the context, and the dividers that follow the record after the newest row shown up to it: its
/// own last row, or the row before it when the record shows none (a call's result is shown on its call's card).
pub(super) fn decorate(shown: &mut Vec<(ThreadItem, usize)>, mut rows: Vec<(ThreadItem, usize)>, decor: Option<&super::seams::RowDecor>) {
    let Some(decor) = decor else {
        shown.extend(rows);
        return;
    };
    if decor.archived {
        for (item, _) in &mut rows {
            super::view::meta_mut(item).ext.insert("archived".into(), Value::Bool(true));
        }
    }
    shown.extend(rows);
    let Some((host, _)) = shown.last_mut().filter(|_| !decor.dividers_after.is_empty()) else { return };
    let mut dividers = Vec::new();
    append_divider_values(&mut dividers, &decor.dividers_after);
    attach_dividers(host, dividers);
}

/// [`decorate`] over the records of a page, oldest first: each record's `rows` are asked for with where its turn stores
/// its end ([`RowDecor::end`](super::seams::RowDecor)).
fn decorated_rows<'a>(
    records: impl IntoIterator<Item = &'a mixdog_store::schema::record::ItemRecord>,
    decor: &[super::seams::RowDecor],
    rows: impl Fn(&mixdog_store::schema::record::ItemRecord, Option<TurnEndForm>) -> Vec<(ThreadItem, usize)>,
) -> Vec<(ThreadItem, usize)> {
    let mut shown = Vec::new();
    for (at, record) in records.into_iter().enumerate() {
        decorate(&mut shown, rows(record, end_of(decor, at)), decor.get(at));
    }
    shown
}

/// Where the turn of record `at` of a page stores its end, as its `decor` says; on the message it ended on for a store
/// that marks none.
fn end_of(decor: &[super::seams::RowDecor], at: usize) -> Option<TurnEndForm> {
    decor.get(at).and_then(|decor| decor.end)
}

/// [`history`] of the newest `rows` stored rows only, and whether that is all of it.
pub(super) async fn history_tail(
    store: &Arc<dyn ThreadStore>,
    transcript: &Arc<dyn Transcript>,
    lanes: SessionLanes,
    id: &ThreadId,
    rows: usize,
) -> Result<(History, bool), CoreError> {
    let token = CancellationToken::new();
    store.unheld(id).await;
    let (store, thread) = (store.clone(), id.clone());
    let (_, records, decor, complete) = on_lane_wait(lanes.io, &token, move |lane| store.history_tail_decor(lane, &thread, rows)).await??;
    let transcript = transcript.clone();
    let rows = on_lane_wait(lanes.cpu, &token, move |lane| decorated_rows(&records, &decor, |record, end| transcript.rows_as(lane, record, end))).await?;
    Ok((History { rows }, complete))
}

/// `thread/items/list`: the page around the cursor's row. The cursor names a row by its id, so a
/// row a rewind or a clear removed answers `cursorInvalidated` (protocol §5.5, retracting
/// D-reads-1's `itemNotFound`): the client restarts from its snapshot. The page's byte budget
/// counts `rows`' display-row lengths, as Node's `budgetedEdge` counts the transcript rows.
///
/// `rows` are the newest rows of the history, or all of it when `complete`. The page is one only the newest rows can decide
/// (no cursor, and an older page that ends before the rows run out), or `None`: more rows are needed.
pub(super) fn items_window(
    id: &ThreadId,
    rev: u64,
    rows: &[(ThreadItem, usize)],
    complete: bool,
    p: &ThreadItemsListParams,
) -> Result<Option<Reply>, CoreError> {
    items_window_in(id, rev, rows, Reach { start: complete, end: true, anchored: false }, p)
}

/// How far the rows a page is decided from reach.
#[derive(Clone, Copy)]
struct Reach {
    /// No row of the history is older than the first.
    start: bool,
    /// None is newer than the last.
    end: bool,
    /// The cursor's own record is among them (the last when the rows run back from it, the first when they run on).
    anchored: bool,
}

/// The validated row limit, byte budget and anchor row id of a `thread/items/list` request.
fn window_request(p: &ThreadItemsListParams) -> Result<(usize, Option<u64>, Option<&str>), CoreError> {
    let limit = match p.limit {
        None => MAX_ROWS,
        Some(n) if (1..=MAX_ROWS as u32).contains(&n) => n as usize,
        Some(_) => return Err(invalid("limit", "an integer from 1 to 512")),
    };
    let budget = match p.byte_budget {
        None => None,
        Some(b) if (1..=MAX_SAFE).contains(&b) => Some(b),
        Some(_) => return Err(invalid("byteBudget", "a positive safe integer")),
    };
    let anchor = match &p.cursor {
        None => None,
        Some(ItemsCursor::Opaque(item)) => Some(item.as_str()),
        Some(ItemsCursor::Item { kind, item_id }) if kind == "item" => Some(item_id.as_str()),
        Some(ItemsCursor::Item { .. }) => return Err(invalid("cursor.type", "item")),
    };
    Ok((limit, budget, anchor))
}

/// [`items_window`] over rows that reach as far as `reach` says: the page, or `None` when it runs to an end of the rows
/// that is not an end of the history (more rows are needed that way).
fn items_window_in(id: &ThreadId, rev: u64, rows: &[(ThreadItem, usize)], reach: Reach, p: &ThreadItemsListParams) -> Result<Option<Reply>, CoreError> {
    let complete = reach.start && reach.end;
    let (limit, budget, anchor) = window_request(p)?;
    let turn: Vec<&(ThreadItem, usize)> = rows
        .iter()
        .filter(|(item, _)| p.turn_id.as_ref().is_none_or(|turn| meta(item).turn_id.as_ref().is_some_and(|t| t.as_str() == turn.as_str())))
        .collect();
    let at = match anchor {
        None => None,
        // A legacy cursor can match an older display alias; an exact cursor outside the tail also needs an indexed or full read.
        Some(_) if !complete && !reach.anchored => return Ok(None),
        Some(item) => match anchor_position(turn.iter().map(|(row, _)| row), item, exact_cursor(&p.cursor)) {
            Some(at) => Some(at),
            None => return Err(CoreError::CursorInvalidated { thread_id: id.clone(), history_rev: rev }),
        },
    };
    let older = !matches!(p.sort_direction, Some(SortDirection::Asc));
    // Without a cursor the page starts at an end of the history: the newest page at its newest row, the oldest at its oldest.
    if anchor.is_none() && !(if older { reach.end } else { reach.start }) {
        return Ok(None);
    }
    let sizes: Vec<usize> = turn.iter().map(|(_, bytes)| *bytes).collect();
    let page = page_of(&sizes, at, older, limit, budget).expect("the anchor is a position of the rows");
    if if older { !reach.start && page.start == 0 } else { !reach.end && page.end == sizes.len() } {
        return Ok(None);
    }
    let data: Vec<ThreadItem> = turn[page.start..page.end].iter().map(|(item, _)| item.clone()).collect();
    let edge =
        |row: Option<&ThreadItem>, wanted: bool| row.filter(|_| wanted).map(|item| history_position(item).unwrap_or_else(|| item.id().as_str()).to_owned());
    // The cursor onward in the page's own direction, and the one back.
    let (next, back) = if older {
        (edge(data.first(), page.has_older), edge(data.last(), page.has_newer))
    } else {
        (edge(data.last(), page.has_newer), edge(data.first(), page.has_older))
    };
    let response = ThreadItemsListResponse { data, has_older: page.has_older, has_newer: page.has_newer, next_cursor: next, backwards_cursor: back };
    Ok(Some(Reply::Value(serde_json::to_value(response).expect("protocol types serialize"))))
}

/// What a `thread/items/list` asked for, for its trace: the page's direction, the form of its cursor and its bounds.
fn asked(p: &ThreadItemsListParams) -> String {
    let direction = if matches!(p.sort_direction, Some(SortDirection::Asc)) { "newer" } else { "older" };
    let cursor = match &p.cursor {
        None => "none",
        Some(ItemsCursor::Opaque(value)) if value.starts_with(HISTORY_CURSOR_PREFIX) => "position",
        Some(ItemsCursor::Opaque(_)) => "id",
        Some(ItemsCursor::Item { .. }) => "item",
    };
    let number = |n: Option<u64>| n.map_or_else(|| "-".to_owned(), |n| n.to_string());
    format!("direction={direction} cursor={cursor} limit={} budget={} turn={}", number(p.limit.map(u64::from)), number(p.byte_budget), p.turn_id.is_some())
}

/// Rows read at first for a page; each short read asks for twice as many, so a page deep in the history costs
/// at most twice the rows before it and a page at the end only these.
const FIRST_TAIL_ROWS: usize = 128;

fn anchor_valid(w: &Window, anchor: &str, exact: bool) -> bool {
    let Some(at) = anchor_position(w.rows.iter().map(|(item, _)| item), anchor, exact).filter(|at| w.named_rows.contains(at)) else {
        return false;
    };
    !(w.named > 1 && (exact || displayed_id(&w.rows[at].0) != anchor))
}

#[allow(clippy::large_enum_variant, reason = "a short-lived step of one page walk")]
enum WalkStep {
    Window(Window),
    Unplaced,
}

/// Incremental fetch walk for `thread/items/list`: keeps fetched rows and continues from the boundary record in the
/// walk's direction (`PageAt::Before` when `older`, `PageAt::After` otherwise), falling back to doubling from `start`
/// only when a store cannot place the continuation anchor or its boundary record is ambiguous.
struct PageWalk {
    start: PageAt,
    older: bool,
    first: usize,
    step: usize,
    total: usize,
    can_continue: bool,
    held: Option<Window>,
}

impl PageWalk {
    fn new(start: PageAt, older: bool, first: usize, can_continue: bool) -> Self {
        Self { start, older, first, step: first, total: first, can_continue, held: None }
    }

    async fn next<F, Fut>(&mut self, fetch: &mut F) -> Result<WalkStep, CoreError>
    where
        F: FnMut(PageAt, usize) -> Fut,
        Fut: std::future::Future<Output = Result<Option<Window>, CoreError>>,
    {
        loop {
            let next_at = match (&self.held, self.can_continue, self.older) {
                (Some(held), true, true) if held.watermark.is_some() => held.oldest_edge.as_ref().map(|e| PageAt::Before(record_position(&e.iid))),
                (Some(held), true, false) if held.watermark.is_some() => held.newest_edge.as_ref().map(|e| PageAt::After(record_position(&e.iid))),
                _ => None,
            };
            let (at, ask, continuing) = match next_at {
                Some(at) => (at, self.step, true),
                None => {
                    self.held = None;
                    (self.start.clone(), self.total, false)
                }
            };
            let Some(w) = fetch(at, ask).await? else {
                if continuing {
                    self.can_continue = false;
                    self.held = None;
                    continue;
                }
                return Ok(WalkStep::Unplaced);
            };
            let w = if continuing {
                let mut held = self.held.take().expect("continuing holds a window");
                if w.rev != held.rev || w.watermark != held.watermark {
                    // `total` keeps growing across restarts, so writes landing between every pair of chunks still end.
                    self.step = self.first;
                    continue;
                }
                let aligned = w.named == 1
                    && if self.older {
                        w.newest_edge.is_some() && w.newest_edge == held.oldest_edge
                    } else {
                        w.oldest_edge.is_some() && w.oldest_edge == held.newest_edge
                    };
                if !aligned {
                    self.can_continue = false;
                    continue;
                }
                if self.older {
                    held.prepend_older(w);
                } else {
                    held.append_newer(w);
                }
                held
            } else {
                w
            };
            if continuing {
                self.step = self.step.saturating_mul(2);
            }
            self.total = self.total.saturating_mul(2);
            return Ok(WalkStep::Window(w));
        }
    }

    fn keep(&mut self, w: Window) {
        self.held = Some(w);
    }
}

/// `thread/items/list` from the stored rows its page shows: `fetch(at, n)` answers `n` stored records at a place of the
/// history ([`page`]), or `None` when the store cannot place them.
///
/// A page beside a cursor is read from the cursor's record, back for an older page and on for a newer one; the oldest page
/// from the oldest record; the newest from the newest. Only a cursor the store cannot place, one its rows do not settle,
/// and a turn's page are decided from the whole history.
pub(super) async fn list_from_tail<F, Fut>(id: &ThreadId, p: &ThreadItemsListParams, mut fetch: F) -> Result<Reply, CoreError>
where
    F: FnMut(PageAt, usize) -> Fut,
    Fut: std::future::Future<Output = Result<Option<Window>, CoreError>>,
{
    let older = !matches!(p.sort_direction, Some(SortDirection::Asc));
    let anchor = match &p.cursor {
        Some(ItemsCursor::Opaque(item)) => Some(item.as_str()),
        Some(ItemsCursor::Item { kind, item_id }) if kind == "item" => Some(item_id.as_str()),
        _ => None,
    };
    let exact = exact_cursor(&p.cursor);
    let place = match (anchor, older) {
        (Some(anchor), true) => Some(PageAt::Before(anchor.to_owned())),
        (Some(anchor), false) => Some(PageAt::After(anchor.to_owned())),
        (None, false) => Some(PageAt::Oldest),
        (None, true) => None,
    };
    // A page bounded by rows alone is read at once with the row that says whether more are left; one a byte budget may
    // cut short starts small.
    let first = match window_request(p) {
        Ok((limit, None, _)) => FIRST_TAIL_ROWS.max(limit.saturating_add(1)),
        _ => FIRST_TAIL_ROWS,
    };
    // A turn's rows are counted among that turn's only, which the rows around a place do not show.
    if let Some(place) = place.filter(|_| p.turn_id.is_none()) {
        let mut walk = PageWalk::new(place, older, first, true);
        while let WalkStep::Window(w) = walk.next(&mut fetch).await? {
            if let Some(anchor) = anchor
                && !anchor_valid(&w, anchor, exact)
            {
                break;
            }
            let reach = Reach { start: w.reaches_start, end: w.reaches_end, anchored: anchor.is_some() };
            if let Some(reply) = items_window_in(id, w.rev, &w.rows, reach, p)? {
                return Ok(reply);
            }
            if if older { w.reaches_start } else { w.reaches_end } {
                break;
            }
            walk.keep(w);
        }
    }
    // A cursor's row is otherwise only known from the whole history; the page of the newest rows reads as few as it needs.
    let start = if p.cursor.is_some() { usize::MAX } else { first };
    let mut walk = PageWalk::new(PageAt::Newest, true, start, p.cursor.is_none());
    loop {
        let WalkStep::Window(w) = walk.next(&mut fetch).await? else {
            return Err(CoreError::Internal { incident_id: "session-reads: the store placed no newest rows".into() });
        };
        if let Some(reply) = items_window(id, w.rev, &w.rows, w.reaches_start, p)? {
            return Ok(reply);
        }
        walk.keep(w);
    }
}

fn is_shown_window_item(item: &ThreadItem) -> bool {
    let item_meta = meta(item);
    if item_meta.ext.get("provisional") == Some(&Value::Bool(true)) {
        return false;
    }
    !(matches!(item_meta.status, Some(ItemStatus::InProgress)) && !item_meta.ext.contains_key(HISTORY_POSITION))
}

fn turns_list(items: &[ThreadItem], p: ThreadTurnsListParams, active: Option<String>) -> Result<Reply, CoreError> {
    turns_page(turns_of(items, active.as_deref()), p)
}

fn turns_page(mut turns: Vec<Turn>, p: ThreadTurnsListParams) -> Result<Reply, CoreError> {
    let limit = match p.limit {
        None => TURNS_PAGE,
        Some(n) if n >= 1 => n as usize,
        Some(_) => return Err(invalid("limit", "a positive integer")),
    };
    if !matches!(p.sort_direction, Some(SortDirection::Asc)) {
        turns.reverse();
    }
    let from = match &p.cursor {
        None => 0,
        Some(cursor) => turns.iter().position(|t| t.id.as_str() == cursor).map(|at| at + 1).ok_or_else(|| invalid("cursor", "a turn id of this thread"))?,
    };
    let mut data: Vec<Turn> = turns.into_iter().skip(from).take(limit.saturating_add(1)).collect();
    let more = data.len() > limit;
    data.truncate(limit);
    let next_cursor = data.last().filter(|_| more).map(|t| t.id.as_str().to_owned());
    if p.items_view != Some(true) {
        for turn in &mut data {
            turn.items = None;
        }
    }
    Ok(Reply::Value(serde_json::to_value(ThreadTurnsListResponse { data, next_cursor }).expect("protocol types serialize")))
}

fn attachment_list(items: &[ThreadItem], p: ThreadPageParams) -> Result<Reply, CoreError> {
    let display: Vec<Value> = items.iter().map(display_row).collect();
    let rows = attachment_rows(&display);
    let from = match &p.cursor {
        None => 0,
        Some(cursor) => cursor.parse::<usize>().map_err(|_| invalid("cursor", "an offset from a previous page"))?,
    };
    let rest = rows.get(from..).unwrap_or_default();
    let take = p.limit.map_or(rest.len(), |n| (n as usize).min(rest.len()));
    let mut reply = json!({ "items": rest[..take] });
    if take < rest.len() {
        reply["nextCursor"] = json!((from + take).to_string());
    }
    Ok(Reply::Value(reply))
}

/// One page of a history: `[start, end)` and whether rows exist either side.
#[derive(Debug, PartialEq)]
pub(super) struct Page {
    pub start: usize,
    pub end: usize,
    pub has_older: bool,
    pub has_newer: bool,
}

/// `budgetedEdge` older: the first index of at most `rows` rows ending before `from`, within
/// `budget` bytes past the `MIN_ROWS` floor.
fn edge_before(sizes: &[usize], from: usize, rows: usize, budget: Option<u64>) -> usize {
    let (mut edge, mut taken, mut bytes) = (from, 0usize, 0u64);
    while taken < rows && edge > 0 {
        let next = sizes[edge - 1] as u64;
        if budget.is_some_and(|b| taken >= rows.min(MIN_ROWS) && bytes + next > b) {
            break;
        }
        bytes += next;
        taken += 1;
        edge -= 1;
    }
    edge
}

/// `budgetedEdge` newer: the end (exclusive) of at most `rows` rows starting at `from`.
fn edge_after(sizes: &[usize], from: usize, rows: usize, budget: Option<u64>) -> usize {
    let (mut edge, mut taken, mut bytes) = (from, 0usize, 0u64);
    while taken < rows && edge < sizes.len() {
        let next = sizes[edge] as u64;
        if budget.is_some_and(|b| taken >= rows.min(MIN_ROWS) && bytes + next > b) {
            break;
        }
        bytes += next;
        taken += 1;
        edge += 1;
    }
    edge
}

/// `historyCursorSlice`: the rows directly older (`older`) or newer than the row at `at`, at
/// most `rows` within `budget`; `None` when `at` is no row (Node's `cursorMissing`). With no
/// anchor (v2 only, D-reads-1) the newest page (older) or the oldest (newer). `sizes` are the
/// rows' serialized byte lengths.
pub(super) fn page_of(sizes: &[usize], at: Option<usize>, older: bool, rows: usize, budget: Option<u64>) -> Option<Page> {
    let rows = rows.clamp(1, MAX_ROWS);
    Some(match (at, older) {
        (None, true) => {
            let start = edge_before(sizes, sizes.len(), rows, budget);
            Page { start, end: sizes.len(), has_older: start > 0, has_newer: false }
        }
        (None, false) => {
            let end = edge_after(sizes, 0, rows, budget);
            Page { start: 0, end, has_older: false, has_newer: end < sizes.len() }
        }
        (Some(at), _) if at >= sizes.len() => return None,
        (Some(at), true) => {
            let start = edge_before(sizes, at, rows, budget);
            Page { start, end: at, has_older: start > 0, has_newer: true }
        }
        (Some(at), false) => {
            let end = edge_after(sizes, at + 1, rows, budget);
            Page { start: at + 1, end, has_older: true, has_newer: end < sizes.len() }
        }
    })
}

/// The user-written sources: every other source is runtime text shown as a notice.
fn is_user_row(details: &mixdog_protocol::UserRowDetails) -> bool {
    use mixdog_protocol::MessageSource::*;
    matches!(details.source, None | Some(Import | RoutineTrigger | Steering))
}

/// The kind of the Node transcript row an item stands for.
fn row_kind(item: &ThreadItem) -> &str {
    match item {
        ThreadItem::UserMessage { details, .. } if is_user_row(details) => "user",
        ThreadItem::UserMessage { .. } => "notice",
        ThreadItem::AgentMessage { .. } => "assistant",
        ThreadItem::ToolCall { .. } => "tool",
        ThreadItem::TurnEnd { .. } => "turndone",
        ThreadItem::RoomRow { room, .. } if matches!(room.kind, RoomRowKind::User) => "user",
        ThreadItem::RoomRow { .. } => "notice",
        ThreadItem::StatusRow { kind, .. } => kind,
        _ => "other",
    }
}

fn turn_end_status_name(status: &TurnEndStatus) -> &'static str {
    match status {
        TurnEndStatus::Done => "done",
        TurnEndStatus::Failed => "failed",
        TurnEndStatus::Cancelled => "cancelled",
    }
}

/// The Node transcript row (`kind`, `id`, `at`, ...) an item stands for, with the fields the
/// reads here consult: the attachments of a user or room row, an assistant row's text and
/// `streaming`, a turn end's `status`, `finalAssistantId` and `reacted`.
pub(super) fn display_row(item: &ThreadItem) -> Value {
    let m = meta(item);
    let mut row = json!({ "kind": row_kind(item), "id": item.id().as_str() });
    if let Some(at) = m.at {
        row["at"] = json!(at);
    }
    match item {
        ThreadItem::UserMessage { details, .. } => {
            row["attachments"] = json!(details.attachments);
            row["images"] = json!(details.images);
            row["imageRefs"] = json!(details.image_refs);
            if let Some(routine) = &details.routine_trigger {
                row["routine"] = json!({ "kind": routine.kind });
            }
        }
        ThreadItem::RoomRow { room, attachments, images, .. } => {
            row["attachments"] = json!(attachments);
            row["images"] = json!(images);
            row["room"] = json!({ "kind": room.kind });
        }
        ThreadItem::AgentMessage { text, meta, .. } => {
            if let mixdog_protocol::MaybeBlob::Inline(text) = text {
                row["text"] = json!(text);
            }
            row["streaming"] = json!(meta.status == Some(ItemStatus::InProgress));
        }
        ThreadItem::TurnEnd { status, final_assistant_id, meta, .. } => {
            row["status"] = json!(turn_end_status_name(status));
            if let Some(id) = final_assistant_id {
                row["finalAssistantId"] = json!(id.as_str());
            }
            row["reacted"] = json!(meta.ext.get("reacted") == Some(&Value::Bool(true)));
        }
        ThreadItem::StatusRow { kind, meta, .. } if kind == "turndone" => {
            for key in ["status", "finalAssistantId", "reacted"] {
                if let Some(value) = meta.ext.get(key) {
                    row[key] = value.clone();
                }
            }
        }
        _ => {}
    }
    row
}

/// A user row's text for a reader that is a model: a delivered completion, or each of a batch, as the model it was delivered to
/// reads it, without what only its card shows.
pub fn user_text_for_model(display_text: &str, details: &mixdog_protocol::UserRowDetails) -> String {
    if details.source != Some(mixdog_protocol::MessageSource::TaskNotification) {
        return display_text.to_owned();
    }
    if details.completions.is_empty() {
        return completion_for_model(display_text);
    }
    let units: Vec<u16> = display_text.encode_utf16().collect();
    let notes: Option<Vec<String>> =
        details.completions.iter().map(|one| Some(completion_for_model(&String::from_utf16(units.get(one.start as usize..one.end as usize)?).ok()?))).collect();
    notes.map_or_else(|| display_text.to_owned(), |notes| notes.join("\n"))
}

/// The text of one completion's card as a model reads it.
fn completion_for_model(shown: &str) -> String {
    let note = mixdog_protocol::text_class::completion_note(shown);
    let note = note.as_deref().unwrap_or(shown);
    mixdog_protocol::short_note::short_note(note).unwrap_or_else(|| note.to_owned())
}

/// The text of a tool row's card for a reader that is a model, without what only the card shows: a completion's own row, which
/// answers no call, and the result that names the shell task it started or left behind.
fn card_text_for_model(run: &mixdog_protocol::ToolRun, text: &str) -> String {
    match &run.tool_meta {
        _ if run.call_id.is_none() => completion_for_model(text),
        Some(meta) => {
            let started = matches!(meta.code.as_str(), "shell-report" | "shell-survivors");
            let note = if started { mixdog_protocol::text_class::task_start_note(text) } else { text.to_owned() };
            mixdog_protocol::short_note::short_shown_result(&note, &meta.code).unwrap_or(note)
        }
        None => text.to_owned(),
    }
}

/// The Node transcript row an item stands for, with every field the `session` tool's read
/// consults (`conversationItem`, `session-tool-output.mjs`): `kind`, the id the client holds,
/// `name`, `status`, `isError`, `text` / `detail` / `label`, a tool's `args`, `rawResult` and
/// `result`, and the attachment lists a row carries.
pub fn transcript_row(item: &ThreadItem) -> Value {
    let m = meta(item);
    let mut row = serde_json::Map::new();
    row.insert("kind".into(), json!(row_kind(item)));
    row.insert("id".into(), json!(super::transcript::displayed_id(item)));
    for (key, value) in &m.ext {
        row.entry(key.clone()).or_insert_with(|| value.clone());
    }
    if let Some(label) = &m.label {
        row.insert("label".into(), json!(label));
    }
    if let Some(detail) = &m.detail {
        row.insert("detail".into(), json!(detail));
    }
    let inline = |text: &mixdog_protocol::MaybeBlob<String>| match text {
        mixdog_protocol::MaybeBlob::Inline(text) => Some(text.clone()),
        mixdog_protocol::MaybeBlob::Blob(_) => None,
    };
    let lists = |row: &mut serde_json::Map<String, Value>, key: &str, list: Value| {
        if list.as_array().is_some_and(|l| !l.is_empty()) {
            row.insert(key.into(), list);
        }
    };
    match item {
        ThreadItem::UserMessage { display_text, details, .. } => {
            row.insert("text".into(), json!(user_text_for_model(display_text, details)));
            lists(&mut row, "attachments", json!(details.attachments));
            lists(&mut row, "images", json!(details.images));
            lists(&mut row, "imageRefs", json!(details.image_refs));
        }
        ThreadItem::AgentMessage { text, .. } => {
            if let Some(text) = inline(text) {
                row.insert("text".into(), json!(text));
            }
        }
        ThreadItem::ToolCall { name, input, run, .. } => {
            row.insert("name".into(), json!(name));
            if !input.is_null() {
                row.insert("args".into(), input.clone());
            }
            let shared = |text: &Option<mixdog_protocol::MaybeBlob<mixdog_protocol::SharedText>>| match text {
                Some(mixdog_protocol::MaybeBlob::Inline(text)) => Some(card_text_for_model(run, text.as_str())),
                _ => None,
            };
            if let Some(raw) = shared(&run.raw_result) {
                row.insert("rawResult".into(), json!(raw));
            }
            // A completion's result repeats part of its `rawResult`, lines only its card shows among it.
            let raw = row.get("rawResult").and_then(Value::as_str).filter(|raw| run.call_id.is_none() && raw.starts_with("<task-notification>"));
            let own = raw.and_then(mixdog_protocol::message_class::envelope::parse_background_task_envelope).map(|note| note.result);
            if let Some(result) = own.or_else(|| shared(&run.result)) {
                row.insert("result".into(), json!(result));
            }
            if let Some(is_error) = run.is_error {
                row.insert("isError".into(), json!(is_error));
            }
        }
        ThreadItem::TurnEnd { status, detail, .. } => {
            row.insert("status".into(), json!(turn_end_status_name(status)));
            if let Some(detail) = detail {
                row.insert("detail".into(), json!(detail));
            }
        }
        ThreadItem::ContextCompaction { .. } => {
            row.insert("kind".into(), json!("statusdone"));
            row.insert("status".into(), json!("compacted"));
        }
        ThreadItem::RoomRow { text, attachments, images, .. } => {
            if let Some(text) = inline(text) {
                row.insert("text".into(), json!(text));
            }
            lists(&mut row, "attachments", json!(attachments));
            lists(&mut row, "images", json!(images));
        }
        _ => {}
    }
    Value::Object(row)
}

fn str_of(row: &Value, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_owned)
}

/// Whether `rows`, the newest rows of a history, hold everything [`final_answer`] reads of the whole history: the
/// newest `turndone` and the one before it. The answer is looked for between those two (an answer row found before
/// the older one is no answer of the newest turn), so the rows older than both change nothing.
pub(super) fn holds_final_turn(rows: &[Value]) -> bool {
    rows.iter().filter(|row| row.get("kind") == Some(&json!("turndone"))).take(2).count() == 2
}

/// Header field of who asked for the work of the newest admitted turn, stored with its start:
/// `{ turnId, requester: "user" | "session" }`.
pub(super) const TURN_REQUESTER: &str = "turnRequester";
pub(super) const REQUESTED_BY_USER: &str = "user";
/// Another session asked for the turn's work and relays its answer itself.
pub(super) const REQUESTED_BY_SESSION: &str = "session";

/// The stored [`TURN_REQUESTER`] of `fields`: the turn it names, and who asked for that turn's work. A session that
/// stored none (one older than the field) is the user's.
pub(super) fn turn_requester(fields: &serde_json::Map<String, Value>) -> (Option<&str>, &'static str) {
    let stored = fields.get(TURN_REQUESTER);
    let turn = stored.and_then(|stored| stored.get("turnId")).and_then(Value::as_str);
    let session = stored.and_then(|stored| stored.get("requester")).and_then(Value::as_str) == Some(REQUESTED_BY_SESSION);
    (turn, if session { REQUESTED_BY_SESSION } else { REQUESTED_BY_USER })
}

/// `sessionFinalAnswer(snapshot, startedAt)` over display rows: the answer of the turn that
/// ended at or after `started_at`, by id; `None` while it is pending (a busy thread, a newer
/// prompt, a streaming or blank answer). `result` is the newest turn's result as its record
/// keeps it, which is the answer's text when it has any: a final reply can be only the last part
/// of it, or the turn can end with none.
pub(super) fn final_answer(rows: &[Value], busy: bool, started_at: i64, result: Option<&str>) -> Option<Value> {
    if busy {
        return None;
    }
    let done_at = rows.iter().rposition(|row| row.get("kind") == Some(&json!("turndone")))?;
    let done = &rows[done_at];
    let id = done.get("id").filter(|id| !id.is_null())?;
    let at = done.get("at").and_then(Value::as_i64).filter(|at| *at >= started_at)?;
    if rows[done_at + 1..].iter().any(|row| matches!(row.get("kind").and_then(Value::as_str), Some("user" | "assistant"))) {
        return None;
    }
    let status = str_of(done, "status");
    let answer = |status: &str, text: &str, reacted: bool| {
        let mut out = json!({ "id": id, "at": at, "status": status, "text": text });
        if reacted {
            out["reacted"] = json!(true);
        }
        Some(out)
    };
    if matches!(status.as_deref(), Some("failed" | "cancelled")) {
        return answer(status.as_deref().unwrap_or_default(), "", false);
    }
    let final_id = done.get("finalAssistantId").filter(|id| !id.is_null());
    if status.as_deref() == Some("done") && final_id.is_none() && done.get("reacted") == Some(&json!(true)) {
        return answer("done", "", true);
    }
    if status.as_deref() != Some("done") {
        return None;
    }
    let result = result.filter(|text| !mixdog_js::js_trim(text).is_empty());
    let Some(final_id) = final_id else {
        return result.and_then(|text| answer("done", text, false));
    };
    let answer_at = rows[..done_at].iter().rposition(|row| row.get("id") == Some(final_id) && row.get("kind") == Some(&json!("assistant")))?;
    if rows[answer_at + 1..done_at].iter().any(|row| row.get("kind") == Some(&json!("turndone"))) {
        return None;
    }
    let reply = &rows[answer_at];
    let text = reply.get("text").and_then(Value::as_str)?;
    if reply.get("streaming") == Some(&json!(true)) || mixdog_js::js_trim(text).is_empty() {
        return None;
    }
    answer("done", result.unwrap_or(text), false)
}

/// The turns of a history, oldest first, as its items group them: a turn is the items that
/// name it, its status the end it carries (D-reads-2: a turn with none is in progress while it
/// is the thread's active run, else it was cut short: interrupted).
pub(super) fn turns_of(items: &[ThreadItem], active: Option<&str>) -> Vec<Turn> {
    let mut turns: Vec<Turn> = Vec::new();
    for item in items {
        let Some(id) = meta(item).turn_id.as_ref() else { continue };
        let at = match turns.iter().position(|t| t.id.as_str() == id.as_str()) {
            Some(at) => at,
            None => {
                turns.push(turn_shell(id, meta(item).at, active));
                turns.len() - 1
            }
        };
        let turn = &mut turns[at];
        if let Some(position) = history_position(item) {
            turn.start_position.get_or_insert_with(|| position.to_owned());
            turn.end_position = Some(position.to_owned());
        }
        turn.items.get_or_insert_with(Vec::new).push(item.clone());
        fold_turn_end(turn, item, false, false);
    }
    turns
}

fn turn_shell(id: &TurnId, started_at: Option<i64>, active: Option<&str>) -> Turn {
    Turn {
        id: id.clone(),
        status: if active == Some(id.as_str()) { TurnStatus::InProgress } else { TurnStatus::Interrupted },
        started_at,
        completed_at: None,
        error: None,
        stop_reason: None,
        termination_reason: None,
        start_position: None,
        end_position: None,
        items: None,
    }
}

fn fold_turn_end(turn: &mut Turn, item: &ThreadItem, keep_end: bool, keep_error: bool) -> bool {
    let ThreadItem::TurnEnd { status, detail, error_details, error_kind, meta, .. } = item else { return false };
    if !keep_end {
        turn.completed_at = meta.at;
        turn.status = match status {
            TurnEndStatus::Done => TurnStatus::Completed,
            TurnEndStatus::Failed => TurnStatus::Failed,
            TurnEndStatus::Cancelled => TurnStatus::Interrupted,
        };
    }
    if !keep_error && *status == TurnEndStatus::Failed {
        let message = detail.clone().or_else(|| error_details.clone()).unwrap_or_default();
        let data = error_kind.clone().map_or_else(|| json!({}), Value::Object);
        turn.error = Some(TurnError { message, data, provider_error: None });
    }
    true
}

#[derive(Default)]
struct TurnMetadata {
    seen: usize,
    turns: std::collections::HashMap<TurnId, SeenTurn>,
}

struct SeenTurn {
    first: usize,
    ended: bool,
    turn: Turn,
}

impl TurnMetadata {
    fn push(&mut self, item: &ThreadItem) {
        let Some(id) = meta(item).turn_id.as_ref() else { return };
        self.seen += 1;
        let at = meta(item).at;
        let entry = self.turns.entry(id.clone()).or_insert_with(|| SeenTurn { first: 0, ended: false, turn: turn_shell(id, at, None) });
        // Walking backwards: every encounter revises the first occurrence, but not the latest end or failure.
        entry.first = self.seen;
        entry.turn.started_at = at;
        if let Some(position) = history_position(item) {
            entry.turn.end_position.get_or_insert_with(|| position.to_owned());
            entry.turn.start_position = Some(position.to_owned());
        }
        let keep_error = entry.turn.error.is_some();
        entry.ended |= fold_turn_end(&mut entry.turn, item, entry.ended, keep_error);
    }

    fn finish(self, active: Option<&str>) -> Vec<Turn> {
        let mut seen: Vec<_> = self.turns.into_values().collect();
        seen.sort_unstable_by_key(|entry| std::cmp::Reverse(entry.first));
        seen.into_iter()
            .map(|mut entry| {
                if !entry.ended && active == Some(entry.turn.id.as_str()) {
                    entry.turn.status = TurnStatus::InProgress;
                }
                entry.turn
            })
            .collect()
    }
}

async fn read_turn_metadata(deps: &SessionDeps, id: &ThreadId, cancel: &CancellationToken) -> Result<Option<TurnMetadata>, CoreError> {
    let mut scan = TurnMetadata::default();
    let mut after = None;
    loop {
        let (store, thread) = (deps.store.clone(), id.clone());
        let io_cancel = cancel.clone();
        let chunk = on_lane_wait(deps.lanes.io, cancel, move |lane| store.turn_history_chunk(lane, &thread, after, &io_cancel)).await??;
        let Some(super::seams::TurnHistoryChunk { records, ends, next }) = chunk else { return Ok(None) };
        let transcript = deps.transcript.clone();
        let cpu_cancel = cancel.clone();
        scan = on_lane_wait(deps.lanes.cpu, cancel, move |lane| {
            for (at, record) in records.into_iter().enumerate() {
                check_turn_read_cancel(&cpu_cancel)?;
                // Page decoration changes only ext fields, not membership, timestamps, or terminal state.
                for (item, _) in transcript.rows_as(lane, &record, ends.get(at).copied().flatten()).into_iter().rev() {
                    scan.push(&item);
                }
            }
            Ok::<_, CoreError>(scan)
        })
        .await??;
        match next {
            Some(next) => after = Some(next),
            None => return Ok(Some(scan)),
        }
    }
}

/// `attachmentHistoryRows(items)` over display rows: the rows that name attachments, reduced
/// to the row kind (and a notice's routine / room kind) and each attachment's id, name, type
/// and size.
pub(super) fn attachment_rows(rows: &[Value]) -> Vec<Value> {
    let picked = |list: Option<&Value>, keys: &[&str]| -> Vec<Value> {
        list.and_then(Value::as_array)
            .map(|list| {
                list.iter()
                    .map(|entry| {
                        Value::Object(keys.iter().filter_map(|key| entry.get(*key).filter(|v| !v.is_null()).map(|v| ((*key).to_owned(), v.clone()))).collect())
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut out = Vec::new();
    for row in rows {
        let attachments = picked(row.get("attachments"), &["id", "name", "mimeType", "kind", "size"]);
        let images = picked(row.get("images"), &["attachmentRef", "name", "mimeType", "bytes"]);
        let image_refs = picked(row.get("imageRefs"), &["ref"]);
        if attachments.is_empty() && images.is_empty() && image_refs.is_empty() {
            continue;
        }
        let mut reduced = serde_json::Map::new();
        if let Some(kind) = row.get("kind") {
            reduced.insert("kind".into(), kind.clone());
        }
        for key in ["routine", "room"] {
            if let Some(kind) = row.get(key).and_then(|v| v.get("kind")).filter(|k| super::agent_registry::rows::truthy(Some(k))) {
                reduced.insert(key.into(), json!({ "kind": kind }));
            }
        }
        for (key, list) in [("attachments", attachments), ("images", images), ("imageRefs", image_refs)] {
            if !list.is_empty() {
                reduced.insert(key.into(), Value::Array(list));
            }
        }
        out.push(Value::Object(reduced));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_turn_is_held_once_two_turn_ends_are_in_the_rows() {
        let done = |id: &str| json!({ "kind": "turndone", "id": id });
        let text = json!({ "kind": "assistant", "id": "a" });
        assert!(!holds_final_turn(&[]));
        assert!(!holds_final_turn(&[text.clone(), done("t2")]), "the answer may be older than these rows");
        assert!(holds_final_turn(&[done("t1"), text, done("t2")]));
    }

    fn items(rows: Value) -> Vec<ThreadItem> {
        serde_json::from_value(rows).expect("thread items")
    }

    /// The final answer is the turn's result as its record keeps it: with a final reply that is only its last part, and
    /// with no final reply at all.
    #[test]
    fn the_final_answer_is_the_turns_kept_result() {
        let done = |final_id: Value| json!({ "kind": "turndone", "id": "e1", "at": 20, "status": "done", "finalAssistantId": final_id });
        let rows = [json!({ "kind": "assistant", "id": "a1", "text": "Every step is closed." }), done(json!("a1"))];
        let text = |rows: &[Value], result| final_answer(rows, false, 10, result).map(|answer| answer["text"].clone());
        assert_eq!(text(&rows, Some("Full report.\n\nEvery step is closed.")), Some(json!("Full report.\n\nEvery step is closed.")));
        assert_eq!(text(&rows, None), Some(json!("Every step is closed.")));
        assert_eq!(text(&[done(Value::Null)], Some("Full report.")), Some(json!("Full report.")));
        assert_eq!(text(&[done(Value::Null)], None), None);
    }

    /// `thread/turns/list`'s grouping (v2 only, `decisions.md` D-reads-2): a turn's status is its
    /// end row's; one with none is in progress while it is the active run, else interrupted.
    #[test]
    fn turns_group_by_turn_id_and_take_their_status_from_the_end_row() {
        let history = items(json!([
            { "type": "userMessage", "id": "u1", "displayText": "a", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t1", "at": 10 } },
            { "type": "turnEnd", "id": "e1", "status": "done", "elapsedMs": 5, "meta": { "turnId": "t1", "at": 20 } },
            { "type": "userMessage", "id": "u2", "displayText": "b", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t2", "at": 30 } },
            { "type": "turnEnd", "id": "e2", "status": "failed", "elapsedMs": 5, "detail": "boom", "meta": { "turnId": "t2", "at": 40 } },
            { "type": "userMessage", "id": "u3", "displayText": "c", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t3", "at": 50 } },
            { "type": "userMessage", "id": "u4", "displayText": "d", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t4", "at": 60 } },
            { "type": "turnEnd", "id": "e5", "status": "cancelled", "elapsedMs": 1, "meta": { "turnId": "t5", "at": 70 } },
        ]));
        let turns = turns_of(&history, Some("t4"));
        let seen: Vec<(String, TurnStatus, Option<i64>, Option<i64>, usize)> =
            turns.iter().map(|t| (t.id.as_str().to_owned(), t.status.clone(), t.started_at, t.completed_at, t.items.as_ref().map_or(0, Vec::len))).collect();
        assert_eq!(
            seen,
            vec![
                ("t1".into(), TurnStatus::Completed, Some(10), Some(20), 2),
                ("t2".into(), TurnStatus::Failed, Some(30), Some(40), 2),
                ("t3".into(), TurnStatus::Interrupted, Some(50), None, 1),
                ("t4".into(), TurnStatus::InProgress, Some(60), None, 1),
                ("t5".into(), TurnStatus::Interrupted, Some(70), Some(70), 1),
            ]
        );
        assert_eq!(turns[1].error.as_ref().map(|e| e.message.as_str()), Some("boom"));
        assert!(turns[0].error.is_none());
        let mut scan = TurnMetadata::default();
        for item in history.iter().rev() {
            scan.push(item);
        }
        let mut metadata = turns;
        for turn in &mut metadata {
            turn.items = None;
        }
        assert_eq!(serde_json::to_value(scan.finish(Some("t4"))).unwrap(), serde_json::to_value(metadata).unwrap());
    }

    #[test]
    fn a_turn_names_the_positions_of_its_oldest_and_newest_stored_rows() {
        let mut history = items(json!([
            { "type": "userMessage", "id": "shown", "displayText": "a", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t1", "at": 10 } },
            { "type": "userMessage", "id": "shown", "displayText": "b", "content": [], "countsForPromptHistory": false, "meta": { "turnId": "t1", "at": 11 } },
            { "type": "turnEnd", "id": "e1", "status": "done", "elapsedMs": 5, "meta": { "turnId": "t1", "at": 20 } },
            { "type": "userMessage", "id": "u2", "displayText": "c", "content": [], "countsForPromptHistory": true, "meta": { "turnId": "t2", "at": 30 } },
            { "type": "turnEnd", "id": "live", "status": "done", "elapsedMs": 5, "meta": { "turnId": "t2", "at": 40 } },
        ]));
        // One record of two rows that show the same id, an end row of its own record, a prompt, and a row no record holds.
        for (item, (iid, row)) in history.iter_mut().zip([("r1", 0), ("r1", 1), ("r2", 0), ("r3", 0)]) {
            mark_history_position(item, iid, row);
        }
        let turns = turns_of(&history, None);
        let positions: Vec<(Option<&str>, Option<&str>)> = turns.iter().map(|turn| (turn.start_position.as_deref(), turn.end_position.as_deref())).collect();
        assert_eq!(positions, [(Some("h1:0:r1"), Some("h1:0:r2")), (Some("h1:0:r3"), Some("h1:0:r3"))]);
        let mut scan = TurnMetadata::default();
        for item in history.iter().rev() {
            scan.push(item);
        }
        let scanned = scan.finish(None);
        let scanned: Vec<(Option<&str>, Option<&str>)> = scanned.iter().map(|turn| (turn.start_position.as_deref(), turn.end_position.as_deref())).collect();
        assert_eq!(scanned, positions, "the metadata scan, read newest first, names the same rows");
    }

    #[test]
    fn the_turns_page_walks_newest_first_with_a_turn_cursor() {
        let history = items(json!([
            { "type": "turnEnd", "id": "e1", "status": "done", "elapsedMs": 1, "meta": { "turnId": "t1" } },
            { "type": "turnEnd", "id": "e2", "status": "done", "elapsedMs": 1, "meta": { "turnId": "t2" } },
            { "type": "turnEnd", "id": "e3", "status": "done", "elapsedMs": 1, "meta": { "turnId": "t3" } },
        ]));
        let page = |params: Value| match turns_list(&history, serde_json::from_value(params).expect("params"), None).expect("page") {
            Reply::Value(v) => v,
            _ => panic!("a value"),
        };
        let first = page(json!({ "threadId": "x", "limit": 2 }));
        let ids = |v: &Value| v["data"].as_array().unwrap().iter().map(|t| t["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        assert_eq!(ids(&first), ["t3", "t2"]);
        assert_eq!(first["nextCursor"], json!("t2"));
        assert!(first["data"][0].get("items").is_none());
        let second = page(json!({ "threadId": "x", "limit": 2, "cursor": "t2", "itemsView": true }));
        assert_eq!(ids(&second), ["t1"]);
        assert!(second.get("nextCursor").is_none());
        assert_eq!(second["data"][0]["items"].as_array().map(Vec::len), Some(1));
        assert!(turns_list(&history, serde_json::from_value(json!({ "threadId": "x", "cursor": "nope" })).unwrap(), None).is_err());
    }

    fn history_of(sizes: &[usize]) -> Vec<(ThreadItem, usize)> {
        sizes
            .iter()
            .enumerate()
            .map(|(i, bytes)| {
                (serde_json::from_value(json!({ "type": "agentMessage", "id": format!("r{i}"), "text": "x" })).expect("an agent message"), *bytes)
            })
            .collect()
    }

    fn page(id: &ThreadId, rev: u64, rows: &[(ThreadItem, usize)], params: Value) -> Result<Value, CoreError> {
        match items_window(id, rev, rows, true, &serde_json::from_value(params).expect("params"))?.expect("a whole history decides every page") {
            Reply::Value(v) => Ok(v),
            _ => panic!("a value"),
        }
    }

    /// Protocol §5.5: a cursor into history a rewind or a clear removed is `cursorInvalidated`,
    /// at the history revision the read found; the page before it was valid.
    #[test]
    fn a_cursor_into_removed_history_is_invalidated() {
        let id = ThreadId::from("t");
        let before = history_of(&[10, 10, 10, 10]);
        let first = page(&id, 0, &before, json!({ "threadId": "t", "limit": 2 })).expect("page");
        let cursor = first["nextCursor"].as_str().expect("more rows").to_owned();
        assert_eq!(cursor, "r2");
        // A rewind to r2 removes r2 and r3 and moves the revision; the cursor named r2.
        let rewound = history_of(&[10, 10]);
        match page(&id, 1, &rewound, json!({ "threadId": "t", "limit": 2, "cursor": cursor })) {
            Err(CoreError::CursorInvalidated { thread_id, history_rev }) => assert_eq!((thread_id, history_rev), (id.clone(), 1)),
            other => panic!("{other:?}"),
        }
        // A clear removes every row; the `{type:"item"}` form is the same cursor.
        match page(&id, 2, &[], json!({ "threadId": "t", "cursor": { "type": "item", "itemId": "r0" } })) {
            Err(CoreError::CursorInvalidated { history_rev, .. }) => assert_eq!(history_rev, 2),
            other => panic!("{other:?}"),
        }
        // A cursor that survived keeps paging.
        assert!(page(&id, 1, &rewound, json!({ "threadId": "t", "cursor": "r1" })).is_ok());
    }

    #[test]
    fn continuation_names_the_exact_occurrence_of_a_repeated_display_id() {
        let id = ThreadId::from("t");
        let mut rows: Vec<(ThreadItem, usize)> = ["earlier", "between", "later", "newest"]
            .into_iter()
            .enumerate()
            .map(|(at, text)| {
                let shown = if at == 0 || at == 2 { "repeat" } else { text };
                let mut item = items(json!([{ "type": "agentMessage", "id": shown, "text": text }])).remove(0);
                mark_history_position(&mut item, &format!("record-{at}"), 0);
                (item, 10)
            })
            .collect();
        let first = page(&id, 0, &rows, json!({ "threadId": "t", "limit": 2 })).expect("newest page");
        let cursor = first["nextCursor"].as_str().expect("older page");
        let older = page(&id, 0, &rows, json!({ "threadId": "t", "cursor": cursor, "limit": 2 })).expect("older page");
        assert_eq!(older["data"][0]["text"], "earlier");
        assert_eq!(older["data"][1]["text"], "between");
        let newer = page(
            &id,
            0,
            &rows,
            json!({
                "threadId": "t", "cursor": older["backwardsCursor"], "sortDirection": "asc", "limit": 2
            }),
        )
        .expect("newer page");
        assert_eq!(newer["data"][0]["text"], "later");
        rows.truncate(2);
        assert!(
            matches!(page(&id, 1, &rows, json!({ "threadId": "t", "cursor": cursor })), Err(CoreError::CursorInvalidated { .. })),
            "the earlier row with the same display id is not the cursor"
        );
    }

    #[test]
    fn a_page_row_carries_archived_and_the_dividers_that_follow_its_record() {
        use crate::session::seams::{RowDecor, WindowDivider};
        let rows = |n: usize| -> Vec<(ThreadItem, usize)> {
            (0..n).map(|i| (items(json!([{ "type": "agentMessage", "id": format!("a{i}"), "text": "x", "meta": {} }])).remove(0), 1)).collect()
        };
        let ext = |item: &ThreadItem| meta(item).ext.clone();
        let decorated = |own: Vec<(ThreadItem, usize)>, decor: Option<&RowDecor>| {
            let mut shown = Vec::new();
            decorate(&mut shown, own, decor);
            shown
        };
        // No decoration: the rows as they are.
        assert!(decorated(rows(1), None).iter().all(|(item, _)| ext(item).is_empty()));
        let divider = |cid: &str| WindowDivider { before: 1, ordinal: 9, cid: cid.into(), at: Some(5), model_switches: Vec::new() };
        let decor = RowDecor { archived: true, dividers_after: vec![divider("k1")], end: None };
        let mut shown = decorated(rows(2), Some(&decor));
        // Every row of the record is archived; the divider rides the last one, as the item the window would show.
        assert!(shown.iter().all(|(item, _)| ext(item).get("archived") == Some(&json!(true))));
        assert!(ext(&shown[0].0).get(DIVIDERS_AFTER).is_none());
        let after = ext(&shown[1].0).get(DIVIDERS_AFTER).cloned().expect("the dividers after the record");
        assert_eq!(after, json!([crate::session::transcript::divider_item("k1", Some(5))]));
        // A record that shows no row (a call's result, shown on its call's card): the divider that follows it follows the
        // row shown before it, after the dividers that row already carries.
        decorate(&mut shown, Vec::new(), Some(&RowDecor { archived: false, dividers_after: vec![divider("k2")], end: None }));
        assert_eq!(shown.len(), 2);
        let after = ext(&shown[1].0).get(DIVIDERS_AFTER).cloned().expect("both dividers");
        assert_eq!(after, json!([crate::session::transcript::divider_item("k1", Some(5)), crate::session::transcript::divider_item("k2", Some(5))]));
        // With no row before it either, the page has none to carry them.
        assert!(decorated(Vec::new(), Some(&decor)).is_empty());
    }
}

impl DirInner {
    /// Answers one of the reads for the thread its params name, loaded or not. A cancelled request drops its read where
    /// it waits: a lane admission still pending is withdrawn with it.
    pub(super) async fn serve_read(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let id = req.params.get("threadId").and_then(Value::as_str).map(ThreadId::from).ok_or_else(|| invalid("threadId", "a thread id"))?;
        let cancel = &req.ctx.cancel;
        let result = mixdog_rt::Scope::new().cancel(cancel).run(self.read_of(req, &id)).await.done().ok_or_else(turn_read_cancelled)?;
        // A read can finish in a single poll after cancellation.
        check_turn_read_cancel(cancel)?;
        result
    }

    async fn read_of(&self, req: &CoreRequest, id: &ThreadId) -> Result<Reply, CoreError> {
        if req.method.as_str() == "thread/items/list" {
            let p: ThreadItemsListParams = params(req, "ThreadItemsListParams")?;
            let ctl = ReadCtl { cancel: req.ctx.cancel.clone(), trace: ReadTrace::begin("thread/items/list", id.as_str(), asked(&p)) };
            // Kept until the request ends: the line of a slow read says that moment, and whether an answer was queued by it.
            req.ctx.after_answer.keep(ctl.trace.answered(req.ctx.after_answer.queued()));
            let (deps, ctl) = (&self.deps, &ctl);
            let fetch = |at, records| async move {
                let mut read = page(&deps.store, &deps.transcript, deps.lanes, id, at, records, ctl).await?;
                if let Some(read) = &mut read {
                    self.open_running(id, read.rows.iter_mut().map(|(item, _)| item));
                }
                Ok::<_, CoreError>(read)
            };
            let reply = list_from_tail(id, &p, fetch).await?;
            let rows = match &reply {
                Reply::Value(page) => page.get("data").and_then(Value::as_array).map_or(0, Vec::len),
                _ => 0,
            };
            ctl.trace.worked(rows);
            return Ok(reply);
        }
        if req.method.as_str() == "thread/finalAnswer/read" {
            return self.read_final_answer(id, params(req, "ThreadFinalAnswerReadParams")?).await;
        }
        if req.method.as_str() == "thread/turns/list" {
            return self.read_turns(id, params(req, "ThreadTurnsListParams")?, &req.ctx.cancel).await;
        }
        if req.method.as_str() == "thread/items/read" {
            let p: ThreadItemsReadParams = params(req, "ThreadItemsReadParams")?;
            let shape = format!("items={} turn={}", p.item_ids.len(), p.turn_id.is_some());
            let ctl = ReadCtl { cancel: req.ctx.cancel.clone(), trace: ReadTrace::begin("thread/items/read", id.as_str(), shape) };
            req.ctx.after_answer.keep(ctl.trace.answered(req.ctx.after_answer.queued()));
            let mut names_whole = false;
            let items = loop {
                ctl.check()?;
                match self.read_items(id, &p, &ctl).await {
                    Ok(Some(items)) => break items,
                    // A rewind that landed among the reads made another history of it, which is read anew.
                    Ok(None) => {}
                    Err(CoreError::ItemNotFound { .. }) if !names_whole => {
                        self.complete_names(id, &ctl).await?;
                        names_whole = true;
                    }
                    Err(error) => return Err(error),
                }
            };
            ctl.trace.worked(items.len());
            return Ok(Reply::Value(serde_json::to_value(ThreadItemsReadResponse { items }).expect("protocol types serialize")));
        }
        let History { rows } = history(&self.deps, id).await?;
        let mut items: Vec<ThreadItem> = rows.iter().map(|(item, _)| item.clone()).collect();
        self.open_running(id, items.iter_mut());
        match req.method.as_str() {
            "thread/attachment/list" => attachment_list(&items, params(req, "ThreadPageParams")?),
            "thread/modelMessages/list" => self.model_messages_list(id, params(req, "ThreadModelMessagesListParams")?).await,
            _ => unreachable!("`serves` admits only these methods"),
        }
    }

    /// Has the index hold every name of the thread's rows. What each job read is kept: a caller that gave up meanwhile finds the rest
    /// sooner when it asks again, and once whole only the rows stored since are looked at.
    async fn complete_names(&self, id: &ThreadId, ctl: &ReadCtl) -> Result<(), CoreError> {
        let _one = tokio::select! {
            held = self.naming.lock() => held,
            () = ctl.cancel.cancelled() => return ctl.check(),
        };
        loop {
            ctl.check()?;
            let (store, thread) = (self.deps.store.clone(), id.clone());
            let Some(names) = on_lane_wait(self.deps.lanes.io, &ctl.cancel, move |lane| store.missing_names(lane, &thread)).await?? else { return Ok(()) };
            self.deps.store.put_names(names).await?;
        }
    }

    /// The items `p` names, whole: each read from the records that can show it, whatever the thread holds beside them, then among
    /// the live rows no record holds yet. `None` when the history moved to another revision among the reads.
    async fn read_items(&self, id: &ThreadId, p: &ThreadItemsReadParams, ctl: &ReadCtl) -> Result<Option<Vec<ThreadItem>>, CoreError> {
        let (deps, turn) = (&self.deps, p.turn_id.as_ref());
        let asked: Vec<(String, Vec<String>)> = p.item_ids.iter().map(|id| (id.as_str().to_owned(), call_ids(id.as_str()))).collect();
        ctl.trace.waiting(deps.store.page_ready(id)).await?;
        let (store, thread) = (deps.store.clone(), id.clone());
        let places = on_lane_wait(deps.lanes.io, &ctl.cancel, move |lane| store.item_places(lane, &thread, &asked)).await??;
        let (rev, places) = match places {
            Some(found) => found,
            None => {
                let whole = unindexed_items(deps, id, ctl).await?;
                let mut items = Vec::with_capacity(p.item_ids.len());
                for wanted in &p.item_ids {
                    let mut named = NamedItem::default();
                    let copies = whole.iter().map(|s| StoredItem { item: s.item.clone(), stored_id: s.stored_id.clone(), ordinal: s.ordinal });
                    self.name_among(id, &mut named, copies.collect(), wanted, turn);
                    let item = named.0.map(|(_, stored)| stored.item);
                    items.push(self.shown_item(id, item, wanted, turn).await?);
                }
                return Ok(Some(items));
            }
        };
        let mut items = Vec::with_capacity(p.item_ids.len());
        for (wanted, places) in p.item_ids.iter().zip(places) {
            let mut named = NamedItem::default();
            for place in &places {
                if named.settled() {
                    break;
                }
                let Some((at, stored)) = record_items(deps, id, place, ctl).await? else { return Ok(None) };
                if at != rev {
                    return Ok(None);
                }
                self.name_among(id, &mut named, stored, wanted, turn);
            }
            let mut item = None;
            if let Some((_, StoredItem { item: mut stored, ordinal, .. })) = named.0 {
                let open = match (&stored, ordinal) {
                    (ThreadItem::ToolCall { run, .. }, Some(ordinal)) if run.result.is_none() => run.call_id.clone().map(|call| (ordinal, call)),
                    _ => None,
                };
                if let Some(open) = open {
                    let Some(updates) = call_updates(&deps.store, &deps.transcript, deps.lanes, id, rev, vec![open], ctl).await? else { return Ok(None) };
                    for update in updates.iter().filter(|update| super::seams::updates(&stored, update)).cloned().collect::<Vec<_>>() {
                        merge_stored_update(&mut stored, &update);
                    }
                }
                item = Some(stored);
            }
            items.push(self.shown_item(id, item, wanted, turn).await?);
        }
        Ok(Some(items))
    }

    /// Takes the item `wanted` names among `stored`, the items of the next record, when it names it more surely than the one held.
    fn name_among(&self, id: &ThreadId, named: &mut NamedItem, stored: Vec<StoredItem>, wanted: &ItemId, turn: Option<&TurnId>) {
        // Named as the client is shown them, live identities included.
        let mut shown: Vec<ThreadItem> = stored.iter().map(|stored| stored.item.clone()).collect();
        self.open_running(id, shown.iter_mut());
        for (stored, shown) in stored.into_iter().zip(&shown) {
            let Some(way) = named_as(shown, Some(&stored.stored_id), wanted.as_str()).filter(|_| in_turn(shown, turn)) else { continue };
            if named.0.as_ref().is_none_or(|(held, _)| way < *held) {
                named.0 = Some((way, stored));
            }
        }
    }

    /// `stored` as the client is shown it, else the live row `wanted` names.
    async fn shown_item(&self, id: &ThreadId, stored: Option<ThreadItem>, wanted: &ItemId, turn: Option<&TurnId>) -> Result<ThreadItem, CoreError> {
        if let Some(mut item) = stored {
            self.open_running(id, std::iter::once(&mut item));
            state_result_once(&mut item);
            return Ok(item);
        }
        let mut named: Option<(u8, ThreadItem)> = None;
        if let Some(handle) = self.loaded(id) {
            let view = handle.current_view().await;
            for item in view.items.iter().map(Arc::as_ref).filter(|item| is_shown_window_item(item) && in_turn(item, turn)) {
                if let Some(way) = named_as(item, None, wanted.as_str())
                    && named.as_ref().is_none_or(|(held, _)| way < *held)
                {
                    named = Some((way, item.clone()));
                }
            }
        }
        let (_, mut item) = named.ok_or_else(|| CoreError::ItemNotFound { thread_id: id.clone(), item_id: wanted.clone() })?;
        state_result_once(&mut item);
        Ok(item)
    }

    /// The desktop asks after every turn and again while the answer is pending: the answer is in the rows of
    /// the newest turn, so only as much of the history as shows them is read (a busy thread has none to read).
    async fn read_final_answer(&self, id: &ThreadId, p: ThreadFinalAnswerReadParams) -> Result<Reply, CoreError> {
        let mut want = FIRST_TAIL_ROWS;
        loop {
            if self.busy(id) {
                // Still the thread's existence is the history's to say.
                history_tail(&self.deps.store, &self.deps.transcript, self.deps.lanes, id, 1).await?;
                return Ok(Reply::Value(Value::Null));
            }
            let (History { rows, .. }, complete) = history_tail(&self.deps.store, &self.deps.transcript, self.deps.lanes, id, want).await?;
            let shown: Vec<Value> = rows.iter().map(|(item, _)| display_row(item)).collect();
            if complete || holds_final_turn(&shown) {
                // The record's result is the newest ended turn's only when it names that turn.
                let ended = rows.iter().rev().find_map(|(item, _)| matches!(item, ThreadItem::TurnEnd { .. }).then(|| meta(item).turn_id.clone()).flatten());
                let kept = self.stored_fields(id, &["lastHandoff", "lastHandoffTurn", TURN_REQUESTER]).await.unwrap_or_default();
                let names_ended = |turn: Option<&str>| ended.as_ref().is_some_and(|ended| turn == Some(ended.as_str()));
                let result = kept.get("lastHandoff").and_then(Value::as_str).filter(|_| names_ended(kept.get("lastHandoffTurn").and_then(Value::as_str)));
                let mut answer = final_answer(&shown, self.busy(id), p.started_at, result);
                // The session that asked for the ended turn's work relays its answer itself (`requester`); the user's names none.
                let (requested, requester) = turn_requester(&kept);
                if let Some(answer) = answer.as_mut().filter(|_| requester == REQUESTED_BY_SESSION && names_ended(requested)) {
                    answer["requester"] = json!(REQUESTED_BY_SESSION);
                }
                return Ok(Reply::Value(answer.unwrap_or(Value::Null)));
            }
            want = want.saturating_mul(2);
        }
    }

    async fn read_turns(&self, id: &ThreadId, p: ThreadTurnsListParams, cancel: &CancellationToken) -> Result<Reply, CoreError> {
        self.deps.store.unheld(id).await;
        if p.items_view != Some(true)
            && let Some(scan) = read_turn_metadata(&self.deps, id, cancel).await?
        {
            check_turn_read_cancel(cancel)?;
            return turns_page(scan.finish(self.active_turn(id).as_deref()), p);
        }
        check_turn_read_cancel(cancel)?;
        let (store, thread, io_cancel) = (self.deps.store.clone(), id.clone(), cancel.clone());
        let (records, decor) = on_lane_wait(self.deps.lanes.io, cancel, move |lane| store.turn_history_full(lane, &thread, &io_cancel)).await??;
        let (transcript, cpu_cancel) = (self.deps.transcript.clone(), cancel.clone());
        let mut items = on_lane_wait(self.deps.lanes.cpu, cancel, move |lane| {
            let mut rows = Vec::new();
            for (at, record) in records.into_iter().enumerate() {
                check_turn_read_cancel(&cpu_cancel)?;
                decorate(&mut rows, transcript.rows_as(lane, &record, end_of(&decor, at)), decor.get(at));
            }
            Ok::<_, CoreError>(rows.into_iter().map(|(item, _)| item).collect::<Vec<_>>())
        })
        .await??;
        check_turn_read_cancel(cancel)?;
        self.open_running(id, items.iter_mut());
        turns_list(&items, p, self.active_turn(id))
    }

    /// Projects loaded provisional tool-call identities (`call:*` ids and timestamps) onto stored rows so read RPCs
    /// agree with live `item/completed` and transcript units, and marks calls of the active turn open as their live
    /// cards do.
    fn open_running<'a>(&self, id: &ThreadId, items: impl Iterator<Item = &'a mut ThreadItem>) {
        let Some(handle) = self.loaded(id) else { return };
        let view = handle.cell.view.load_full();
        let provisional: std::collections::HashMap<&str, (&ItemId, Option<i64>, Option<i64>)> = view
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { id: live_id, run, meta, .. } if live_id.as_str().starts_with("call:") => {
                    run.call_id.as_deref().filter(|cid| !cid.is_empty()).map(|cid| (cid, (live_id, run.started_at, meta.at)))
                }
                _ => None,
            })
            .collect();
        let active_turn = handle.cell.run.load_full().map(|run| run.turn.as_str().to_owned());
        for item in items {
            if !provisional.is_empty()
                && let ThreadItem::ToolCall { id: item_id, run, meta, .. } = item
                && let Some(&(live_id, started_at, at)) = run.call_id.as_deref().and_then(|cid| provisional.get(cid))
            {
                *item_id = live_id.clone();
                if started_at.is_some() {
                    run.started_at = started_at;
                }
                if at.is_some() {
                    meta.at = at;
                }
            }
            if let Some(turn) = active_turn.as_deref()
                && meta(item).turn_id.as_ref().is_some_and(|of| of.as_str() == turn)
            {
                super::live_end::open_call(item);
            }
        }
    }

    /// Whether the loaded thread is running a turn (`snapshot.busy`); an unloaded one is not.
    fn busy(&self, id: &ThreadId) -> bool {
        self.loaded(id).is_some_and(|handle| handle.cell.view.load_full().state.runtime.as_ref().is_some_and(|runtime| runtime.busy))
    }

    /// The turn the loaded thread's run is in.
    fn active_turn(&self, id: &ThreadId) -> Option<String> {
        self.loaded(id).and_then(|handle| handle.cell.run.load_full().map(|run| run.turn.as_str().to_owned()))
    }

    async fn model_messages_list(&self, id: &ThreadId, p: ThreadModelMessagesListParams) -> Result<Reply, CoreError> {
        let context = super::run::ModelContext {
            store: self.deps.store.clone(),
            sensitive: self.deps.sensitive.clone(),
            lanes: self.deps.lanes,
            thread: id.clone(),
            input: ItemId::from(String::new()),
        };
        let messages: Vec<Value> = context
            .read()
            .await?
            .into_iter()
            .map(|(_, mut message)| {
                mixdog_agent::interrupt::without_recovery_mark(&mut message);
                message
            })
            .collect();
        let start = usize::try_from(p.start).unwrap_or(usize::MAX);
        let rest = messages.get(start..).unwrap_or_default();
        let take = p.limit.map_or(rest.len(), |n| (n as usize).min(rest.len()));
        Ok(Reply::Value(json!({ "messageCount": messages.len(), "messages": rest[..take] })))
    }
}

/// The units of a stored transcript against the log they are read from: every occurrence in log order, read back and
/// read on in pages of every size, over logs of both turn formats.
#[cfg(test)]
mod occurrence_tests {
    use mixdog_core_api::domain::mock::MockOwnership;
    use mixdog_rt::LaneToken;
    use mixdog_rt::LaneTokens;
    use mixdog_store::schema::record::Record;
    use mixdog_store::sqlite::SqliteStore;

    use super::super::seams::CommitRecord;
    use super::super::seams::EncodedRecord;
    use super::super::store::StoreThreads;
    use super::super::transcript::RecordTranscript;
    use super::*;

    const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

    fn commit(value: &Value) -> CommitRecord {
        let record: Record = serde_json::from_value(value.clone()).expect("a record");
        let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encodes"));
        CommitRecord { record: Arc::new(record), encoded }
    }

    /// A thread store over a new data dir, and that dir.
    async fn store(tokens: LaneTokens) -> (Arc<StoreThreads>, tempfile::TempDir) {
        let data = tempfile::tempdir().expect("data dir");
        let root = data.path().to_path_buf();
        let index = LaneToken::submit(tokens.maintenance_io, &CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let threads =
            StoreThreads::over_data_dir(data.path(), index, Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("the thread store");
        (Arc::new(threads), data)
    }

    /// `records` appended to a new log of `thread`: each with the ordinal the log gave it. The writer stays open with
    /// the returned guard.
    async fn written(threads: &Arc<StoreThreads>, tokens: LaneTokens, thread: &str, records: Vec<Value>) -> (Vec<(u64, Value)>, Box<dyn std::any::Any + Send>) {
        let (threads, id) = (threads.clone(), ThreadId::from(thread));
        let session = commit(&json!({"k":"session","v":2,"id":thread,"log_id":LOG_ID,"header":{"inline":{"title":"t"}}}));
        LaneToken::submit(tokens.durability_io, &CancellationToken::new(), move |lane| {
            let (mut log, _) = threads.create_log(lane, &id, &session).expect("created");
            let batch: Vec<CommitRecord> = records.iter().map(commit).collect();
            let ordinals = log.commit(lane, &batch).expect("appended");
            let held: Box<dyn std::any::Any + Send> = Box::new(std::sync::Mutex::new(log));
            (ordinals.into_iter().zip(records).collect(), held)
        })
        .expect("lane")
        .await
        .expect("job ran")
    }

    fn started(turn: &str, display_end: bool) -> Value {
        let mut run = json!({"k":"run","rid":turn,"phase":"started","at":1});
        if display_end {
            run["end"] = json!("display");
        }
        run
    }

    /// A reply of `turn` that records the turn's completion on itself, as a turn without a display end stores its end.
    fn reply(iid: &str, turn: &str, elapsed: u64) -> Value {
        let body = json!({"role":"assistant","content":format!("text of {iid}"),"meta":{"transcript":{"completion":{"status":"done","elapsedMs":elapsed}}}});
        json!({"k":"item","iid":iid,"turn":turn,"role":"assistant","form":"message","model":true,"visible":true,"refs":[],"body":{"inline":body}})
    }

    /// The end of `turn` as a display item of its own.
    fn display_end(iid: &str, turn: &str, elapsed: u64) -> Value {
        let row = json!({"kind":"turndone","id":iid,"status":"done","elapsedMs":elapsed,"cause":"message","at":1_700,"toolCalls":3});
        json!({"k":"item","iid":iid,"turn":turn,"form":"display","model":false,"visible":true,"refs":[],"body":{"inline":row}})
    }

    fn compaction(cid: &str, at: i64) -> Value {
        json!({"k":"compacted","cid":cid,"at":at,"dropped_count":0,
            "replacement":{"inline":[{"iid":format!("sum-{cid}"),"body":{"role":"user","content":"summary"}}]}})
    }

    fn silent(cid: &str) -> Value {
        let mut record = compaction(cid, 9);
        record["silent"] = json!(true);
        record
    }

    /// The units the log holds, in its order, read from the records as they were written: what each occurrence is at
    /// its ordinal, with the fields of its record that its items state.
    fn logged(written: &[(u64, Value)]) -> Vec<Value> {
        let mut display_turns: Vec<&str> = Vec::new();
        let mut units = Vec::new();
        for (ordinal, record) in written {
            let items = match record["k"].as_str() {
                Some("run") => {
                    if record["end"] == "display" {
                        display_turns.push(record["rid"].as_str().expect("a run id"));
                    }
                    continue;
                }
                Some("compacted") if record["silent"] == true => continue,
                Some("compacted") => {
                    vec![json!({"type":"contextCompaction","id":format!("divider:{}", record["cid"].as_str().unwrap()),"at":record["at"]})]
                }
                Some("item") if record["form"] == "display" => {
                    let row = &record["body"]["inline"];
                    vec![json!({"type":"turnEnd","id":row["id"],"status":row["status"],"elapsedMs":row["elapsedMs"],"turnId":record["turn"]})]
                }
                Some("item") => {
                    let (iid, turn, body) = (record["iid"].as_str().unwrap(), record["turn"].as_str().unwrap(), &record["body"]["inline"]);
                    let mut items = vec![json!({"type":"agentMessage","id":iid,"text":body["content"],"turnId":turn})];
                    // The completion a message records is its turn's end only where the turn names no display end.
                    if !display_turns.contains(&turn) {
                        let done = &body["meta"]["transcript"]["completion"];
                        items.push(json!({"type":"turnEnd","id":format!("{iid}:2"),"status":done["status"],"elapsedMs":done["elapsedMs"],"turnId":turn}));
                    }
                    items
                }
                other => panic!("no unit stated for {other:?}"),
            };
            let name = items[0]["id"].as_str().unwrap().to_owned();
            let name = if record["k"] == "item" { record["iid"].as_str().unwrap().to_owned() } else { name };
            units.push(json!({"ordinal":ordinal,"position":format!("h1:0:{name}"),"items":items}));
        }
        units
    }

    /// The same fields of the units a read answered.
    fn shown(units: &[StoredUnit]) -> Vec<Value> {
        units
            .iter()
            .map(|held| {
                assert_eq!(held.to_transcript_unit().ordinal, Some(held.ordinal), "a unit states the ordinal it is held under");
                let items: Vec<Value> = held
                    .items
                    .iter()
                    .map(|item| {
                        let whole = serde_json::to_value(item.as_ref()).expect("an item");
                        let mut stated = json!({"type":whole["type"],"id":whole["id"]});
                        for (key, value) in [("text", &whole["text"]), ("status", &whole["status"]), ("elapsedMs", &whole["elapsedMs"])] {
                            if !value.is_null() && !matches!(item.as_ref(), ThreadItem::ContextCompaction { .. }) {
                                stated[key] = value.clone();
                            }
                        }
                        for key in ["turnId", "at", "detail"] {
                            let value = &whole["meta"][key];
                            let own = match item.as_ref() {
                                ThreadItem::ContextCompaction { .. } => key != "turnId",
                                _ => key == "turnId",
                            };
                            if own && !value.is_null() {
                                stated[key] = value.clone();
                            }
                        }
                        stated
                    })
                    .collect();
                json!({"ordinal":held.ordinal,"position":held.position.as_ref(),"items":items})
            })
            .collect()
    }

    struct Reader {
        store: Arc<dyn ThreadStore>,
        tokens: LaneTokens,
        id: ThreadId,
    }

    impl Reader {
        async fn read(&self, at: PageAt, records: usize) -> Units {
            let transcript: Arc<dyn Transcript> = Arc::new(RecordTranscript::new());
            let lanes = SessionLanes { cpu: self.tokens.cpu_interactive, io: self.tokens.interactive_io, durability: self.tokens.durability_io };
            let ctl = ReadCtl::untraced(CancellationToken::new());
            transcript_units(&self.store, &transcript, lanes, &self.id, at, records, &ctl).await.expect("a read").expect("a page the store places")
        }

        /// Every unit, oldest first, read back from the newest in pages of `size`, each from the oldest position held.
        async fn back(&self, size: usize) -> Vec<Value> {
            let mut page = self.read(PageAt::Newest, size).await;
            let mut all = shown(&page.units);
            while !page.reaches_start {
                let from = all[0]["position"].as_str().expect("a position").to_owned();
                page = self.read(PageAt::Before(from.clone()), size).await;
                let mut older = shown(&page.units);
                assert_eq!(older.pop().map(|named| named["position"].clone()), Some(json!(from)), "a page read back from a position ends with it");
                assert!(older.len() <= size);
                older.append(&mut all);
                all = older;
            }
            all
        }

        /// Every unit, oldest first, read on from the oldest in pages of `size`, each from the newest position held.
        async fn on(&self, size: usize) -> Vec<Value> {
            let mut page = self.read(PageAt::Oldest, size).await;
            let mut all = shown(&page.units);
            while !page.reaches_end {
                let from = all.last().expect("a unit")["position"].as_str().expect("a position").to_owned();
                page = self.read(PageAt::After(from.clone()), size).await;
                let mut newer = shown(&page.units);
                assert_eq!(newer.first().map(|named| named["position"].clone()), Some(json!(from)), "a page read on from a position starts with it");
                newer.remove(0);
                assert!(newer.len() <= size);
                all.append(&mut newer);
            }
            all
        }
    }

    /// `records` written as a log and read as units in both directions, in pages of every size and from every
    /// position: always the units the log holds, in its order. Answers those units.
    async fn paged(thread: &str, records: Vec<Value>) -> Vec<Value> {
        let tokens = mixdog_rt::testing::tokens();
        let (threads, _data) = store(tokens).await;
        let (written, _log) = written(&threads, tokens, thread, records).await;
        let want = logged(&written);
        let reader = Reader { store: threads.clone(), tokens, id: ThreadId::from(thread) };
        for size in 1..=want.len() + 1 {
            assert_eq!(reader.back(size).await, want, "read back in pages of {size}");
            assert_eq!(reader.on(size).await, want, "read on in pages of {size}");
        }
        // Every position is a cursor both ways: the unit alone, then with its neighbours.
        for (at, unit) in want.iter().enumerate() {
            let position = unit["position"].as_str().expect("a position").to_owned();
            for (page, held) in [
                (reader.read(PageAt::Before(position.clone()), 0).await, &want[at..=at]),
                (reader.read(PageAt::After(position.clone()), 0).await, &want[at..=at]),
                (reader.read(PageAt::Before(position.clone()), 1).await, &want[at.saturating_sub(1)..=at]),
                (reader.read(PageAt::After(position.clone()), 1).await, &want[at..(at + 2).min(want.len())]),
            ] {
                assert_eq!(shown(&page.units), held, "at {position}");
            }
        }
        want
    }

    /// A call's result is on its card whatever lies between the call and the record that stores it: more records
    /// than any page of the read holds, of other turns too. A call of no turn takes the result its run of turn-less
    /// records stores, and none from past the first record of a turn after it. A call no record answers stays open.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_call_takes_its_stored_result_at_any_distance() {
        let tokens = mixdog_rt::testing::tokens();
        let (threads, _data) = store(tokens).await;
        let message = |iid: &str, turn: Option<&str>, body: Value| {
            let mut record = json!({"k":"item","iid":iid,"role":body["role"],"form":"message","model":true,"visible":true,"refs":[],"body":{"inline":body}});
            if let Some(turn) = turn {
                record["turn"] = json!(turn);
            }
            record
        };
        let call = |id: &str| json!({"role":"assistant","content":"","toolCalls":[{"id":id,"name":"read","arguments":{}}]});
        let result = |id: &str, text: &str| json!({"role":"tool","content":text,"toolCallId":id});
        let mut log = vec![
            started("t1", false),
            message("c1", Some("t1"), call("far")),
            message("c2", Some("t1"), call("never")),
            // Calls of no turn, as imported history holds them.
            message("c3", None, call("turnless")),
            message("c4", None, call("cut")),
        ];
        log.extend((0..100).map(|n| message(&format!("n{n}"), None, json!({"role":"user","content":"n"}))));
        log.push(message("r3", None, result("turnless", "the turnless result")));
        log.push(started("t2", false));
        log.extend((0..200).map(|n| reply(&format!("m{n}"), "t2", 1)));
        log.push(message("r1", Some("t1"), result("far", "the far result")));
        // Past the turn that ended the calls' run: another run's.
        log.push(message("r4", None, result("cut", "the cut result")));
        let (_written, _log) = written(&threads, tokens, "calls", log).await;
        let reader = Reader { store: threads.clone(), tokens, id: ThreadId::from("calls") };
        // Each call the units show, with whether its card holds a result and that result holds the stored text.
        let results = |units: &[StoredUnit]| -> Vec<(String, Option<bool>)> {
            units
                .iter()
                .flat_map(|held| held.items.iter())
                .filter_map(|item| match item.as_ref() {
                    ThreadItem::ToolCall { run, .. } => {
                        let call = run.call_id.clone().unwrap_or_default();
                        let stored = format!("the {call} result");
                        let held = run.result.as_ref().map(|result| serde_json::to_string(result).expect("a result").contains(&stored));
                        Some((call, held))
                    }
                    _ => None,
                })
                .collect()
        };
        let want = [("far".to_owned(), Some(true)), ("never".to_owned(), None), ("turnless".to_owned(), Some(true)), ("cut".to_owned(), None)];
        let occurrences = reader.read(PageAt::Oldest, 4).await;
        assert!(!occurrences.reaches_end);
        assert_eq!(results(&occurrences.units), want);
    }

    fn kinds(units: &[Value]) -> Vec<String> {
        units.iter().map(|unit| unit["items"].as_array().unwrap().iter().map(|item| item["type"].as_str().unwrap()).collect::<Vec<_>>().join("+")).collect()
    }

    /// A log written before turns named a display end: each turn's end is the one its message records, and each
    /// divider is a unit at its compaction's record with no detail, as the first unit, as the last, and directly after
    /// another.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_old_log_pages_its_dividers_as_units_and_its_ends_by_the_restore_rule() {
        let log = vec![
            compaction("k0", 10),
            started("t1", false),
            reply("m1", "t1", 5),
            compaction("k1", 11),
            compaction("k2", 12),
            silent("k3"),
            started("t2", false),
            reply("m2", "t2", 6),
            compaction("k4", 13),
        ];
        let units = paged("old", log).await;
        assert_eq!(
            kinds(&units),
            ["contextCompaction", "agentMessage+turnEnd", "contextCompaction", "contextCompaction", "agentMessage+turnEnd", "contextCompaction"]
        );
        assert!(units.iter().all(|unit| unit["items"][0].get("detail").is_none()), "a divider has no detail");
    }

    /// A log whose turns name a display end: the end is the display item's unit, after the turn's output, and the
    /// message shows none of its own though it records a completion; a divider has no detail.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_new_format_log_pages_the_display_end_and_its_dividers() {
        let log = vec![
            compaction("k0", 10),
            started("t1", true),
            reply("m1", "t1", 5),
            display_end("e1", "t1", 7),
            compaction("k1", 11),
            compaction("k2", 12),
            started("t2", true),
            reply("m2", "t2", 6),
            display_end("e2", "t2", 8),
            compaction("k3", 13),
        ];
        let units = paged("new", log).await;
        assert_eq!(
            kinds(&units),
            ["contextCompaction", "agentMessage", "turnEnd", "contextCompaction", "contextCompaction", "agentMessage", "turnEnd", "contextCompaction"]
        );
        assert_eq!(units[2]["items"][0], json!({"type":"turnEnd","id":"e1","status":"done","elapsedMs":7,"turnId":"t1"}));
        assert!(units.iter().all(|unit| unit["items"][0].get("detail").is_none()), "a divider has no detail");
    }

    /// An old thread that gained new turns: each turn is read by the form its own `started` record names, in one log.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_mixed_log_reads_each_turn_by_its_own_format() {
        let log = vec![
            compaction("k0", 10),
            started("t1", false),
            reply("m1", "t1", 5),
            compaction("k1", 11),
            started("t2", true),
            reply("m2", "t2", 6),
            display_end("e2", "t2", 8),
            compaction("k2", 12),
            compaction("k3", 13),
            started("t3", false),
            reply("m3", "t3", 9),
            started("t4", true),
            reply("m4", "t4", 2),
            display_end("e4", "t4", 3),
            compaction("k4", 14),
        ];
        let units = paged("mixed", log).await;
        assert_eq!(
            kinds(&units),
            [
                "contextCompaction",
                "agentMessage+turnEnd",
                "contextCompaction",
                "agentMessage",
                "turnEnd",
                "contextCompaction",
                "contextCompaction",
                "agentMessage+turnEnd",
                "agentMessage",
                "turnEnd",
                "contextCompaction"
            ]
        );
    }

    #[test]
    fn wire_unit_serializes_identically_to_protocol_transcript_unit() {
        let msg = ThreadItem::AgentMessage {
            id: ItemId::from("m1"),
            text: mixdog_protocol::MaybeBlob::Inline("hello world".to_owned()),
            imported_tool_runs: Vec::new(),
            meta: mixdog_protocol::ItemMeta::default(),
        };
        for texts in [Vec::new(), vec![ItemId::from("m1-b")]] {
            let stored = StoredUnit::from_items(7, record_position("m1"), vec![msg.clone()]).taking(texts.clone());
            let owned = stored.to_transcript_unit();
            let wire_bytes = serde_json::to_vec(&stored.wire()).expect("wire unit serializes");
            let owned_bytes = serde_json::to_vec(&owned).expect("protocol unit serializes");
            assert_eq!(wire_bytes, owned_bytes, "WireTranscriptUnit must match TranscriptUnit byte-for-byte");
            assert_eq!(stored.bytes, owned_bytes.len(), "measured bytes match exact JSON byte length");
            assert_eq!(stored.bytes, json_bytes(&owned));
            assert_eq!(owned.texts, texts);
            assert_eq!(stored.into_transcript_unit(), owned, "owned conversion preserves exact TranscriptUnit");
        }
    }
}
