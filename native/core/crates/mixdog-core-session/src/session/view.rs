//! The thread feed's read model (`FeedView`): the acked state as the snapshot shows it. Built
//! by the actor at release and swapped into the feed by pointer (RL §5.1); encoded only on
//! cpu-interactive, single-flighted and cached by the feed (SPEC R4).

use std::sync::Arc;
use std::sync::OnceLock;

use bytes::Bytes;
use mixdog_app_protocol::v2::thread::SnapshotWindow;
use mixdog_app_protocol::v2::thread::StorageState;
use mixdog_app_protocol::v2::thread::ThreadState;
use mixdog_app_protocol::v2::thread::WindowAdded;
use mixdog_app_protocol::v2::thread::WindowEdge;
use mixdog_app_protocol::v2::thread::WindowRange;
use mixdog_core_api::FeedView;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::GrantAsk;
use mixdog_core_api::feed::GrantRange;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::TurnId;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::ItemStatus;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ThreadSummary;
use mixdog_rt::CpuInteractive;
use mixdog_rt::InLane;
use serde::Serialize;

use super::frames::Note;
use super::frames::frame;
use super::reads::StoredUnit;
use super::state::LiveItem;
use super::state::SessionState;

pub(crate) struct SessionView {
    pub feed: FeedId,
    pub summary: Arc<ThreadSummary>,
    pub state: ThreadState,
    /// The UI window, oldest first, and the in-progress items ([`Self::items_of`]).
    pub items: Arc<[Arc<ThreadItem>]>,
    /// Those of `items` that settled ahead of their record.
    settled: Vec<ItemId>,
    pub has_older: bool,
    /// The history revision the window's records belong to: the lineage of a positioned grant.
    pub lineage: u64,
    /// The newest stored records: the rows a positioned snapshot carries.
    pub tail: StoredTail,
    /// Cached worst-case byte length of a positioned snapshot frame without carried units.
    positioned_envelope: OnceLock<usize>,
}

/// The newest stored records as a page of them reads ([`super::reads::transcript_units`]), oldest first.
#[derive(Clone)]
pub(crate) struct StoredTail {
    pub units: Arc<[Arc<StoredUnit>]>,
    /// Records older than `units` are stored.
    pub older: bool,
    /// One past the newest stored record read for the positioned subscriptions: a followed tail holds from here on.
    pub next: u64,
    /// The most bytes a frame of the feed may have and still be delivered.
    pub budget: usize,
}

impl Default for StoredTail {
    fn default() -> Self {
        Self { units: Arc::from(Vec::new()), older: false, next: 0, budget: usize::MAX }
    }
}

/// `thread/snapshot` params and the `thread/read` result (`ThreadReadResponse` shape).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SnapshotParams<'a> {
    pub thread: &'a ThreadSummary,
    pub state: &'a ThreadState,
    pub items: Vec<&'a ThreadItem>,
    pub has_older: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window: Option<SnapshotWindow>,
}

/// Borrowed wire view of [`WindowAdded`] over retained [`StoredUnit`]s (zero `ThreadItem` clones on snapshot encode).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PositionedWindowAdded<'a> {
    range: &'static str,
    units: Vec<super::reads::WireTranscriptUnit<'a>>,
}

/// Borrowed wire view of [`SnapshotWindow`] matching its exact JSON shape.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PositionedSnapshotWindow<'a> {
    window_version: u64,
    lineage: u64,
    ranges: Vec<WindowRange>,
    added: Vec<PositionedWindowAdded<'a>>,
    follow_tail: bool,
}

/// Borrowed wire view of positioned `thread/snapshot` params matching [`SnapshotParams`] byte-for-byte.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PositionedSnapshotParams<'a> {
    thread: &'a ThreadSummary,
    state: &'a ThreadState,
    items: Vec<&'a ThreadItem>,
    has_older: bool,
    window: PositionedSnapshotWindow<'a>,
}

pub(crate) use mixdog_core_api::feed::TAIL_RANGE;

