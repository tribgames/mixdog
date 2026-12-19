//! `thread/window/set`: the ranges of the transcript a positioned subscription holds, changed at a feed fence.
//!
//! The demand names positions; the pages that resolve them are the stored units every positioned row comes from
//! ([`reads::transcript_units`]). A demand is read in the actor's line of unit reads ([`super::actor`]'s `UnitJob`), the same line
//! that sends each stored record's unit to the subscriptions that hold it: no unit is sent between the read and the
//! grant it makes, so the ranges installed at the fence ([`FeedSource::regrant`]) are exactly the rows
//! `thread/window/changed` carries. A record stored before the read is in it; one stored after is sent behind the
//! fence, by the new grant.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use mixdog_app_protocol::v2::thread::RewindTarget;
use mixdog_app_protocol::v2::thread::ThreadRewindTargetsListParams;
use mixdog_app_protocol::v2::thread::ThreadRewindTargetsListResponse;
use mixdog_app_protocol::v2::thread::ThreadWindowChangedParams;
use mixdog_app_protocol::v2::thread::ThreadWindowSetParams;
use mixdog_app_protocol::v2::thread::WindowAdded;
use mixdog_app_protocol::v2::thread::WindowEdge;
use mixdog_app_protocol::v2::thread::WindowRange;
use mixdog_app_protocol::v2::thread::WindowRangeWant;
use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::feed::FeedSource;
use mixdog_core_api::feed::Grant;
use mixdog_core_api::feed::GrantRange;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ThreadItem;
use serde_json::Value;

use super::SessionDeps;
use super::handle::SessionHandle;
use super::read_trace::ReadCtl;
use super::reads;
use super::reads::StoredUnit;
use super::seams::PageAt;
use super::view::TAIL_RANGE;

/// The newest records a demand for the tail acquires when re-attaching `followTail`.
pub(crate) const TAIL_RECORDS: usize = 64;
/// The most records one wanted range reads on either side of its position (`CURSOR_PAGE_MAX_ROWS`).
const MAX_RECORDS: usize = 512;

pub(crate) const WINDOW_CHANGED: &str = "thread/window/changed";

/// A range the subscription is to hold; `units` when its contents are newly held.
pub(crate) struct Wanted {
    pub range: GrantRange,
    pub units: Option<Vec<StoredUnit>>,
    /// The unit of `units` the range was asked at: it stays whatever is dropped to fit.
    keep: usize,
}

pub(crate) struct Demand {
    pub ranges: Vec<Wanted>,
    pub tail_from: Option<u64>,
}

const SETTLED_CACHE_CAP: usize = 128;

#[derive(Default)]
struct SettledCache {
    generation: u64,
    entries: HashMap<u64, (Arc<StoredUnit>, Arc<StoredUnit>)>,
}

/// The calls of the turns running now, and those of an ended turn whose stored result the record that made them is
/// still to be read with, by call id, as the session's released entries tell them in their order: the one
/// source of how such a call reads in a unit, whichever producer sends it (a snapshot's tail, a record sent to the
/// subscriptions that hold it, a range a demand reads). A call here reads open, or closed with the result shown
/// ahead of its row; a call not here reads as the records store it: with its stored result, or ended without one.
/// A stored result is never held: it is the records' ([`reads::transcript_units`] finds it at any distance), and its call leaves
/// once the record that made it is read with it.
#[derive(Default)]
pub(crate) struct Calls {
    by_id: HashMap<String, Call>,
    /// The results shown ahead of the stored record that made their call, by call id with the call's turn: a record is
    /// shown before it is stored, and a call that ends at once is shown ended in between.
    ahead: HashMap<String, (String, Arc<ThreadItem>)>,
    /// Monotonic overlay generation bumped on every `by_id` state change; invalidates `settled_cache`.
    generation: u64,
    /// Per-generation cache of settled `StoredUnit`s keyed by ordinal and verified by source `Arc::ptr_eq`.
    settled_cache: Mutex<SettledCache>,
}

impl Clone for Calls {
    fn clone(&self) -> Self {
        Self {
            by_id: self.by_id.clone(),
            ahead: self.ahead.clone(),
            generation: self.generation,
            settled_cache: Mutex::new(SettledCache { generation: self.generation, entries: HashMap::new() }),
        }
    }
}

#[derive(Clone)]
struct Call {
    turn: String,
    /// The stored record that made the call.
    record: String,
    /// The result shown ahead of its row; `None` while the call runs.
    ended: Option<Arc<ThreadItem>>,
    /// The call's result is stored: the next read of `record` carries it.
    stored: bool,
}

impl Calls {
    fn invalidate(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        let cache = self.settled_cache.get_mut().unwrap_or_else(PoisonError::into_inner);
        cache.entries.clear();
        cache.generation = self.generation;
    }

    /// The stored record `record` of the running turn `turn` made `call`: closed already when its result was shown
    /// before the record was stored.
    pub fn opened(&mut self, call: &str, turn: &str, record: &str) {
        let ended = self.ahead.remove(call).filter(|(of, _)| of == turn).map(|(_, update)| update);
        self.by_id.insert(call.to_owned(), Call { turn: turn.to_owned(), record: record.to_owned(), ended, stored: false });
        self.invalidate();
    }

    /// `call` of the running turn `turn` ended with the result `update` carries; `stored`: its row is stored, else it
    /// was shown ahead of its row. The record that made the call, when it reads differently for it: a result shown
    /// ahead changes nothing of a stored one, and closes a call whose record is not stored yet once it is.
    pub fn ended(&mut self, call: &str, turn: &str, update: &ThreadItem, stored: bool) -> Option<String> {
        let record = {
            let Some(held) = self.by_id.get_mut(call).filter(|held| held.turn == turn) else {
                if !stored {
                    self.ahead.insert(call.to_owned(), (turn.to_owned(), Arc::new(update.clone())));
                }
                return None;
            };
            if stored {
                held.stored = true;
            } else if held.stored {
                return None;
            } else {
                held.ended = Some(Arc::new(update.clone()));
            }
            held.record.clone()
        };
        self.invalidate();
        Some(record)
    }

