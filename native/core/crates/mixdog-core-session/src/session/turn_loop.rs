//! A turn loop: from the first turn after the session was fully idle to the moment it is fully idle again. The session holds at
//! most one open loop, kept in its header (`turnLoop`) and shown in its runtime section (`turnLoop`):
//! - opens: the first turn admitted while none is open opens it, at that turn's start;
//! - stays open: every turn admitted while it is open joins it, whoever started it; between turns, while work the session
//!   launched holds it (a live lease of its launch provenance: the execution's own, held by whatever runs it until it ends,
//!   then its report's, carried into the owner's queue; the work a pooled worker runs on its assignment included) or an
//!   automatic continuation is owed (a queue entry that runs with no new decision, a completion that will wake a turn
//!   included);
//! - closes: once no turn runs and neither holds it, as of the latest of its turns' ends and its work's settlements; nothing
//!   opens it again, and what is started after it opens a loop of its own.
//!
//! Every stored turn end records its loop's start; the row that closes the loop (that end, or a [`LOOP_DONE`] row when the loop
//! closes between turns) records when it settled. An end stored before loops were recorded carries neither.

use std::collections::HashMap;

use mixdog_core_api::work_provenance::Holding;
use mixdog_core_api::work_provenance::WorkKind;
use mixdog_core_api::work_provenance::WorkState;
use mixdog_protocol::ThreadItem;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// The key of a turn end and of a [`LOOP_DONE`] row for the start of the first turn of its loop.
pub(crate) const LOOP_STARTED_AT: &str = "loopStartedAt";
/// The key of the row that closes a loop for when it settled.
pub(crate) const LOOP_SETTLED_AT: &str = "loopSettledAt";
/// The key of a turn end for whether its loop stayed open after it.
pub(crate) const BACKGROUND_REMAINING: &str = "backgroundRemaining";
/// The header key, and the runtime section's, of the open loop.
pub(crate) const HEADER_KEY: &str = "turnLoop";
/// The kind of the row that closes a loop between turns.
pub(crate) const LOOP_DONE: &str = "loopdone";
/// The key of the row that closes a loop for the turn that opened it: with the loop's start, it names the loop the row closed. A
/// row stored before it was recorded names the loop by its start alone.
pub(crate) const LOOP_TURN: &str = "loopTurnId";
/// The runtime stage of a worker waiting for execution capacity: its agent shows as queued.
const CAPACITY_WAIT: &str = "resource_wait";

/// The session's open loop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct OpenLoop {
    /// The turn that opened it.
    pub turn: String,
    pub started_at: i64,
    /// The latest of its turns' ends and of the settlements of the work it waited on, never before `started_at`.
    pub settled_at: i64,
    /// The work that held it when it was last written: a reload reads when each of them settled.
    pub work: Vec<String>,
}

impl OpenLoop {
    pub(crate) fn opened(turn: &str, at: i64) -> Self {
        Self { turn: turn.to_owned(), started_at: at, settled_at: at, work: Vec::new() }
    }

    /// Something of the loop ended at `at`: one of its turns, or work it waited on.
    pub(crate) fn ended(&mut self, at: i64) {
        self.settled_at = self.settled_at.max(at);
    }
}

/// The closing a loop is owed until a row carries it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Closing {
    /// The turn whose end closed it opened it too: that end shows the closing, else none does.
    pub opener: bool,
    pub turn: String,
    pub started_at: i64,
    pub settled_at: i64,
}

impl Closing {
    pub(crate) fn of(closed: OpenLoop, opener: bool) -> Self {
        Self { opener, turn: closed.turn, started_at: closed.started_at, settled_at: closed.settled_at }
    }
}

/// What holds an open loop when no turn runs.
#[derive(Debug, Default)]
pub(crate) struct Holds {
    /// The work with a live lease the session launched, or that descends from work it launched.
    pub work: Vec<Holding>,
    /// The queue entries that run with no new decision.
    pub owed: Vec<String>,
    /// The work whose reports this session's queue holds (counted with `owed`).
    pub queued: Vec<String>,
}

impl Holds {
    pub(crate) fn is_empty(&self) -> bool {
        self.work.is_empty() && self.owed.is_empty()
    }

    pub(crate) fn work_ids(&self) -> Vec<String> {
        self.work.iter().map(|held| held.work.task_id.clone()).collect()
    }
}

/// How a turn's end leaves its loop: the loop's start, and when it settled when the end closed it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct LoopEnd {
    pub started_at: i64,
    pub settled_at: Option<i64>,
}