impl SessionView {
    pub fn build(feed: FeedId, summary: Arc<ThreadSummary>, state: &SessionState, storage: StorageState, items: Option<Arc<[Arc<ThreadItem>]>>) -> Self {
        let items = items.unwrap_or_else(|| Self::items_of(state));
        Self {
            feed,
            summary,
            state: state.thread_state(storage),
            items,
            settled: state.window.iter().filter(|row| row.settled).map(|row| row.item.id().clone()).collect(),
            has_older: state.has_older,
            lineage: state.history_rev,
            tail: StoredTail::default(),
            positioned_envelope: OnceLock::new(),
        }
    }

    /// What the running turn shows that no record holds yet.
    fn unrecorded_items(&self) -> Vec<&ThreadItem> {
        // A record's row is its unit's, whatever its status says.
        let in_progress =
            |item: &ThreadItem| matches!(meta(item).status, Some(ItemStatus::InProgress)) && !meta(item).ext.contains_key(super::reads::HISTORY_POSITION);
        self.items.iter().map(|item| item.as_ref()).filter(|item| self.settled.contains(item.id()) || in_progress(item)).collect()
    }

    /// Worst-case encoded byte length of a positioned snapshot frame carrying an empty `tail` range (covering the
    /// JSON-RPC envelope, worst-case `windowVersion`/`seq`/`epoch`, and `at_delivery` retry digits).
    fn positioned_envelope_bytes(&self) -> usize {
        *self.positioned_envelope.get_or_init(|| {
            let window = SnapshotWindow {
                window_version: u64::MAX,
                lineage: self.lineage,
                ranges: vec![WindowRange { id: TAIL_RANGE.into(), older: WindowEdge::End, newer: WindowEdge::End }],
                added: vec![WindowAdded { range: TAIL_RANGE.into(), units: Vec::new() }],
                follow_tail: true,
            };
            let params = SnapshotParams { thread: &self.summary, state: &self.state, items: self.unrecorded_items(), has_older: false, window: Some(window) };
            const OUTER_OVERHEAD: usize = 200;
            super::reads::json_bytes(&params) + super::reads::json_bytes(&self.feed.as_str()) + OUTER_OVERHEAD
        })
    }

    /// The stored records a positioned snapshot of `rows` rows carries: the newest whole records that show at most
    /// that many rows and fit half a frame beside the state (carrying the newest unit alone even above half a frame
    /// so long as the full snapshot still fits the transport frame budget), and whether stored records older than
    /// them exist.
    fn carried(&self, rows: u16) -> (&[Arc<StoredUnit>], bool) {
        let units = &self.tail.units;
        let bounded = self.tail.budget != usize::MAX;
        let envelope = if bounded { self.positioned_envelope_bytes() } else { 0 };
        let end_edge_len = if bounded { super::reads::json_bytes(&WindowEdge::End) } else { 0 };
        let (mut from, mut shown, mut bytes) = (units.len(), 0usize, 0usize);
        while from > 0 {
            let unit = &units[from - 1];
            let comma = usize::from(from < units.len());
            let next_bytes = bytes.saturating_add(unit.bytes).saturating_add(comma);
            let edge_extra = if bounded && (self.tail.older || from > 1) {
                super::reads::json_bytes(&WindowEdge::Continuation { position: unit.position.to_string() }).saturating_sub(end_edge_len)
            } else {
                0
            };
            let fits_frame = !bounded || envelope.saturating_add(next_bytes).saturating_add(edge_extra) <= self.tail.budget;
            let fits = if from == units.len() {
                fits_frame
            } else {
                fits_frame && next_bytes <= self.tail.budget / 2 && shown + unit.items.len() <= usize::from(rows)
            };
            if !fits {
                break;
            }
            shown += unit.items.len();
            bytes = next_bytes;
            from -= 1;
        }
        (&units[from..], self.tail.older || from > 0)
    }