    /// `unit` is read as the records store it: each call it shows with its stored result leaves, and each its record
    /// made that it shows no row of.
    pub fn read(&mut self, unit: &StoredUnit) {
        let before = self.by_id.len();
        let closed = |call: &str| {
            unit.items.iter().find_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some(call) => Some(run.result.is_some()),
                _ => None,
            })
        };
        self.by_id.retain(|call, held| !held.stored || !closed(call).unwrap_or_else(|| unit.position.as_ref() == reads::record_position(&held.record)));
        if self.by_id.len() != before {
            self.invalidate();
        }
    }

    /// The turn `turn` ended: its calls no result was stored for (other than calls still in `detached`) read as the
    /// records store them from here on, ended without one. Their records, which read differently for it. A call whose
    /// result is stored stays as it reads until the read of its record that carries the result ([`Self::read`]), and
    /// a detached call stays held until it is settled or released ([`Self::released`]).
    pub fn turn_ended(&mut self, turn: &str, detached: &HashSet<String>) -> Vec<String> {
        self.ahead.retain(|call, (of, _)| of != turn || detached.contains(call.as_str()));
        let mut records = Vec::new();
        self.by_id.retain(|id, call| {
            if call.turn != turn || call.stored || detached.contains(id.as_str()) {
                return true;
            }
            if !records.contains(&call.record) {
                records.push(std::mem::take(&mut call.record));
            }
            false
        });
        if !records.is_empty() {
            self.invalidate();
        }
        records
    }

    /// A detached call's final result is being amended onto its provisional row: hold it closed with `update` until
    /// the read of its record carries the stored amend ([`Self::read`]).
    pub fn settle_detached(&mut self, call: &str, update: &ThreadItem) {
        if let Some(held) = self.by_id.get_mut(call) {
            held.ended = Some(Arc::new(update.clone()));
            held.stored = true;
            self.invalidate();
        }
    }

    /// A call's result was amended onto the log (`Record::Amend`): the next read of its record carries it.
    pub fn amended(&mut self, call: &str) {
        if let Some(held) = self.by_id.get_mut(call) {
            held.stored = true;
            self.invalidate();
        }
    }

    /// A detached call was released ([`super::control::Ctl::Released`]): if no stored result is on its way for it, it
    /// leaves and its record is returned to be read again as ended.
    pub fn released(&mut self, call: &str) -> Option<String> {
        self.ahead.remove(call);
        if self.by_id.get(call).is_some_and(|held| held.stored) {
            return None;
        }
        let record = self.by_id.remove(call).map(|held| held.record);
        if record.is_some() {
            self.invalidate();
        }
        record
    }

    /// No read of a record with its call's stored result is left to wait for: what the positioned subscriptions hold
    /// is read anew from the records (the history was cut, or a read failed and they hold nothing).
    pub fn reread(&mut self) {
        let before = self.by_id.len();
        self.by_id.retain(|_, call| !call.stored);
        if self.by_id.len() != before {
            self.invalidate();
        }
    }

    pub fn is_empty(&self) -> bool {
        self.by_id.is_empty() && self.ahead.is_empty()
    }

    pub fn contains(&self, call: &str) -> bool {
        self.by_id.contains_key(call) || self.ahead.contains_key(call)
    }

    pub fn len(&self) -> usize {
        self.by_id.len() + self.ahead.len()
    }

    #[cfg(test)]
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    fn held(&self, item: &ThreadItem) -> Option<&Call> {
        let ThreadItem::ToolCall { run, .. } = item else { return None };
        // A result the records store is the call's own, whatever was shown ahead of it.
        if run.result.is_some() {
            return None;
        }
        self.by_id.get(run.call_id.as_deref()?)
    }

    fn build_settled(&self, unit: &StoredUnit) -> StoredUnit {
        let mut settled = unit.clone();
        for item in &mut settled.items {
            let Some(call) = self.held(item) else { continue };
            match &call.ended {
                Some(update) => closed_with(Arc::make_mut(item), update),
                None => super::live_end::open_call(Arc::make_mut(item)),
            }
        }
        settled.measure();
        settled
    }

    /// Whether `unit` shows a call held here.
    fn holds_any(&self, unit: &StoredUnit) -> bool {
        !self.by_id.is_empty() && unit.items.iter().any(|item| self.held(item).is_some())
    }

    /// `unit` with each of its calls held here as it stands; `None` when it shows none of them.
    pub fn settled(&self, unit: &StoredUnit) -> Option<StoredUnit> {
        self.holds_any(unit).then(|| self.build_settled(unit))
    }

    /// `unit` with each of its held calls applied, reusing the cached `Arc<StoredUnit>` for this overlay generation.
    pub fn settled_arc(&self, unit: &Arc<StoredUnit>) -> Arc<StoredUnit> {
        if !self.holds_any(unit) {
            return Arc::clone(unit);
        }
        {
            let cache = self.settled_cache.lock().unwrap_or_else(PoisonError::into_inner);
            if cache.generation == self.generation
                && let Some((source, settled)) = cache.entries.get(&unit.ordinal)
                && Arc::ptr_eq(source, unit)
            {
                return Arc::clone(settled);
            }
        }
        let settled = Arc::new(self.build_settled(unit));
        let mut cache = self.settled_cache.lock().unwrap_or_else(PoisonError::into_inner);
        if cache.generation != self.generation || cache.entries.len() >= SETTLED_CACHE_CAP {
            cache.entries.clear();
            cache.generation = self.generation;
        }
        cache.entries.insert(unit.ordinal, (Arc::clone(unit), Arc::clone(&settled)));
        settled
    }
}

/// The stored call `item` closed with the result `update` carries, as a page merges its stored result
/// ([`super::seams::merge_update`]); what `update` states of the live card alone is not the record's.
fn closed_with(item: &mut ThreadItem, update: &ThreadItem) {
    let mut closed = super::seams::merge_update(item, update);
    if let (ThreadItem::ToolCall { run: stored, .. }, ThreadItem::ToolCall { run, .. }) = (&*item, &mut closed) {
        run.live = stored.live;
        run.started_at = stored.started_at;
    }
    *item = closed;
}

fn invalid(path: &str, expected: &str) -> CoreError {
    CoreError::InvalidParams { path: path.into(), expected: expected.into() }
}

pub(crate) fn other_version(expected: u64, actual: impl Into<Arc<str>>) -> CoreError {
    CoreError::PreconditionFailed {
        precondition: mixdog_core_api::error::Precondition::Revision { expected: expected.to_string().into(), actual: actual.into() },
    }
}

fn edge(position: &Option<Arc<str>>) -> WindowEdge {
    match position {
        Some(position) => WindowEdge::Continuation { position: position.to_string() },
        None => WindowEdge::End,
    }
}

/// The ranges of a grant as `thread/window/changed` lists them.
pub(crate) fn wire_ranges(ranges: &[GrantRange]) -> Vec<WindowRange> {
    ranges.iter().map(|range| WindowRange { id: range.id.to_string(), older: edge(&range.older), newer: edge(&range.newer) }).collect()
}

/// Whole units dropped from the far end (`front`: the oldest) until at most `rows` rows are left, never the last unit.
fn trim(units: &mut Vec<StoredUnit>, rows: usize, front: bool) -> bool {
    let mut trimmed = false;
    while units.len() > 1 && units.iter().map(|unit| unit.items.len()).sum::<usize>() > rows.max(1) {
        if front {
            units.remove(0);
        } else {
            units.pop();
        }
        trimmed = true;
    }
    trimmed
}

/// The range `units` make: `None` when there are none.
fn range_of(id: &str, units: &[StoredUnit], reaches_start: bool, reaches_end: bool) -> Option<GrantRange> {
    let (first, last) = units.first().zip(units.last())?;
    let (from, to): (Arc<str>, Arc<str>) = (first.position.clone(), last.position.clone());
    Some(GrantRange {
        id: Arc::from(id),
        first: first.ordinal,
        last: last.ordinal,
        older: (!reaches_start).then(|| from.clone()),
        newer: (!reaches_end).then(|| to.clone()),
        from,
        to,
    })
}

async fn page(deps: &SessionDeps, id: &ThreadId, at: PageAt, records: usize, lineage: u64, ctl: &ReadCtl) -> Result<reads::Units, CoreError> {
    let page = reads::transcript_units(&deps.store, &deps.transcript, deps.lanes, id, at, records.min(MAX_RECORDS), ctl)
        .await?
        .ok_or_else(|| invalid("want", "a position of this thread's history"))?;
    // A page of another history revision is of ranges this grant does not name.
    if page.rev != lineage {
        return Err(other_version(lineage, page.rev.to_string()));
    }
    Ok(page)
}

/// The range around `position`: its record, up to `around.0` rows older and `around.1` rows newer, whole records only.
async fn range(
    deps: &SessionDeps,
    id: &ThreadId,
    name: String,
    position: &str,
    around: (usize, usize),
    lineage: u64,
    ctl: &ReadCtl,
) -> Result<Wanted, CoreError> {
    let (before, after) = around;
    let unknown = || invalid("want", "a position of this thread's history");
    // A record has one position, whichever of its rows the client named.
    let anchor = reads::record_position(reads::history_cursor_iid(position).ok_or_else(unknown)?);
    let older = page(deps, id, PageAt::Before(anchor.clone()), before, lineage, ctl).await?;
    let mut units = older.units;
    // The named record is the page's last, when it shows rows.
    let Some(named) = units.last().filter(|unit| unit.position.as_ref() == anchor.as_str()) else { return Err(unknown()) };
    let (ordinal, rows) = (named.ordinal, named.items.len());
    // The anchor's own rows are held whatever the count: a record travels whole.
    let trimmed = trim(&mut units, before.saturating_add(rows), true);
    let reaches_start = older.reaches_start && !trimmed;
    let keep = units.len() - 1;
    let mut reaches_end = false;
    if after > 0 {
        let newer = page(deps, id, PageAt::After(anchor), after, lineage, ctl).await?;
        let mut more: Vec<StoredUnit> = newer.units.into_iter().filter(|unit| unit.ordinal > ordinal).collect();
        let trimmed = trim(&mut more, after, false);
        reaches_end = newer.reaches_end && !trimmed;
        units.extend(more);
    }
    let range = range_of(&name, &units, reaches_start, reaches_end).ok_or_else(unknown)?;
    Ok(Wanted { range, units: Some(units), keep })
}

/// Worst-case UUID epoch string (36 ASCII bytes) for sizing `thread/window/changed` frames before the fence is minted.
const WORST_CASE_EPOCH: &str = "00000000-0000-0000-0000-000000000000";