pub(crate) fn stamp(row: &mut Map<String, Value>, end: LoopEnd) {
    row.insert(LOOP_STARTED_AT.into(), json!(end.started_at));
    row.insert(BACKGROUND_REMAINING.into(), json!(end.settled_at.is_none()));
    if let Some(at) = end.settled_at {
        row.insert(LOOP_SETTLED_AT.into(), json!(at));
    }
}

/// The row `id` that closes a loop between turns.
pub(crate) fn done_row(id: &str, closing: &Closing) -> Value {
    json!({ "kind": LOOP_DONE, "id": id, LOOP_STARTED_AT: closing.started_at, LOOP_SETTLED_AT: closing.settled_at, LOOP_TURN: closing.turn })
}

/// The loop the header keeps open.
pub(crate) fn stored(header: &Header) -> Option<OpenLoop> {
    let stored = header.get(HEADER_KEY)?;
    let started_at = stored.get("startedAt")?.as_i64()?;
    let turn = stored.get("turnId").and_then(Value::as_str).unwrap_or_default().to_owned();
    let settled_at = stored.get("settledAt").and_then(Value::as_i64).unwrap_or(started_at);
    let work = stored.get("work").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    Some(OpenLoop { turn, started_at, settled_at, work })
}

/// The loop the header keeps open, unless `rows` hold the row that closed it (an end carrying its settlement, or a [`LOOP_DONE`]
/// row): the store keeps a prefix of a batch a kill cut, so that row can be stored while the header's letting go of the loop,
/// written after it, is not.
pub(crate) fn kept<'a>(header: &Header, rows: impl IntoIterator<Item = &'a ThreadItem>) -> Option<OpenLoop> {
    let open = stored(header)?;
    let names = |ext: &Map<String, Value>| {
        ext.get(LOOP_STARTED_AT).and_then(Value::as_i64) == Some(open.started_at)
            && ext.get(LOOP_TURN).is_none_or(|turn| turn.as_str() == Some(open.turn.as_str()))
    };
    let closed = |item: &ThreadItem| match item {
        ThreadItem::StatusRow { kind, meta, .. } => kind == LOOP_DONE && names(&meta.ext),
        ThreadItem::TurnEnd { meta, .. } => meta.ext.contains_key(LOOP_SETTLED_AT) && names(&meta.ext),
        _ => false,
    };
    (!rows.into_iter().any(closed)).then_some(open)
}

/// The header change that keeps `open` for a reload, or drops a kept loop once none is open; `None` when the header says so.
pub(crate) fn header_change(header: &Header, open: Option<&OpenLoop>) -> Option<HeaderChange> {
    let Some(open) = open else {
        return header.contains_key(HEADER_KEY).then(|| HeaderChange { unset: vec![HEADER_KEY.into()], ..HeaderChange::default() });
    };
    let value = json!({ "startedAt": open.started_at, "turnId": open.turn, "settledAt": open.settled_at, "work": open.work });
    (header.get(HEADER_KEY) != Some(&value)).then(|| {
        let mut set = Header::new();
        set.insert(HEADER_KEY.into(), value);
        HeaderChange { set, ..HeaderChange::default() }
    })
}