    /// The positioned snapshot's rows and the range that holds them, as of feed seq `at`: the stored records it
    /// carries, as units, and beside them only the output still in progress or settled ahead of its record, whatever the
    /// window asks for. A record's row is an occurrence of the log and reaches the subscription as its unit: a record shown
    /// and not yet stored is in neither, and its unit follows once it is stored.
    fn positioned(&self, rows: u16, at: u64) -> (Vec<&ThreadItem>, bool, PositionedSnapshotWindow<'_>) {
        let (carried, has_older) = self.carried(rows);
        let older = match carried.first() {
            Some(first) if has_older => WindowEdge::Continuation { position: first.position.to_string() },
            _ => WindowEdge::End,
        };
        let held = !carried.is_empty();
        let units: Vec<super::reads::WireTranscriptUnit<'_>> = carried.iter().map(|unit| unit.wire()).collect();
        let window = PositionedSnapshotWindow {
            window_version: at,
            lineage: self.lineage,
            ranges: held.then(|| WindowRange { id: TAIL_RANGE.into(), older, newer: WindowEdge::End }).into_iter().collect(),
            added: held.then_some(PositionedWindowAdded { range: TAIL_RANGE, units }).into_iter().collect(),
            follow_tail: true,
        };
        (self.unrecorded_items(), has_older, window)
    }

    /// Window rows, then the in-progress items (status `inProgress`); a call among these stands above the rows shown after it
    /// with no record, as a client that followed it has it.
    pub fn items_of(state: &SessionState) -> Arc<[Arc<ThreadItem>]> {
        let in_progress = |live: &LiveItem| {
            let mut item = live.item.clone();
            meta_mut(&mut item).status = Some(ItemStatus::InProgress);
            Arc::new(item)
        };
        let mut items = Vec::with_capacity(state.window.len() + state.live.len());
        let mut left: Vec<&LiveItem> = state.live.iter().collect();
        for row in &state.window {
            left.retain(|live| {
                let above = live.place < row.place && matches!(live.item, ThreadItem::ToolCall { .. });
                if above {
                    items.push(in_progress(live));
                }
                !above
            });
            items.push(row.item.clone());
        }
        items.extend(left.into_iter().map(in_progress));
        items.into()
    }

    pub(crate) fn select(&self, window: &Window) -> Vec<&ThreadItem> {
        let all = self.items.iter().map(|item| item.as_ref());
        match window {
            Window::Fixed => all.collect(),
            Window::HeaderOnly => Vec::new(),
            Window::LastItems(n) | Window::Positioned(n) => {
                let skip = self.items.len().saturating_sub(usize::from(*n));
                all.skip(skip).collect()
            }
            Window::LastTurns(n) => {
                let mut turns: Vec<&TurnId> = Vec::new();
                let mut start = self.items.len();
                for (index, item) in self.items.iter().enumerate().rev() {
                    if let Some(turn) = meta(item).turn_id.as_ref()
                        && !turns.contains(&turn)
                    {
                        if turns.len() == usize::from(*n) {
                            break;
                        }
                        turns.push(turn);
                    }
                    start = index;
                }
                all.skip(start).collect()
            }
        }
    }
    fn encode_frame(&self, at: FeedPosition, window: &Window) -> Bytes {
        let note = match window {
            Window::Positioned(rows) => {
                let (items, has_older, window) = self.positioned(*rows, at.seq);
                let params = PositionedSnapshotParams { thread: &self.summary, state: &self.state, items, has_older, window };
                Note::new("thread/snapshot", &params)
            }
            window => return self.encode_rows(&at, window),
        };
        frame(&note, &self.feed, &at.epoch, at.seq)
    }

    /// The snapshot of a window that is not positioned: its rows, less the oldest ones where all of them are more than a
    /// frame may have. A frame over the budget is never delivered: the lane would be recovered by the same frame, over and over.
    fn encode_rows(&self, at: &FeedPosition, window: &Window) -> Bytes {
        let encode = |items: Vec<&ThreadItem>, cut: bool| {
            let has_older = cut || snapshot_has_older(self.has_older, window, items.len(), self.items.len());
            let params = SnapshotParams { thread: &self.summary, state: &self.state, items, has_older, window: None };
            frame(&Note::new("thread/snapshot", &params), &self.feed, &at.epoch, at.seq)
        };
        let whole = encode(self.select(window), false);
        // `at_delivery` may write a longer wait over the encoded one.
        const RETRY_DIGITS: usize = 20;
        let mut over = whole.len().saturating_add(RETRY_DIGITS).saturating_sub(self.tail.budget);
        if over == 0 {
            return whole;
        }
        let mut items = self.select(window);
        let dropped = items.iter().take_while(|item| {
            let more = over > 0;
            over = over.saturating_sub(super::reads::json_bytes(*item) + 1);
            more
        });
        let dropped = dropped.count();
        items.drain(..dropped);
        encode(items, true)
    }
}