fn units_json_bytes(units: &[StoredUnit]) -> usize {
    units.iter().map(|unit| unit.bytes).sum::<usize>() + units.len().saturating_sub(1)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewWindowAdded<'a> {
    range: &'a str,
    units: Vec<reads::WireTranscriptUnit<'a>>,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct PreviewWindowChangedParams<'a> {
    thread_id: &'a ThreadId,
    subscription_id: &'a mixdog_protocol::SubscriptionId,
    #[serde(skip_serializing_if = "Option::is_none")]
    request_id: Option<&'a str>,
    window_version: u64,
    lineage: u64,
    at_feed_position: mixdog_app_protocol::v2::feed::FeedPosition,
    ranges: Vec<WindowRange>,
    removed: Vec<String>,
    added: Vec<PreviewWindowAdded<'a>>,
    follow_tail: bool,
}

fn preview_changed_params<'a>(
    id: &'a ThreadId,
    params: &'a ThreadWindowSetParams,
    held: &Grant,
    demand: &'a Demand,
    include_units: bool,
) -> PreviewWindowChangedParams<'a> {
    let ranges: Vec<GrantRange> = demand.ranges.iter().map(|wanted| wanted.range.clone()).collect();
    let removed = held.ranges.iter().filter(|old| !ranges.iter().any(|range| range.id == old.id)).map(|old| old.id.to_string()).collect();
    let added = demand
        .ranges
        .iter()
        .filter_map(|wanted| {
            let units = wanted.units.as_ref()?;
            Some(PreviewWindowAdded { range: &wanted.range.id, units: if include_units { units.iter().map(StoredUnit::wire).collect() } else { Vec::new() } })
        })
        .collect();
    PreviewWindowChangedParams {
        thread_id: id,
        subscription_id: &params.subscription_id,
        request_id: Some(params.request_id.as_str()),
        window_version: u64::MAX,
        lineage: held.lineage,
        at_feed_position: mixdog_app_protocol::v2::feed::FeedPosition { epoch: FeedEpoch::from(WORST_CASE_EPOCH), seq: u64::MAX },
        ranges: wire_ranges(&ranges),
        removed,
        added,
        follow_tail: demand.tail_from.is_some(),
    }
}

fn preview_frame_len(id: &ThreadId, params: &ThreadWindowSetParams, held: &Grant, feed_id: &FeedId, demand: &Demand, include_units: bool) -> usize {
    let preview = preview_changed_params(id, params, held, demand, include_units);
    let epoch = FeedEpoch::from(WORST_CASE_EPOCH);
    super::frames::frame(&super::frames::Note::new(WINDOW_CHANGED, &preview), feed_id, &epoch, u64::MAX).len()
}

fn drop_one_unit(wanted: &mut Wanted) -> bool {
    let Some(units) = wanted.units.as_mut() else { return false };
    let (cut_older, cut_newer) = if wanted.keep > 0 {
        units.remove(0);
        wanted.keep -= 1;
        (true, false)
    } else if units.len() > 1 {
        units.pop();
        (false, true)
    } else {
        return false;
    };
    let (reaches_start, reaches_end) = (wanted.range.older.is_none() && !cut_older, wanted.range.newer.is_none() && !cut_newer);
    if let Some(range) = range_of(&wanted.range.id, units, reaches_start, reaches_end) {
        wanted.range = range;
    }
    true
}

fn optional_units_bytes(units: &[StoredUnit], keep: usize) -> usize {
    units.get(keep).map_or(0, |anchor| units_json_bytes(units).saturating_sub(anchor.bytes))
}

/// The newly held units, cut to what one `thread/window/changed` frame of `budget` bytes delivers: whole units are
/// dropped from a range's far ends, never the record it was asked at, and the range then says where it continues.
/// Accounts for the exact serialized frame envelope (including `request_id`, `thread_id`, `subscription_id`, `ranges`,
/// `removed`, and feed metadata), reserves every range's mandatory anchor first so an earlier range's optional units
/// never starve a later range's anchor, and verifies the final serialized frame fits `<= budget`.
pub(crate) fn fit_demand(
    id: &ThreadId,
    params: &ThreadWindowSetParams,
    held: &Grant,
    feed_id: &FeedId,
    demand: &mut Demand,
    budget: usize,
) -> Result<(), CoreError> {
    let base_envelope = preview_frame_len(id, params, held, feed_id, demand, false);
    // Pass 1: reserve every range's mandatory anchor unit + envelope bytes before allocating optional units.
    let required_anchor_bytes: usize =
        demand.ranges.iter().filter_map(|wanted| wanted.units.as_ref().and_then(|units| units.get(wanted.keep))).map(|unit| unit.bytes).sum();
    let mut optional_room = budget.saturating_sub(base_envelope.saturating_add(required_anchor_bytes));
    // Pass 2: allocate remaining room to optional units across ranges, keeping every range's anchor intact.
    for wanted in demand.ranges.iter_mut() {
        let Some(units) = wanted.units.as_mut() else { continue };
        let (mut cut_older, mut cut_newer) = (false, false);
        while optional_units_bytes(units, wanted.keep) > optional_room {
            if wanted.keep > 0 {
                units.remove(0);
                wanted.keep -= 1;
                cut_older = true;
            } else if units.len() > 1 {
                units.pop();
                cut_newer = true;
            } else {
                break;
            }
        }
        optional_room = optional_room.saturating_sub(optional_units_bytes(units, wanted.keep));
        let (reaches_start, reaches_end) = (wanted.range.older.is_none() && !cut_older, wanted.range.newer.is_none() && !cut_newer);
        if let Some(range) = range_of(&wanted.range.id, units, reaches_start, reaches_end) {
            wanted.range = range;
        }
    }
    // Pass 3: enforce the exact serialized frame length against `budget` after continuation edges settle.
    while preview_frame_len(id, params, held, feed_id, demand, true) > budget {
        if !demand.ranges.iter_mut().rev().any(drop_one_unit) {
            return Err(invalid("want", "ranges whose records fit one window change"));
        }
    }
    Ok(())
}

/// The ranges `want` asks for, with the contents of those `held` does not hold, all from this one read. `calls`: the
/// running turns' calls as they stood when the read began; the units are fitted as they show them.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn demand(
    deps: &SessionDeps,
    id: &ThreadId,
    held: &Grant,
    params: &ThreadWindowSetParams,
    feed_id: &FeedId,
    calls: &Calls,
    budget: usize,
    ctl: &ReadCtl,
) -> Result<Demand, CoreError> {
    let lineage = held.lineage;
    let request = params.request_id.as_str();
    let want = &params.want;
    let retained = |id: &str| held.ranges.iter().find(|range| &*range.id == id).cloned();
    let mut ranges = Vec::new();
    for (index, wanted) in want.ranges.iter().enumerate() {
        let name = format!("q:{request}:{index}");
        let rows = |rows: &u32| *rows as usize;
        ranges.push(match wanted {
            WindowRangeWant::Retain { id } => {
                Wanted { range: retained(id).ok_or_else(|| invalid("want.ranges", "ids of ranges the subscription holds"))?, units: None, keep: 0 }
            }
            WindowRangeWant::Before { position, rows: before } => range(deps, id, name, position, (rows(before), 0), lineage, ctl).await?,
            WindowRangeWant::After { position, rows: after } => range(deps, id, name, position, (0, rows(after)), lineage, ctl).await?,
            WindowRangeWant::Around { position, before, after } => range(deps, id, name, position, (rows(before), rows(after)), lineage, ctl).await?,
        });
    }
    for position in &want.pinned {
        let name = format!("pin:{position}");
        ranges.push(match retained(&name) {
            Some(range) => Wanted { range, units: None, keep: 0 },
            None => range(deps, id, name, position, (0, 0), lineage, ctl).await?,
        });
    }
    let keeps_tail = held.tail_from.is_some() && ranges.iter().any(|wanted| &*wanted.range.id == TAIL_RANGE);
    let tail_from = match (want.follow_tail, keeps_tail) {
        (true, true) => held.tail_from,
        // The newest records, held from here on as they arrive.
        (true, false) => {
            ranges.retain(|wanted| &*wanted.range.id != TAIL_RANGE);
            let newest = page(deps, id, PageAt::Newest, TAIL_RECORDS, lineage, ctl).await?;
            let from = newest.units.last().map_or(0, |last| last.ordinal + 1);
            if let Some(range) = range_of(TAIL_RANGE, &newest.units, newest.reaches_start, true) {
                let keep = newest.units.len() - 1;
                ranges.push(Wanted { range, units: Some(newest.units), keep });
            }
            Some(from)
        }
        // The tail it followed ends at the last record it was sent; what is stored later is beyond its newer edge.
        (false, true) => {
            if let Some(tail) = ranges.iter_mut().find(|wanted| &*wanted.range.id == TAIL_RANGE) {
                tail.range.newer = Some(tail.range.to.clone());
            }
            None
        }
        (false, false) => None,
    };
    for unit in ranges.iter_mut().filter_map(|wanted| wanted.units.as_mut()).flatten() {
        if let Some(settled) = calls.settled(unit) {
            *unit = settled;
        }
    }
    let mut demand = Demand { ranges, tail_from };
    fit_demand(id, params, held, feed_id, &mut demand, budget)?;
    Ok(demand)
}