/// The runtime section's `turnLoop` of `open`: its start and first turn, and what holds it by kind, for a label only (the loop
/// is open exactly while the section has it): agents at work, agents waiting to start or for execution capacity (`stage` reads
/// a loaded worker's runtime stage), shell jobs, and reports on their way or continuations owed. Agents count once per worker:
/// follow-ups queued behind a worker's turn are that agent's work, and it waits only when all of its work does.
pub(crate) fn shown(open: &OpenLoop, holds: &Holds, stage: impl Fn(&str) -> Option<String>) -> Value {
    let running = |held: &&Holding| held.running;
    let waiting =
        |held: &Holding| held.work.state == WorkState::Admitted || held.work.worker_session_id.as_deref().and_then(&stage).as_deref() == Some(CAPACITY_WAIT);
    let mut agents: HashMap<&str, bool> = HashMap::new();
    for held in holds.work.iter().filter(running).filter(|held| held.work.kind == WorkKind::AgentTask) {
        let agent = held.work.worker_session_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(&held.work.task_id);
        let waits = waiting(held);
        agents.entry(agent).and_modify(|all| *all &= waits).or_insert(waits);
    }
    let queued = agents.values().filter(|waits| **waits).count();
    let shells = holds.work.iter().filter(running).filter(|held| held.work.kind == WorkKind::ShellJob).count();
    let on_their_way = holds.work.iter().filter(|held| !held.running && !holds.queued.contains(&held.work.task_id)).count();
    let reports = on_their_way + holds.owed.len();
    json!({
        "startedAt": open.started_at,
        "turnId": open.turn,
        "running": agents.len() - queued,
        "queued": queued,
        "shells": shells,
        "reports": reports,
    })
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::ThreadItem;
    use serde_json::Value;
    use serde_json::json;

    use super::*;
    use crate::session::transcript::RowCtx;
    use crate::session::transcript::row_item;

    fn item(row: Value) -> ThreadItem {
        let Value::Object(row) = row else { panic!("a row object") };
        row_item(row, &RowCtx { turn: Some("t1"), message: None, counts_prompt: false, source: None })
    }

    #[test]
    fn an_end_written_before_loops_were_recorded_still_loads() {
        let item = item(json!({ "kind": "turndone", "id": "e1", "status": "done", "elapsedMs": 1200, "at": 5000 }));
        let ThreadItem::TurnEnd { elapsed_ms, meta, .. } = &item else { panic!("a turn end: {item:?}") };
        assert_eq!(*elapsed_ms, 1200);
        assert_eq!((meta.ext.get(LOOP_STARTED_AT), meta.ext.get(BACKGROUND_REMAINING), meta.ext.get(LOOP_SETTLED_AT)), (None, None, None));
        assert_eq!(stored(&Header::new()), None, "a header written before loops were recorded keeps none open");
    }

    #[test]
    fn the_end_that_closes_its_loop_reads_back_its_settlement() {
        let end = |loop_end: LoopEnd| {
            let mut row = Map::new();
            for (key, value) in [("kind", json!("turndone")), ("id", json!("e2")), ("status", json!("done")), ("elapsedMs", json!(300))] {
                row.insert(key.into(), value);
            }
            stamp(&mut row, loop_end);
            let ThreadItem::TurnEnd { meta, .. } = item(Value::Object(row)) else { panic!("a turn end") };
            [LOOP_STARTED_AT, BACKGROUND_REMAINING, LOOP_SETTLED_AT].map(|key| meta.ext.get(key).cloned())
        };
        assert_eq!(end(LoopEnd { started_at: 1000, settled_at: None }), [Some(json!(1000)), Some(json!(true)), None]);
        assert_eq!(end(LoopEnd { started_at: 1000, settled_at: Some(4000) }), [Some(json!(1000)), Some(json!(false)), Some(json!(4000))]);
    }

    #[test]
    fn the_row_that_closes_a_loop_between_turns_reads_back_as_a_status_row() {
        let closing = Closing { opener: false, turn: "t0".into(), started_at: 1000, settled_at: 7000 };
        let ThreadItem::StatusRow { kind, meta, .. } = item(done_row("d1", &closing)) else { panic!("a status row") };
        assert_eq!(kind, LOOP_DONE);
        assert_eq!(
            (meta.ext.get(LOOP_STARTED_AT), meta.ext.get(LOOP_SETTLED_AT), meta.ext.get(LOOP_TURN)),
            (Some(&json!(1000)), Some(&json!(7000)), Some(&json!("t0")))
        );
    }

    /// A header still keeping a loop whose closing row is stored (a kill cut the batch between the two) keeps none; a closing row
    /// of another loop, even one that started at the same moment, leaves it kept.
    #[test]
    fn a_loop_whose_closing_row_is_stored_is_not_kept() {
        let open = OpenLoop::opened("t1", 1000);
        let header = header_change(&Header::new(), Some(&open)).expect("kept").set;
        let closed = |turn: &str| item(done_row("d1", &Closing { opener: false, turn: turn.into(), started_at: 1000, settled_at: 3000 }));
        assert_eq!(kept(&header, &[closed("t0")]), Some(open.clone()));
        assert_eq!(kept(&header, std::iter::empty()), Some(open));
        assert_eq!(kept(&header, &[closed("t0"), closed("t1")]), None);
    }

    /// An end that settled the header's loop is its closing too (a kill cut the batch between the end and the header's letting go of
    /// it): the loop is not kept. An end that left its loop open, or settled another, leaves it kept; an end or a closing row
    /// stored before the opener was recorded names the loop by its start.
    #[test]
    fn a_loop_whose_settling_end_is_stored_is_not_kept() {
        let open = OpenLoop::opened("t1", 1000);
        let header = header_change(&Header::new(), Some(&open)).expect("kept").set;
        let end = |started_at: i64, settled_at: Option<i64>, turn: Option<&str>| {
            let mut row = Map::new();
            for (key, value) in [("kind", json!("turndone")), ("id", json!("e1")), ("status", json!("done")), ("elapsedMs", json!(300))] {
                row.insert(key.into(), value);
            }
            stamp(&mut row, LoopEnd { started_at, settled_at });
            if let Some(turn) = turn {
                row.insert(LOOP_TURN.into(), json!(turn));
            }
            item(Value::Object(row))
        };
        assert_eq!(kept(&header, &[end(1000, None, None)]), Some(open.clone()), "the loop stayed open after it");
        assert_eq!(kept(&header, &[end(1000, Some(4000), Some("t0"))]), Some(open.clone()), "another loop's opener");
        assert_eq!(kept(&header, &[end(900, Some(4000), None)]), Some(open.clone()), "another loop's start");
        assert_eq!(kept(&header, &[end(1000, Some(4000), Some("t1"))]), None);
        assert_eq!(kept(&header, &[end(1000, Some(4000), None)]), None);
        let legacy = json!({ "kind": LOOP_DONE, "id": "d1", LOOP_STARTED_AT: 1000, LOOP_SETTLED_AT: 4000 });
        assert_eq!(kept(&header, &[item(legacy)]), None);
    }

    #[test]
    fn the_header_keeps_the_open_loop_and_drops_it_once_closed() {
        let mut open = OpenLoop::opened("t1", 10);
        open.ended(40);
        open.work = vec!["a1".into()];
        let change = header_change(&Header::new(), Some(&open)).expect("kept");
        let mut header = change.set.clone();
        assert_eq!(stored(&header), Some(open.clone()));
        assert_eq!(header_change(&header, Some(&open)), None, "already kept");
        assert_eq!(header_change(&header, None).map(|change| change.unset), Some(vec![HEADER_KEY.to_owned()]));
        header.shift_remove(HEADER_KEY);
        assert_eq!(header_change(&header, None), None);
    }

    /// A loop's settlement never comes before its start, whatever the clock did.
    #[test]
    fn a_loop_settles_no_earlier_than_it_started() {
        let mut open = OpenLoop::opened("t1", 10_000);
        open.ended(4_000);
        assert_eq!(open.settled_at, 10_000);
    }

    fn agent(task: &str, worker: Option<&str>, state: WorkState) -> Holding {
        let work = mixdog_core_api::work_provenance::LaunchProvenance {
            task_id: task.to_owned(),
            kind: WorkKind::AgentTask,
            origin_thread: "lead".to_owned(),
            turn_id: None,
            tool_call_id: None,
            parent_task_id: None,
            operation: None,
            label: None,
            worker_session_id: worker.map(str::to_owned),
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            host_pid: 0,
            runtime_id: String::new(),
            state,
            admitted_at_ms: 0,
            settled_at_ms: None,
            completion_qid: None,
        };
        Holding { work, running: true, reporting: false }
    }

    /// Follow-ups queued behind a working agent's turn are that agent's work: three agents at work with nine queued sends between
    /// them read three agents, not twelve. A spawn not yet started, and a worker whose only work waits, still read queued.
    #[test]
    fn queued_follow_ups_count_once_with_the_agent_they_wait_on() {
        let mut work = vec![
            agent("send-a", Some("w-a"), WorkState::Running),
            agent("send-b", Some("w-b"), WorkState::Running),
            agent("spawn-c", Some("w-c"), WorkState::Running),
            agent("queued-send-b", Some("w-b"), WorkState::Admitted),
        ];
        work.extend((0..8).map(|n| agent(&format!("queued-send-a{n}"), Some("w-a"), WorkState::Admitted)));
        let open = OpenLoop::opened("t1", 1000);
        let counts = |holds: &Holds| {
            let shown = shown(&open, holds, |_| None);
            [shown["running"].clone(), shown["queued"].clone()]
        };
        assert_eq!(counts(&Holds { work: work.clone(), ..Holds::default() }), [json!(3), json!(0)]);
        work.push(agent("spawn-d", None, WorkState::Admitted));
        work.push(agent("queued-send-e", Some("w-e"), WorkState::Admitted));
        assert_eq!(counts(&Holds { work, ..Holds::default() }), [json!(3), json!(2)]);
    }
}