/// Whether rows older than the snapshot's exist: the store has rows older than the view (`store_has_older`), or the
/// window sent only the newest `sent` of the view's `held` rows.
pub(crate) fn snapshot_has_older(store_has_older: bool, window: &Window, sent: usize, held: usize) -> bool {
    store_has_older || (matches!(window, Window::LastItems(_) | Window::LastTurns(_) | Window::Positioned(_)) && sent < held)
}

impl FeedView for SessionView {
    fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, window: &Window) -> Bytes {
        self.encode_frame(at, window)
    }

    /// The stored records the positioned snapshot carries, and every record stored after the newest one read: exactly
    /// what the subscription is sent.
    fn first_grant(&self, window: &Window) -> Option<GrantAsk> {
        let Window::Positioned(rows) = window else { return None };
        let (carried, has_older) = self.carried(*rows);
        let ranges: Vec<GrantRange> = carried
            .first()
            .zip(carried.last())
            .map(|(first, last)| {
                let (from, to): (Arc<str>, Arc<str>) = (first.position.clone(), last.position.clone());
                GrantRange {
                    id: Arc::from(TAIL_RANGE),
                    first: first.ordinal,
                    last: last.ordinal,
                    older: has_older.then(|| from.clone()),
                    newer: None,
                    from,
                    to,
                }
            })
            .into_iter()
            .collect();
        let tail_from = ranges.first().map_or(self.tail.next, |range| self.tail.next.max(range.last + 1));
        Some(GrantAsk { lineage: self.lineage, ranges, tail_from: Some(tail_from) })
    }

    /// The window version the shared encoding states is the feed seq: the copy a subscription gets states its own.
    fn at_window_version(&self, frame: Bytes, version: u64) -> Bytes {
        const KEY: &[u8] = b"\"window\":{\"windowVersion\":";
        let Some(key) = frame.windows(KEY.len()).position(|bytes| bytes == KEY) else { return frame };
        let start = key + KEY.len();
        let end = start + frame[start..].iter().take_while(|byte| byte.is_ascii_digit()).count();
        let mut out = Vec::with_capacity(frame.len() + 20);
        out.extend_from_slice(&frame[..start]);
        out.extend_from_slice(version.to_string().as_bytes());
        out.extend_from_slice(&frame[end..]);
        Bytes::from(out)
    }

    /// A thread that is retrying shows the wait left when the snapshot is delivered, not when it was first encoded: the cached bytes
    /// serve every attach at the seq, so each delivery gets a copy with the digits of `retryInMs` set (the frame's size in copying,
    /// nothing in encoding), and only while the view's spinner is `reconnecting`.
    fn at_delivery(&self, frame: Bytes) -> Bytes {
        let reconnecting = self
            .state
            .runtime
            .as_ref()
            .and_then(|runtime| runtime.spinner.as_ref())
            .and_then(|spinner| spinner.get("mode"))
            .and_then(serde_json::Value::as_str)
            == Some("reconnecting");
        if !reconnecting {
            return frame;
        }
        match super::spinner::project_retry_bytes(&frame, super::spinner::core_now_ms()) {
            Some(projected) => Bytes::from(projected),
            None => frame,
        }
    }
}

pub(crate) fn meta(item: &ThreadItem) -> &ItemMeta {
    match item {
        ThreadItem::UserMessage { meta, .. }
        | ThreadItem::AgentMessage { meta, .. }
        | ThreadItem::Reasoning { meta, .. }
        | ThreadItem::ContextCompaction { meta, .. }
        | ThreadItem::SubAgentActivity { meta, .. }
        | ThreadItem::ToolCall { meta, .. }
        | ThreadItem::StatusRow { meta, .. }
        | ThreadItem::TurnEnd { meta, .. }
        | ThreadItem::RoomRow { meta, .. }
        | ThreadItem::AgentJob { meta, .. } => meta,
    }
}