/// `thread/window/changed` for the grant `demand` made of `held` at `fence`.
pub(crate) fn changed(
    id: &ThreadId,
    params: &ThreadWindowSetParams,
    held: &Grant,
    demand: Demand,
    version: u64,
    at: &mixdog_core_api::feed::FeedPosition,
) -> ThreadWindowChangedParams {
    let ranges: Vec<GrantRange> = demand.ranges.iter().map(|wanted| wanted.range.clone()).collect();
    let removed = held.ranges.iter().filter(|old| !ranges.iter().any(|range| range.id == old.id)).map(|old| old.id.to_string()).collect();
    let added = demand
        .ranges
        .into_iter()
        .filter_map(|wanted| {
            Some(WindowAdded { range: wanted.range.id.to_string(), units: wanted.units?.into_iter().map(StoredUnit::into_transcript_unit).collect() })
        })
        .collect();
    ThreadWindowChangedParams {
        thread_id: id.clone(),
        subscription_id: params.subscription_id.clone(),
        request_id: Some(params.request_id.clone()),
        window_version: version,
        lineage: held.lineage,
        at_feed_position: mixdog_app_protocol::v2::feed::FeedPosition { epoch: at.epoch.clone(), seq: at.seq },
        ranges: wire_ranges(&ranges),
        removed,
        added,
        follow_tail: demand.tail_from.is_some(),
    }
}

/// Why a requested user-message position is not eligible as an "undo to this point" target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UndoIneligibleReason {
    /// No live committed history row or pending queue entry matches the position.
    NotFound,
    /// The position names a pending (not yet delivered) queue entry.
    PendingQueue,
    /// The row is not a user prompt message (e.g. assistant, tool, or display row).
    NotUserPrompt,
    /// The row is not a visible committed prompt with a live `prompt_occurrences` entry.
    NoLiveOccurrence,
    /// The row has no turn or is not the first model message of its turn.
    NotTurnStart,
    /// The row is a mid-turn steer (`meta.source == "steering"`).
    MidTurnSteer,
    /// The row is a synthetic desktop git request (`\u{2063}git-request:<action>\u{2063}`).
    SyntheticGitRequest,
    /// The row is a group-room message row (`meta.source == "agent-room"` / `meta.room.kind`).
    RoomRow,
    /// The row is a completion wake or runtime/goal/schedule trigger row.
    Wake,
    /// The row is agent-, bot-, or routine-authored.
    AgentAuthored,
    /// The row is marked internal/synthetic or is not an actual human instruction.
    Synthetic,
}

/// The canonical prompt occurrence targeted by an eligible undo read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UndoPromptOccurrence {
    /// Lineage level (`0`: the queried thread; `> 0`: an ancestor base thread).
    pub level: usize,
    /// The thread whose log holds this prompt record.
    pub owner: ThreadId,
    pub ordinal: u64,
    pub iid: mixdog_core_api::ids::ItemId,
    pub turn_id: mixdog_core_api::ids::TurnId,
    /// Canonical prompt text from `prompt_occurrences`.
    pub text: String,
    /// Canonical transcript position (`h1:0:<iid>`).
    pub position: String,
    /// True when compaction archived this prompt out of the model context (still live in history).
    pub archived: bool,
}

/// Positive proof that a turn in the undo suffix never opened a turn review.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UndoNoReviewProof {
    /// Wake turn whose input row did not pre-stamp `checkpointId` (`SessionActor::start_run_read`) and whose
    /// settled `turndone` row (excluding crash-recovery `cause: "restart"`) has no `checkpointId`
    /// (`actor/run_end.rs:236-241`).
    WakeSettledWithoutCheckpoint,
    /// Turn had no user input row and no `checkpointId` stamped on any row.
    NoInputOrCheckpoint,
}

/// Turn-review checkpoint ownership for one distinct turn in the undo suffix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UndoTurnReview {
    /// The turn's review checkpoint id and the thread that owns that checkpoint (for a turn from a
    /// forked ancestor, the ancestor thread rather than the queried child thread).
    Checkpoint { checkpoint_id: String, owner: ThreadId },
    /// Positive proof that the turn never opened a review.
    NoReview(UndoNoReviewProof),
}

/// One distinct turn in the live suffix from the target prompt to the end of history.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UndoSuffixTurn {
    pub turn_id: mixdog_core_api::ids::TurnId,
    pub level: usize,
    pub owner: ThreadId,
    pub first_ordinal: u64,
    pub last_ordinal: u64,
    pub wake: bool,
    pub hidden_input: bool,
    pub review: UndoTurnReview,
}

/// Revision-bound scope token committing to `history_rev`, lineage, target/cut, observed tail,
/// full live suffix (including hidden rows), and per-turn review scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct UndoScopeToken(String);

impl UndoScopeToken {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The complete read-side result for an eligible "undo to this point" target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UndoScope {
    pub thread_id: ThreadId,
    pub history_rev: u64,
    pub observed_tail_ordinal: u64,
    pub occurrence: UndoPromptOccurrence,
    pub cut_ordinal: u64,
    pub cut: mixdog_store::sqlite::rewind::RewindCut,
    pub turns: Vec<UndoSuffixTurn>,
    pub token: UndoScopeToken,
}

/// Result of reading the undo scope for a thread and user-message position.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(clippy::large_enum_variant, reason = "one read's answer, moved out once")]
pub(crate) enum UndoRead {
    Eligible(UndoScope),
    Ineligible(UndoIneligibleReason),
}

/// Derive a turn's default checkpoint id: its trimmed `clientSubmissionId` when present,
/// otherwise the input message's item id.
pub(crate) fn derive_turn_checkpoint_id<'a>(client_submission_id: Option<&'a str>, input_iid: &'a str) -> Option<&'a str> {
    client_submission_id.map(mixdog_js::js_trim).filter(|s| !s.is_empty()).or_else(|| {
        let iid = mixdog_js::js_trim(input_iid);
        (!iid.is_empty()).then_some(iid)
    })
}

/// Typed `meta.transcript.sender` values stamped by agent/bot writers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TranscriptSenderKind {
    Bot,
    Lead,
}

impl TranscriptSenderKind {
    fn parse(raw: &str) -> Option<Self> {
        match mixdog_js::js_trim(raw).to_ascii_lowercase().as_str() {
            "bot" => Some(Self::Bot),
            "lead" => Some(Self::Lead),
            _ => None,
        }
    }
}