pub(crate) fn meta_mut(item: &mut ThreadItem) -> &mut ItemMeta {
    match item {
        ThreadItem::UserMessage { meta, .. }
        | ThreadItem::AgentMessage { meta, .. }
        | ThreadItem::Reasoning { meta, .. }
        | ThreadItem::ContextCompaction { meta, .. }
        | ThreadItem::SubAgentActivity { meta, .. }
        | ThreadItem::ToolCall { meta, .. }
        | ThreadItem::StatusRow { meta, .. }
        | ThreadItem::TurnEnd { meta, .. }
        | ThreadItem::RoomRow { meta, .. }
        | ThreadItem::AgentJob { meta, .. } => meta,
    }
}

#[cfg(test)]
mod has_older_tests {
    use mixdog_app_protocol::v2::thread::TranscriptUnit;

    use super::*;

    fn stored_unit(ordinal: u64, iid: &str, text: &str, bytes_override: Option<usize>) -> Arc<StoredUnit> {
        let item = ThreadItem::AgentMessage {
            id: mixdog_core_api::ids::ItemId::from(iid),
            text: mixdog_protocol::MaybeBlob::Inline(text.to_owned()),
            imported_tool_runs: Vec::new(),
            meta: ItemMeta::default(),
        };
        let unit = TranscriptUnit { position: super::super::reads::record_position(iid), items: vec![item.clone()], ordinal: Some(ordinal), texts: Vec::new() };
        let exact = serde_json::to_vec(&unit).expect("unit serializes").len();
        assert_eq!(super::super::reads::json_bytes(&unit), exact, "allocation-free counter matches JSON byte length");
        let mut stored = StoredUnit::from_items(ordinal, unit.position, vec![item]);
        assert_eq!(stored.bytes, exact, "shared wire unit counter matches protocol TranscriptUnit JSON byte length");
        if let Some(bytes) = bytes_override {
            stored.bytes = bytes;
        }
        Arc::new(stored)
    }

    fn view_with_tail(units: Vec<Arc<StoredUnit>>, older: bool, budget: usize) -> SessionView {
        let state = SessionState::new(200);
        let summary: ThreadSummary = serde_json::from_value(serde_json::json!({
            "id": "t-1",
            "preview": "",
            "title": "",
            "updatedAt": 0,
            "messageCount": 0,
            "cwd": "",
            "classification": {},
            "projectPath": null,
        }))
        .expect("summary");
        let mut view = SessionView::build(FeedId::from("t-1"), Arc::new(summary), &state, StorageState::Ok, None);
        view.tail = StoredTail { units: Arc::from(units), older, next: 100, budget };
        view
    }

    #[test]
    fn a_window_that_sends_only_the_newest_rows_says_older_ones_exist() {
        // 150 rows held, the newest 32 sent: the 118 above are reachable.
        assert!(snapshot_has_older(false, &Window::LastItems(32), 32, 150));
        assert!(snapshot_has_older(false, &Window::LastTurns(2), 10, 150));
        // Everything held was sent, and the store has nothing older.
        assert!(!snapshot_has_older(false, &Window::LastItems(32), 20, 20));
        // The store's own older rows still count.
        assert!(snapshot_has_older(true, &Window::LastItems(32), 20, 20));
        // A header-only window sends no rows by design.
        assert!(!snapshot_has_older(false, &Window::HeaderOnly, 0, 150));
    }

    #[test]
    fn oversized_newest_unit_is_omitted_so_positioned_snapshot_fits_frame_budget() {
        let budget = 2048;
        let small = stored_unit(1, "u1", "older", Some(100));
        let oversized_text = "x".repeat(budget);
        let oversized = stored_unit(2, "u2", &oversized_text, None);
        let view = view_with_tail(vec![small, oversized.clone()], false, budget);

        let (carried, has_older) = view.carried(50);
        assert!(carried.is_empty(), "oversized newest unit must not overflow frame budget");
        assert!(has_older, "omitted stored units remain reachable as older history");
        let grant = view.first_grant(&Window::Positioned(50)).expect("positioned grant");
        assert!(grant.ranges.is_empty(), "empty carried snapshot installs no range yet");
        assert_eq!(grant.tail_from, Some(100));

        let frame = view.encode_frame(
            FeedPosition { epoch: mixdog_core_api::ids::FeedEpoch::from("0193b2f2-7c1e-7d5a-9d0e-5f3c2a1b4c6d".to_owned()), seq: 7 },
            &Window::Positioned(50),
        );
        assert!(frame.len() <= budget, "fallback snapshot ({}) must fit transport reservation ({budget})", frame.len());
        let parsed: serde_json::Value = serde_json::from_slice(&frame).expect("valid snapshot json");
        assert_eq!(parsed["params"]["hasOlder"], serde_json::json!(true));
        assert_eq!(parsed["params"]["window"]["followTail"], serde_json::json!(true));
        assert_eq!(parsed["params"]["window"]["ranges"], serde_json::json!([]));
        assert_eq!(parsed["params"]["window"]["added"], serde_json::json!([]));

        // Solo oversized unit is also omitted cleanly with has_older = true.
        let solo = view_with_tail(vec![oversized], false, budget);
        let (carried, has_older) = solo.carried(50);
        assert!(carried.is_empty());
        assert!(has_older);
    }