fn trimmed_nonempty(s: Option<&str>) -> Option<String> {
    s.map(mixdog_js::js_trim).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn body_of(row: &super::seams::StoredUndoRow) -> &Value {
    match &row.record.body {
        mixdog_store::schema::blob::Slot::Inline(v) => v,
        mixdog_store::schema::blob::Slot::Blob(_) => &Value::Null,
    }
}

fn has_git_request_marker(text: &str) -> bool {
    let trimmed = mixdog_js::js_trim_start(text);
    let Some(rest) = trimmed.strip_prefix("\u{2063}git-request:") else {
        return false;
    };
    let Some((action, _)) = rest.split_once('\u{2063}') else {
        return false;
    };
    !action.is_empty() && !action.contains('\n')
}

fn is_synthetic_git_request(body: &Value, prompt_text: Option<&str>) -> bool {
    if prompt_text.is_some_and(has_git_request_marker) {
        return true;
    }
    if body.pointer("/meta/transcript/displayText").and_then(Value::as_str).is_some_and(has_git_request_marker) {
        return true;
    }
    let content_text = mixdog_store::session_text::session_message_text(body.get("content").unwrap_or(&Value::Null));
    has_git_request_marker(&content_text)
}

fn is_wake_turn_input(body: &Value) -> bool {
    mixdog_protocol::message_class::meta_source(body) == Some("task-notification") || body.pointer("/meta/transcript/consumedExecutionIds").is_some()
}

fn is_wake_target(body: &Value) -> bool {
    is_wake_turn_input(body)
        || mixdog_protocol::message_class::is_goal_prompt(body)
        || mixdog_protocol::message_class::meta_source(body) == Some("schedule-result")
}

fn is_agent_authored(body: &Value) -> bool {
    use mixdog_protocol::message_class::js::truthy;

    let Some(transcript) = body.pointer("/meta/transcript").and_then(Value::as_object) else {
        return false;
    };
    if truthy(transcript.get("fromAgent")) || truthy(transcript.get("routineTrigger")) || truthy(transcript.get("roomRow")) {
        return true;
    }
    if transcript.get("sender").and_then(Value::as_str).and_then(TranscriptSenderKind::parse).is_some() {
        return true;
    }
    if transcript.get("hop").and_then(Value::as_u64).is_some_and(|hop| hop > 0) {
        return true;
    }
    if transcript.get("botChain").and_then(Value::as_array).is_some_and(|chain| !chain.is_empty()) {
        return true;
    }
    false
}

fn check_undo_eligibility(
    row: &super::seams::StoredUndoRow,
    prompt_text: Option<&str>,
    has_earlier_turn_message: bool,
) -> Result<(mixdog_core_api::ids::TurnId, String), UndoIneligibleReason> {
    use mixdog_protocol::message_class::{is_room_row, is_typed, meta_source};
    use mixdog_store::schema::record::Form;

    let body = body_of(row);
    if row.record.form != Form::Message
        || !row.record.model
        || row.record.role.as_ref().map(|r| r.as_str()) != Some("user")
        || body.get("role").and_then(Value::as_str) != Some("user")
    {
        return Err(UndoIneligibleReason::NotUserPrompt);
    }
    if is_room_row(body) || meta_source(body) == Some("agent-room") {
        return Err(UndoIneligibleReason::RoomRow);
    }
    if is_wake_target(body) {
        return Err(UndoIneligibleReason::Wake);
    }
    if meta_source(body) == Some("steering") {
        return Err(UndoIneligibleReason::MidTurnSteer);
    }
    if is_agent_authored(body) {
        return Err(UndoIneligibleReason::AgentAuthored);
    }
    if is_synthetic_git_request(body, prompt_text) {
        return Err(UndoIneligibleReason::SyntheticGitRequest);
    }
    if body.get("internal") == Some(&Value::Bool(true))
        || body.get("synthetic") == Some(&Value::Bool(true))
        || body.pointer("/meta/synthetic") == Some(&Value::Bool(true))
    {
        return Err(UndoIneligibleReason::Synthetic);
    }
    if let Some(src) = meta_source(body)
        && src != "import"
    {
        return Err(UndoIneligibleReason::Synthetic);
    }
    let display_text = trimmed_nonempty(body.pointer("/meta/transcript/displayText").and_then(Value::as_str));
    if !is_typed(body) && !mixdog_store::user_message_kind::is_actual_user_instruction_message(body) {
        let valid_display_only = display_text.as_deref().is_some_and(|text| {
            !mixdog_protocol::text_class::is_internal_transcript_display_text(text) && !mixdog_store::user_message_kind::is_protected_context_user_message(body)
        });
        if !valid_display_only {
            return Err(UndoIneligibleReason::Synthetic);
        }
    }
    let Some(text) = prompt_text.filter(|_| row.visible) else {
        return Err(UndoIneligibleReason::NoLiveOccurrence);
    };
    let Some(turn) = row.record.turn.as_ref().map(|t| t.as_str()).filter(|t| !t.is_empty()) else {
        return Err(UndoIneligibleReason::NotTurnStart);
    };
    if has_earlier_turn_message {
        return Err(UndoIneligibleReason::NotTurnStart);
    }
    Ok((mixdog_core_api::ids::TurnId::from(turn.to_owned()), text.to_owned()))
}

/// Derive a suffix turn's review checkpoint id and owning thread matching `SessionActor::start_run_read`
/// and `SessionActor::run_ended`, or prove that the turn never opened a review.
fn resolve_turn_review(owner: &ThreadId, rows: &[&super::seams::StoredUndoRow]) -> (bool, bool, UndoTurnReview) {
    use mixdog_store::schema::record::Form;

    let input =
        rows.iter().copied().find(|row| row.record.form == Form::Message && row.record.model && row.record.role.as_ref().map(|r| r.as_str()) == Some("user"));
    let hidden_input = input.is_some_and(|row| !row.visible);
    let wake = input.is_some_and(|row| is_wake_turn_input(body_of(row)));

    // 1. Explicit `checkpointId` on a `turndone` display row (including wake turns whose review
    //    opened) or on the turn's message rows.
    let turndone_checkpoint = rows.iter().rev().find_map(|row| {
        let body = body_of(row);
        (row.record.form == Form::Display && body.get("kind").and_then(Value::as_str) == Some("turndone"))
            .then(|| trimmed_nonempty(body.get("checkpointId").and_then(Value::as_str)))
            .flatten()
    });
    let explicit = turndone_checkpoint
        .or_else(|| input.and_then(|row| trimmed_nonempty(body_of(row).pointer("/meta/transcript/checkpointId").and_then(Value::as_str))))
        .or_else(|| rows.iter().find_map(|row| trimmed_nonempty(body_of(row).pointer("/meta/transcript/checkpointId").and_then(Value::as_str))));
    if let Some(checkpoint_id) = explicit {
        return (wake, hidden_input, UndoTurnReview::Checkpoint { checkpoint_id, owner: owner.clone() });
    }

    // 2. Wake turns skip pre-stamping, and turn end always stamps `checkpointId` onto `turndone`
    //    whenever a review opened. A settled non-restart `turndone` row without `checkpointId`
    //    proves no review opened.
    let settled_non_restart_turndone = rows.iter().any(|row| {
        let body = body_of(row);
        row.record.form == Form::Display
            && body.get("kind").and_then(Value::as_str) == Some("turndone")
            && body.get("cause").and_then(Value::as_str) != Some(mixdog_protocol::message_class::RESTART_CAUSE)
    });
    if wake && settled_non_restart_turndone {
        return (wake, hidden_input, UndoTurnReview::NoReview(UndoNoReviewProof::WakeSettledWithoutCheckpoint));
    }

    // 3. Shared fallback derivation (`derive_turn_checkpoint_id`): `clientSubmissionId`, else `input_iid`.
    if let Some(input) = input {
        let derived =
            derive_turn_checkpoint_id(body_of(input).pointer("/meta/transcript/clientSubmissionId").and_then(Value::as_str), input.record.iid.as_str());
        if let Some(checkpoint_id) = derived {
            return (wake, hidden_input, UndoTurnReview::Checkpoint { checkpoint_id: checkpoint_id.to_owned(), owner: owner.clone() });
        }
    }

    (wake, hidden_input, UndoTurnReview::NoReview(UndoNoReviewProof::NoInputOrCheckpoint))
}

fn collect_suffix_turns(suffix: &[super::seams::StoredUndoRow]) -> Vec<UndoSuffixTurn> {
    let mut order: Vec<(String, String)> = Vec::new();
    let mut grouped: HashMap<(String, String), Vec<&super::seams::StoredUndoRow>> = HashMap::new();
    for row in suffix {
        let Some(turn) = row.record.turn.as_ref().map(|t| t.as_str()).filter(|t| !t.is_empty()) else {
            continue;
        };
        let key = (row.session.as_str().to_owned(), turn.to_owned());
        if !grouped.contains_key(&key) {
            order.push(key.clone());
        }
        grouped.entry(key).or_default().push(row);
    }
    order
        .into_iter()
        .filter_map(|key| {
            let rows = grouped.remove(&key)?;
            let first = rows.first()?;
            let last = rows.last()?;
            let owner = first.session.clone();
            let (wake, hidden_input, review) = resolve_turn_review(&owner, &rows);
            Some(UndoSuffixTurn {
                turn_id: mixdog_core_api::ids::TurnId::from(key.1),
                level: first.level,
                owner,
                first_ordinal: first.ordinal,
                last_ordinal: last.ordinal,
                wake,
                hidden_input,
                review,
            })
        })
        .collect()
}

fn compute_undo_scope_token(
    thread_id: &ThreadId,
    stored: &super::seams::StoredUndoRead,
    occurrence: &UndoPromptOccurrence,
    cut_ordinal: u64,
    cut: mixdog_store::sqlite::rewind::RewindCut,
    suffix: &[super::seams::StoredUndoRow],
    turns: &[UndoSuffixTurn],
) -> UndoScopeToken {
    use sha2::Digest;

    let mut h = sha2::Sha256::new();
    let put_u64 = |h: &mut sha2::Sha256, v: u64| h.update(v.to_le_bytes());
    let put_bool = |h: &mut sha2::Sha256, v: bool| h.update([u8::from(v)]);
    let put_str = |h: &mut sha2::Sha256, s: &str| {
        h.update((s.len() as u64).to_le_bytes());
        h.update(s.as_bytes());
    };
    let put_opt_u64 = |h: &mut sha2::Sha256, v: Option<u64>| match v {
        Some(n) => {
            h.update([1]);
            h.update(n.to_le_bytes());
        }
        None => h.update([0]),
    };
    let put_opt_str = |h: &mut sha2::Sha256, v: Option<&str>| match v {
        Some(s) => {
            h.update([1]);
            h.update((s.len() as u64).to_le_bytes());
            h.update(s.as_bytes());
        }
        None => h.update([0]),
    };

    put_str(&mut h, "undo-scope:v1");
    put_str(&mut h, thread_id.as_str());
    put_u64(&mut h, stored.history_rev);
    put_opt_u64(&mut h, stored.base_cut);
    put_u64(&mut h, stored.observed_tail_ordinal);

    put_u64(&mut h, stored.lineage.len() as u64);
    for (session, end) in &stored.lineage {
        put_str(&mut h, session.as_str());
        put_opt_u64(&mut h, *end);
    }

    put_u64(&mut h, occurrence.level as u64);
    put_str(&mut h, occurrence.owner.as_str());
    put_u64(&mut h, occurrence.ordinal);
    put_str(&mut h, occurrence.iid.as_str());
    put_str(&mut h, occurrence.turn_id.as_str());
    put_bool(&mut h, occurrence.archived);
    put_str(&mut h, &occurrence.text);

    put_u64(&mut h, cut_ordinal);
    put_u64(&mut h, cut.removed);
    put_u64(&mut h, cut.messages);

    put_u64(&mut h, suffix.len() as u64);
    for row in suffix {
        put_u64(&mut h, row.level as u64);
        put_str(&mut h, row.session.as_str());
        put_u64(&mut h, row.ordinal);
        put_str(&mut h, row.record.iid.as_str());
        put_opt_str(&mut h, row.record.turn.as_ref().map(|t| t.as_str()));
        put_bool(&mut h, row.record.form == mixdog_store::schema::record::Form::Display);
        put_bool(&mut h, row.record.model);
        put_bool(&mut h, row.visible);
        put_bool(&mut h, row.archived);
        put_opt_u64(&mut h, row.amend_ordinal);
        put_u64(&mut h, row.amend_count as u64);
    }

    put_u64(&mut h, turns.len() as u64);
    for turn in turns {
        put_str(&mut h, turn.turn_id.as_str());
        put_u64(&mut h, turn.level as u64);
        put_str(&mut h, turn.owner.as_str());
        put_u64(&mut h, turn.first_ordinal);
        put_u64(&mut h, turn.last_ordinal);
        put_bool(&mut h, turn.wake);
        put_bool(&mut h, turn.hidden_input);
        match &turn.review {
            UndoTurnReview::Checkpoint { checkpoint_id, owner } => {
                h.update([1]);
                put_str(&mut h, checkpoint_id);
                put_str(&mut h, owner.as_str());
            }
            UndoTurnReview::NoReview(proof) => {
                h.update([2]);
                let tag = match proof {
                    UndoNoReviewProof::WakeSettledWithoutCheckpoint => 1u8,
                    UndoNoReviewProof::NoInputOrCheckpoint => 2u8,
                };
                h.update([tag]);
            }
        }
    }

    UndoScopeToken(format!("undo-scope:v1:{:x}", h.finalize()))
}

fn classify_undo_read(thread: &ThreadId, stored: super::seams::StoredUndoRead) -> UndoRead {
    use super::seams::StoredUndoTarget;

    match &stored.target {
        StoredUndoTarget::NotFound => UndoRead::Ineligible(UndoIneligibleReason::NotFound),
        StoredUndoTarget::PendingQueue { .. } => UndoRead::Ineligible(UndoIneligibleReason::PendingQueue),
        StoredUndoTarget::Found { row, prompt_text, has_earlier_turn_message, cut, suffix } => {
            let (turn_id, text) = match check_undo_eligibility(row, prompt_text.as_deref(), *has_earlier_turn_message) {
                Ok(ok) => ok,
                Err(reason) => return UndoRead::Ineligible(reason),
            };
            let occurrence = UndoPromptOccurrence {
                level: row.level,
                owner: row.session.clone(),
                ordinal: row.ordinal,
                iid: mixdog_core_api::ids::ItemId::from(row.record.iid.as_str().to_owned()),
                turn_id,
                text,
                position: reads::record_position(row.record.iid.as_str()),
                archived: row.archived,
            };
            let cut_ordinal = occurrence.ordinal;
            let turns = collect_suffix_turns(suffix);
            let token = compute_undo_scope_token(thread, &stored, &occurrence, cut_ordinal, *cut, suffix, &turns);
            UndoRead::Eligible(UndoScope {
                thread_id: thread.clone(),
                history_rev: stored.history_rev,
                observed_tail_ordinal: stored.observed_tail_ordinal,
                occurrence,
                cut_ordinal,
                cut: *cut,
                turns,
                token,
            })
        }
    }
}

/// Read the undo scope for `(thread, position)` using `deps`, waiting out any rewrite hold first.
pub(crate) async fn read_undo_scope(
    deps: &Arc<SessionDeps>,
    thread: &ThreadId,
    position: &str,
    cancel: &mixdog_rt::CancellationToken,
) -> Result<UndoRead, CoreError> {
    deps.store.unheld(thread).await;
    read_undo_scope_on(&deps.store, deps.lanes, thread, position, cancel).await
}

/// Read the undo scope for `(thread, position)` directly against a [`super::seams::ThreadStore`].
pub(crate) async fn read_undo_scope_on(
    store: &Arc<dyn super::seams::ThreadStore>,
    lanes: super::SessionLanes,
    thread: &ThreadId,
    position: &str,
    cancel: &mixdog_rt::CancellationToken,
) -> Result<UndoRead, CoreError> {
    let (store, thread_id, shown) = (store.clone(), thread.clone(), position.to_owned());
    let stored = mixdog_core_base::support::on_lane_wait(lanes.io, cancel, move |lane| store.undo_history(lane, &thread_id, &shown)).await??;
    Ok(classify_undo_read(thread, stored))
}

impl SessionHandle {
    /// The prompt a client's id names in the stored history, with the id the transcript ends with after a rewind to
    /// it; `None` when no live prompt is named.
    pub(crate) async fn stored_rewind(
        &self,
        shown: &str,
        cancel: &mixdog_rt::CancellationToken,
    ) -> Result<Option<(super::seams::StoredRewind, Option<String>)>, CoreError> {
        let deps = &self.deps;
        deps.store.unheld(&self.id).await;
        let (store, thread, shown) = (deps.store.clone(), self.id.clone(), shown.to_owned());
        let found = mixdog_core_base::support::on_lane_wait(deps.lanes.io, cancel, move |lane| store.rewind_target(lane, &thread, &shown)).await??;
        let Some(stored) = found else { return Ok(None) };
        let previous = match stored.previous.clone() {
            Some(record) => {
                // The record as a page of the log reads it, with where its turn stores its end: a message of a turn
                // whose end is a record of its own shows none. The row a client holds last: a user row shows its
                // submission id.
                let trace = super::read_trace::ReadTrace::begin("thread/rewind/previous", self.id.as_str(), "record".to_owned());
                let ctl = ReadCtl { cancel: cancel.clone(), trace };
                let at = PageAt::Before(reads::record_position(record.iid.as_str()));
                match reads::page(&deps.store, &deps.transcript, deps.lanes, &self.id, at, 0, &ctl).await? {
                    Some(page) => page.rows[page.named_rows.clone()].last().map(|(item, _)| super::transcript::displayed_id(item).to_owned()),
                    // A store that places no page marks no turn's end either.
                    None => {
                        let transcript = deps.transcript.clone();
                        mixdog_core_base::support::on_lane_wait(deps.lanes.cpu, cancel, move |lane| {
                            transcript.rows(lane, &record).last().map(|(item, _)| super::transcript::displayed_id(item).to_owned())
                        })
                        .await?
                    }
                }
            }
            None => None,
        };
        Ok(Some((stored, previous)))
    }

    /// The turns of every stored row a rewind to `stored` removes, older than the rows in view included, each once.
    pub(crate) async fn rewound_turns(&self, stored: &super::seams::StoredRewind, cancel: &mixdog_rt::CancellationToken) -> Result<Vec<String>, CoreError> {
        let deps = &self.deps;
        let (store, thread, iid) = (deps.store.clone(), self.id.clone(), stored.target.iid.clone());
        let read = mixdog_core_base::support::on_lane_wait(deps.lanes.io, cancel, move |lane| store.undo_history(lane, &thread, &iid)).await??;
        let super::seams::StoredUndoTarget::Found { row, suffix, .. } = read.target else { return Err(super::actor::history_conflict()) };
        // Both reads name the same cut of the same history, or the history moved between them.
        if read.history_rev != stored.rev || row.level != stored.target.level || row.ordinal != stored.target.ordinal {
            return Err(super::actor::history_conflict());
        }
        let mut turns: Vec<String> = Vec::new();
        for turn in suffix.iter().filter_map(|row| row.record.turn.as_ref()) {
            if !turns.iter().any(|seen| seen == turn.as_str()) {
                turns.push(turn.as_str().to_owned());
            }
        }
        Ok(turns)
    }

    /// `thread/rewindTargets/list`: the prompts a rewind can name, newest first, from the stored history.
    pub(crate) async fn rewind_targets_list(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let p: ThreadRewindTargetsListParams = serde_json::from_value(req.params.clone()).map_err(|_| invalid("params", "ThreadRewindTargetsListParams"))?;
        let limit = match p.limit {
            None => 50,
            Some(limit) if (1..=200).contains(&limit) => limit as usize,
            Some(_) => return Err(invalid("limit", "1 to 200")),
        };
        let before = match &p.cursor {
            None => None,
            Some(cursor) => {
                Some(cursor.strip_prefix("o:").and_then(|ordinal| ordinal.parse::<u64>().ok()).ok_or_else(|| invalid("cursor", "a cursor of this list"))?)
            }
        };
        let deps = &self.deps;
        deps.store.unheld(&self.id).await;
        let (store, thread) = (deps.store.clone(), self.id.clone());
        // One more than asked says whether more are left.
        let read = mixdog_core_base::support::on_lane_wait(deps.lanes.io, &req.ctx.cancel, move |lane| store.rewind_targets(lane, &thread, before, limit + 1));
        let (_, mut targets) = read.await??;
        let more = targets.len() > limit;
        targets.truncate(limit);
        let next_cursor = targets.last().filter(|_| more).map(|target| format!("o:{}", target.ordinal));
        let data = targets.into_iter().map(|target| RewindTarget { position: reads::record_position(&target.iid), text: target.text }).collect();
        let listed = ThreadRewindTargetsListResponse { data, next_cursor };
        Ok(Reply::Value(serde_json::to_value(listed).unwrap_or(Value::Null)))
    }

    /// `thread/window/set`: asked of the actor, which reads the demand in its line of unit reads and installs it.
    pub(crate) async fn window_set(&self, req: &CoreRequest) -> Result<Reply, CoreError> {
        let params: ThreadWindowSetParams = serde_json::from_value(req.params.clone()).map_err(|_| invalid("params", "ThreadWindowSetParams"))?;
        let sub = SubscriptionId::from(params.subscription_id.as_str());
        let unknown = || invalid("subscriptionId", "a positioned subscription of this thread the caller holds");
        // A subscription is its connection's: no other connection changes what its lane is sent.
        if let mixdog_core_api::call::Caller::Connection(caller) = &req.ctx.caller
            && self.subscriptions.owner(&sub) != Some(*caller)
        {
            return Err(unknown());
        }
        if self.subscriptions.grant(&sub).is_none() {
            return Err(unknown());
        }
        let closing = || CoreError::ThreadClosing { thread_id: self.id.clone() };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.inbox.send(super::actor::Inbox::WindowDemand { params, cancel: req.ctx.cancel.clone(), tx }).await.map_err(|_| closing())?;
        rx.await.map_err(|_| closing())?
    }
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::{ItemId, ItemMeta, ThreadItem, ToolRun};
    use serde_json::json;

    use super::*;

    fn tool_unit(ordinal: u64, id: &str, call_id: &str) -> StoredUnit {
        let item = ThreadItem::ToolCall {
            id: ItemId::from(id),
            name: "read".into(),
            input: json!({ "file_path": "a.rs" }),
            output: None,
            run: Box::new(ToolRun { call_id: Some(call_id.into()), started_at: Some(1_000), ..ToolRun::default() }),
            meta: ItemMeta { at: Some(1_000), ..ItemMeta::default() },
        };
        StoredUnit::from_items(ordinal, format!("h1:0:r{ordinal}"), vec![item])
    }

    fn test_params(request_id: String) -> ThreadWindowSetParams {
        ThreadWindowSetParams {
            thread_id: ThreadId::from("thr_window_fit"),
            subscription_id: mixdog_protocol::SubscriptionId::from("sub_window_fit"),
            request_id,
            base_window_version: 1,
            want: mixdog_app_protocol::v2::thread::WindowWant { ranges: Vec::new(), pinned: Vec::new(), follow_tail: false },
        }
    }

    #[test]
    fn window_fit_refits_after_long_provisional_id_substitution_within_frame_budget() {
        let mut older = tool_unit(1, "r1", "c1");
        if let ThreadItem::ToolCall { input, .. } = Arc::make_mut(&mut older.items[0]) {
            *input = json!({ "file_path": "o".repeat(1_024) });
        }
        older.measure();
        let anchor = tool_unit(2, "r2", "c2");
        let range = range_of("q:req:0", &[older.clone(), anchor.clone()], true, true).expect("range");
        let params = test_params("req".into());
        let held = Grant { version: 1, lineage: 1, ranges: Vec::new(), tail_from: None };
        let feed_id = FeedId::from("feed_window_fit");
        let mut demand = Demand { ranges: vec![Wanted { range, units: Some(vec![older, anchor]), keep: 1 }], tail_from: None };
        let initial_frame = preview_frame_len(&params.thread_id, &params, &held, &feed_id, &demand, true);
        // Budget fits both units before substituting a long opaque provisional call id onto the anchor.
        let budget = initial_frame + 32;
        fit_demand(&params.thread_id, &params, &held, &feed_id, &mut demand, budget).expect("initial fit succeeds with both units");
        assert_eq!(demand.ranges[0].units.as_ref().map(Vec::len), Some(2));

        // Substituting a long opaque `call:*` id grows the anchor past the remaining slack.
        let long_id = format!("call:{}", "x".repeat(512));
        let anchor_unit = &mut demand.ranges[0].units.as_mut().unwrap()[1];
        if let ThreadItem::ToolCall { id, .. } = Arc::make_mut(&mut anchor_unit.items[0]) {
            *id = ItemId::from(long_id.as_str());
        }
        anchor_unit.measure();
        assert!(
            preview_frame_len(&params.thread_id, &params, &held, &feed_id, &demand, true) > budget,
            "substituted long opaque id must exceed pre-refit budget"
        );

        fit_demand(&params.thread_id, &params, &held, &feed_id, &mut demand, budget).expect("refit trims older non-anchor unit instead of exceeding budget");
        let kept = demand.ranges[0].units.as_ref().unwrap();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].ordinal, 2);
        assert!(preview_frame_len(&params.thread_id, &params, &held, &feed_id, &demand, true) <= budget);
        assert!(demand.ranges[0].range.older.is_some(), "dropped older unit must expose continuation edge");
    }

    #[test]
    fn window_fit_refits_exact_envelope_with_7k_request_id_and_46k_unit_under_64k_budget() {
        let budget = 64 << 10;
        let big_request_id = "r".repeat(7 * 1024);
        let range_id = format!("q:{big_request_id}:0");
        let params = test_params(big_request_id);
        let held = Grant { version: 1, lineage: 1, ranges: Vec::new(), tail_from: None };
        let feed_id = FeedId::from("feed_window_7k");

        let make_sized = |ordinal: u64, payload_len: usize| {
            let item = ThreadItem::ToolCall {
                id: ItemId::from(format!("call:synth_{ordinal}")),
                name: "read".into(),
                input: json!({ "payload": "p".repeat(payload_len) }),
                output: None,
                run: Box::new(ToolRun { call_id: Some(format!("c_{ordinal}")), started_at: Some(1_000), ..ToolRun::default() }),
                meta: ItemMeta { at: Some(1_000), ..ItemMeta::default() },
            };
            StoredUnit::from_items(ordinal, format!("h1:0:r{ordinal}"), vec![item])
        };

        // Case 1: 7 KiB request_id (appearing in requestId, ranges[0].id, and added[0].range = ~21 KiB envelope!)
        // + 46 KiB single anchor > 64 KiB budget -> must be refused instead of emitting an oversized frame.
        let anchor_46k = make_sized(2, 46 * 1024);
        let single_range = range_of(&range_id, &[anchor_46k.clone()], true, true).expect("range");
        let mut oversized = Demand { ranges: vec![Wanted { range: single_range, units: Some(vec![anchor_46k]), keep: 0 }], tail_from: None };
        assert!(
            fit_demand(&params.thread_id, &params, &held, &feed_id, &mut oversized, budget).is_err(),
            "46 KiB anchor plus ~21 KiB requestId envelope must be refused under 64 KiB budget"
        );

        // Case 2: 7 KiB request_id (~21 KiB envelope) + 12 KiB older + 36 KiB anchor:
        // together (~69 KiB) they exceed 64 KiB, so fit_demand trims older and emits a frame strictly <= 64 KiB.
        let older_12k = make_sized(1, 12 * 1024);
        let anchor_36k = make_sized(2, 36 * 1024);
        let multi_range = range_of(&range_id, &[older_12k.clone(), anchor_36k.clone()], true, true).expect("range");
        let mut demand = Demand { ranges: vec![Wanted { range: multi_range, units: Some(vec![older_12k, anchor_36k]), keep: 1 }], tail_from: None };
        fit_demand(&params.thread_id, &params, &held, &feed_id, &mut demand, budget).expect("multi-unit demand trims to fit 64 KiB");
        assert_eq!(demand.ranges[0].units.as_ref().map(Vec::len), Some(1));
        assert_eq!(demand.ranges[0].units.as_ref().unwrap()[0].ordinal, 2);
        let actual_frame = super::super::frames::frame(
            &super::super::frames::Note::new(
                WINDOW_CHANGED,
                &changed(
                    &params.thread_id,
                    &params,
                    &held,
                    demand,
                    2,
                    &mixdog_core_api::feed::FeedPosition { epoch: FeedEpoch::from(WORST_CASE_EPOCH), seq: 42 },
                ),
            ),
            &feed_id,
            &FeedEpoch::from(WORST_CASE_EPOCH),
            42,
        );
        assert!(actual_frame.len() <= budget, "emitted frame ({} bytes) must stay <= {budget}", actual_frame.len());
    }

    #[test]
    fn window_fit_reserves_all_anchors_before_earlier_range_optional_units() {
        let budget = 64 << 10;
        let params = test_params("req_multi_range".into());
        let held = Grant { version: 1, lineage: 1, ranges: Vec::new(), tail_from: None };
        let feed_id = FeedId::from("feed_multi_range");

        let make_sized = |ordinal: u64, payload_len: usize| {
            let item = ThreadItem::ToolCall {
                id: ItemId::from(format!("call:synth_{ordinal}")),
                name: "read".into(),
                input: json!({ "payload": "p".repeat(payload_len) }),
                output: None,
                run: Box::new(ToolRun { call_id: Some(format!("c_{ordinal}")), started_at: Some(1_000), ..ToolRun::default() }),
                meta: ItemMeta { at: Some(1_000), ..ItemMeta::default() },
            };
            StoredUnit::from_items(ordinal, format!("h1:0:r{ordinal}"), vec![item])
        };

        let r1_optional_45k = make_sized(1, 45 * 1024);
        let r1_anchor_5k = make_sized(2, 5 * 1024);
        let r2_anchor_20k = make_sized(3, 20 * 1024);

        let range1 = range_of("q:req_multi_range:0", &[r1_optional_45k.clone(), r1_anchor_5k.clone()], true, true).expect("range1");
        let range2 = range_of("q:req_multi_range:1", &[r2_anchor_20k.clone()], true, true).expect("range2");
        let mut demand = Demand {
            ranges: vec![
                Wanted { range: range1, units: Some(vec![r1_optional_45k, r1_anchor_5k]), keep: 1 },
                Wanted { range: range2, units: Some(vec![r2_anchor_20k]), keep: 0 },
            ],
            tail_from: None,
        };

        fit_demand(&params.thread_id, &params, &held, &feed_id, &mut demand, budget).expect("earlier range optional unit must not starve later range anchor");

        let kept1 = demand.ranges[0].units.as_ref().unwrap();
        let kept2 = demand.ranges[1].units.as_ref().unwrap();
        assert_eq!(kept1.len(), 1);
        assert_eq!(kept1[0].ordinal, 2);
        assert!(demand.ranges[0].range.older.is_some(), "dropped 45 KiB optional unit must expose continuation edge");
        assert_eq!(kept2.len(), 1);
        assert_eq!(kept2[0].ordinal, 3);

        let actual_frame = super::super::frames::frame(
            &super::super::frames::Note::new(
                WINDOW_CHANGED,
                &changed(
                    &params.thread_id,
                    &params,
                    &held,
                    demand,
                    2,
                    &mixdog_core_api::feed::FeedPosition { epoch: FeedEpoch::from(WORST_CASE_EPOCH), seq: 42 },
                ),
            ),
            &feed_id,
            &FeedEpoch::from(WORST_CASE_EPOCH),
            42,
        );
        assert!(actual_frame.len() <= budget, "emitted frame ({} bytes) must stay <= {budget}", actual_frame.len());
    }

    /// Defect caught: `Calls::settled` cloned and JSON-serialized held units on every `SessionView::build` even when
    /// neither the source `StoredUnit` nor the call overlay generation had changed.
    #[test]
    fn calls_settled_arc_caches_per_generation_and_skips_unheld_units() {
        let held_unit = Arc::new(tool_unit(10, "call:c1", "c1"));
        let unheld_unit = Arc::new(tool_unit(11, "call:other", "other"));
        let mut calls = Calls::default();

        assert!(Arc::ptr_eq(&calls.settled_arc(&held_unit), &held_unit));
        assert!(Arc::ptr_eq(&calls.settled_arc(&unheld_unit), &unheld_unit));

        calls.opened("c1", "turn-1", "r10");
        let gen1 = calls.generation();
        assert!(Arc::ptr_eq(&calls.settled_arc(&unheld_unit), &unheld_unit), "unheld units never clone or serialize");

        let s1 = calls.settled_arc(&held_unit);
        assert!(!Arc::ptr_eq(&s1, &held_unit));
        assert_eq!(s1.bytes, s1.encoded_bytes());
        let s2 = calls.settled_arc(&held_unit);
        assert!(Arc::ptr_eq(&s1, &s2), "same unit + same generation must reuse cached Arc");

        let mut update = (*held_unit.items[0]).clone();
        if let ThreadItem::ToolCall { run, .. } = &mut update {
            run.result = Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::SharedText::from("done")));
        }
        assert!(calls.ended("c1", "turn-1", &update, false).is_some());
        assert_ne!(calls.generation(), gen1);

        let s3 = calls.settled_arc(&held_unit);
        assert!(!Arc::ptr_eq(&s2, &s3), "generation change must invalidate cached settled unit");
        assert_eq!(s3.bytes, s3.encoded_bytes());
        let s4 = calls.settled_arc(&held_unit);
        assert!(Arc::ptr_eq(&s3, &s4), "new generation must cache again");

        let replacement = Arc::new((*held_unit).clone());
        let s5 = calls.settled_arc(&replacement);
        assert!(!Arc::ptr_eq(&s4, &s5), "distinct source Arc at same ordinal must recompute");

        // A sibling unaffected item inside the same StoredUnit keeps its shared Arc<ThreadItem> on settle.
        let sibling_msg = Arc::new(ThreadItem::AgentMessage {
            id: ItemId::from("m10"),
            text: mixdog_protocol::MaybeBlob::Inline("shared prose".into()),
            imported_tool_runs: Vec::new(),
            meta: ItemMeta::default(),
        });
        let multi = Arc::new(StoredUnit::new(12, "h1:0:r12", vec![Arc::clone(&sibling_msg), Arc::clone(&held_unit.items[0])]));
        let settled_multi = calls.settled_arc(&multi);
        assert!(Arc::ptr_eq(&settled_multi.items[0], &sibling_msg), "untouched sibling item keeps shared Arc on settle");
        assert!(!Arc::ptr_eq(&settled_multi.items[1], &held_unit.items[0]), "held call item is copy-on-write overlaid");

        calls.turn_ended("turn-1", &HashSet::new());
        assert!(Arc::ptr_eq(&calls.settled_arc(&held_unit), &held_unit), "ended turn releases call overlay");
    }
}