    /// Defect caught: the terminal (`mixdog`), whose window asks for up to 512 rows, was sent nothing for a conversation
    /// whose rows were over the snapshot budget, while the core encoded the same frame again without an end.
    #[test]
    fn a_window_of_rows_over_the_frame_budget_is_sent_its_newest_rows() {
        let budget = 4096;
        let mut view = view_with_tail(Vec::new(), false, budget);
        view.items = (0..40u64).flat_map(|n| stored_unit(n, &format!("i{n}"), &"r".repeat(200), None).items.clone()).collect();
        let snapshot = |view: &SessionView, window: &Window| {
            let frame = view.encode_frame(FeedPosition { epoch: mixdog_core_api::ids::FeedEpoch::from("e".to_owned()), seq: 7 }, window);
            let params = serde_json::from_slice::<serde_json::Value>(&frame).expect("valid snapshot json")["params"].take();
            let ids: Vec<String> = params["items"].as_array().expect("rows").iter().map(|item| item["id"].as_str().expect("id").to_owned()).collect();
            (frame.len(), ids, params["hasOlder"] == serde_json::json!(true))
        };
        for window in [Window::LastItems(512), Window::LastTurns(3), Window::Fixed] {
            let (bytes, ids, older) = snapshot(&view, &window);
            assert!(bytes <= budget && bytes > budget / 2, "{window:?}: {bytes}");
            let newest: Vec<String> = (40 - ids.len()..40).map(|n| format!("i{n}")).collect();
            assert!(ids == newest && older, "{window:?}: {ids:?}");
        }
        let (_, ids, _) = snapshot(&view, &Window::LastItems(3));
        assert_eq!(ids, ["i37", "i38", "i39"], "a window that fits is sent whole");
        view.tail.budget = usize::MAX;
        let (_, ids, older) = snapshot(&view, &Window::LastItems(512));
        assert!(ids.len() == 40 && !older);
    }

    #[test]
    fn positioned_snapshot_wire_matches_protocol_types_byte_for_byte() {
        let units = vec![stored_unit(1, "u1", "first", None), stored_unit(2, "u2", "second", None)];
        let view = view_with_tail(units.clone(), true, 64 << 10);
        let at = FeedPosition { epoch: mixdog_core_api::ids::FeedEpoch::from("0193b2f2-7c1e-7d5a-9d0e-5f3c2a1b4c6d".to_owned()), seq: 42 };
        let borrowed = view.encode_frame(at.clone(), &Window::Positioned(50));
        let protocol_window = SnapshotWindow {
            window_version: at.seq,
            lineage: view.lineage,
            ranges: vec![WindowRange {
                id: TAIL_RANGE.into(),
                older: WindowEdge::Continuation { position: units[0].position.to_string() },
                newer: WindowEdge::End,
            }],
            added: vec![WindowAdded { range: TAIL_RANGE.into(), units: units.iter().map(|u| u.to_transcript_unit()).collect() }],
            follow_tail: true,
        };
        let protocol_params =
            SnapshotParams { thread: &view.summary, state: &view.state, items: view.unrecorded_items(), has_older: true, window: Some(protocol_window) };
        let owned = frame(&Note::new("thread/snapshot", &protocol_params), &view.feed, &at.epoch, at.seq);
        assert_eq!(borrowed, owned, "zero-copy positioned snapshot must serialize byte-for-byte identically to protocol types");
    }
}
