//! The append transaction's answers when it holds several projections of a session at once (the index projector queues
//! every barrier's projection without waiting for the commits before it): a projection is answered once its session's
//! catalog row is written, never with only its frames in, so a list fenced behind it finds the row it made.
#![allow(clippy::disallowed_types, reason = "test-only check of the index writer")]

use serde_json::json;

use super::*;
use crate::message_state::MessageRow;

const SESSION: &str = "sess_plain_1";
const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

fn head(model: &str) -> CatalogHead {
    let mut header = serde_json::Map::new();
    header.insert("model".into(), json!(model));
    header.insert("updatedAt".into(), json!(1000.0));
    header.insert("createdAt".into(), json!(500.0));
    CatalogHead { session: SESSION.into(), log_id: LOG_ID.into(), base_session: None, header: header.into() }
}

fn frame(ordinal: u64, kind: FrameKind) -> ProjectedFrame {
    ProjectedFrame {
        pos: FramePos { ordinal, file_no: 0, offset: ordinal * 10 },
        frame_len: 10,
        kind,
        op: None,
        receipt: None,
        history_rev: ordinal,
        rows: ordinal,
        visible_rows: ordinal,
    }
}

/// A model message row: three index rows.
fn item(ordinal: u64) -> ProjectedFrame {
    let item = frame(
        ordinal,
        FrameKind::Item {
            iid: format!("i{ordinal}"),
            turn: None,
            form: Form::Message,
            model: true,
            visible: true,
            prompt: None,
            msg: Some(MessageRow::of(&json!({"role": "user", "content": format!("text {ordinal}")}))),
            facets: None,
            aliases: Vec::new(),
        },
    );
    assert_eq!(item.rows(), 3, "the bounds below count three rows per item");
    item
}

fn project(w: &mut Writer, frames: Vec<ProjectedFrame>, model: &str) -> oneshot::Receiver<Result<(), DbError>> {
    let (ack, answer) = oneshot::channel();
    w.take(Command::Project { projection: Projection { session: SESSION.into(), frames, head: Arc::new(head(model)) }, ack: Some(ack) });
    answer
}

/// The `model` of the session's list row.
fn listed_model(w: &Writer) -> serde_json::Value {
    let summary: String = w.conn.query_row("SELECT summary FROM sessions WHERE id = ?1", [SESSION], |r| r.get(0)).expect("the row");
    serde_json::from_str::<serde_json::Value>(&summary).expect("json")["model"].clone()
}

/// A writer whose session has its row (`model` "zero") and its first frame in, taking `append_rows` rows per append
/// transaction from then on.
fn writer(dir: &tempfile::TempDir, append_rows: usize) -> Writer {
    // The writer opens only a built index (an empty file is rebuilt from the logs): build the empty one first.
    drop(open_writer(&dir.path().join("i.sqlite"), Some(&runtime_ddl())).expect("index"));
    let mut w = Writer::start(&dir.path().join("i.sqlite")).expect("writer");
    w.conn.pragma_update(None, "synchronous", "OFF").expect("pragma");
    w.take(Command::Upsert { head: Arc::new(head("zero")), dirty: DirtyMark::Set, ack: None });
    let mut started = project(&mut w, vec![frame(0, FrameKind::Session { base: None })], "zero");
    for _ in 0..10 {
        if w.projections.is_empty() && w.upserts.is_empty() {
            break;
        }
        w.append_answered();
    }
    started.try_recv().expect("the session's first projection is answered").expect("committed");
    assert_eq!(listed_model(&w), json!("zero"));
    w.append_rows = append_rows;
    w
}

/// Two projections of one session queued together, the first filling the transaction but for its row: the row is
/// written with the first, which is answered with it, while the second still waits (a later projection of the session
/// does not hold the row back).
#[test]
fn a_projection_is_answered_with_its_row_while_a_later_one_of_its_session_is_still_queued() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, 4);
    let mut one = project(&mut w, vec![item(1)], "one");
    let mut two = project(&mut w, vec![item(2)], "two");
    w.append_answered();
    one.try_recv().expect("the first projection is answered").expect("committed");
    assert_eq!(listed_model(&w), json!("one"), "the first projection was answered before its row was written");
    assert!(two.try_recv().is_err(), "the second projection was answered before its frame went in");
    w.append_answered();
    two.try_recv().expect("the second projection is answered").expect("committed");
    assert_eq!(listed_model(&w), json!("two"));
}

/// Each projection's frame takes a whole transaction, so neither row fits beside it: the frames go in, the projections are
/// not answered, and the transaction that writes the row (from the newer head) answers both.
#[test]
fn a_projection_whose_row_did_not_fit_is_answered_by_the_transaction_that_writes_it() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, 3);
    let mut one = project(&mut w, vec![item(1)], "one");
    let mut two = project(&mut w, vec![item(2)], "two");
    w.append_answered();
    w.append_answered();
    assert!(w.projections.is_empty(), "both frames are in");
    assert!(one.try_recv().is_err(), "the first projection was answered before its row was written");
    assert!(two.try_recv().is_err(), "the second projection was answered before its row was written");
    assert_eq!(listed_model(&w), json!("zero"));
    w.append_answered();
    one.try_recv().expect("the first projection is answered").expect("committed");
    two.try_recv().expect("the second projection is answered").expect("committed");
    assert_eq!(listed_model(&w), json!("two"));
}

/// A catalog row written again with the values it holds changes nothing in the index.
#[test]
fn an_unchanged_catalog_row_is_not_written_again() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, APPEND_ROWS);
    let changes = |w: &Writer| w.conn.query_row("SELECT total_changes()", [], |r| r.get::<_, i64>(0)).expect("changes");
    let before = changes(&w);
    w.take(Command::Upsert { head: Arc::new(head("zero")), dirty: DirtyMark::Keep, ack: None });
    w.append_answered();
    assert_eq!(changes(&w), before, "the unchanged row was rewritten");
    w.take(Command::Upsert { head: Arc::new(head("one")), dirty: DirtyMark::Keep, ack: None });
    w.append_answered();
    assert!(changes(&w) > before, "the changed row was not written");
    assert_eq!(listed_model(&w), json!("one"));
}

/// A fresh projection queued within the window after a commit waits for the rest of it; with no commit before it, or once
/// the window is past, it goes at once.
#[test]
fn a_fresh_projection_after_a_commit_waits_out_the_window() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, APPEND_ROWS);
    let _answer = project(&mut w, vec![item(1)], "one");
    let now = Instant::now();
    assert!(w.held(Some(now), now).is_some_and(|wait| wait <= w.coalesce), "a projection right after a commit was not held");
    assert_eq!(w.held(None, now), None, "a projection with no commit before it was held");
    assert_eq!(w.held(now.checked_sub(w.coalesce), now), None, "a projection past the window was held");
}

/// The row of a projection already answered (queued when its fork view is done) goes at once: a fenced read waits for it.
#[test]
fn a_row_whose_projection_was_answered_is_not_held() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, APPEND_ROWS);
    w.upserts.insert(SESSION.into(), (Arc::new(head("one")), DirtyMark::Keep, Vec::new(), 1));
    let now = Instant::now();
    assert_eq!(w.held(Some(now), now), None, "a view's deferred row was held");
    let _answer = project(&mut w, vec![item(1)], "one");
    assert_eq!(w.held(Some(now), now), None, "a fresh projection held the view's deferred row back");
}

/// A burst larger than one transaction takes is not held, even right after a commit.
#[test]
fn a_burst_beyond_one_transaction_is_not_held() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, APPEND_ROWS);
    let answers: Vec<_> = (1..=(APPEND_ROWS as u64 / 3 + 1)).map(|ordinal| project(&mut w, vec![item(ordinal)], "m")).collect();
    let now = Instant::now();
    assert_eq!(w.held(Some(now), now), None, "{} projections were held", answers.len());
}

/// Projections held by the window still go in when the writer drains, each answered.
#[test]
fn held_projections_are_committed_by_a_drain() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut w = writer(&dir, APPEND_ROWS);
    w.seam = Some(dir.path().to_path_buf());
    w.coalesce = Duration::from_secs(3600);
    let (commands, rx) = mpsc::channel();
    let serving = std::thread::spawn(move || w.run(rx));
    let send = |ordinal: u64| {
        let (ack, answer) = oneshot::channel();
        let projection = Projection { session: SESSION.into(), frames: vec![item(ordinal)], head: Arc::new(head(&format!("m{ordinal}"))) };
        commands.send(Command::Project { projection, ack: Some(ack) }).expect("queued");
        answer
    };
    send(1).blocking_recv().expect("answered").expect("committed");
    let later: Vec<_> = (2..=5).map(send).collect();
    commands.send(Command::Drain).expect("drained");
    for answer in later {
        answer.blocking_recv().expect("answered").expect("committed");
    }
    serving.join().expect("the writer ends");
    let transactions = reconcile_seam::commits(dir.path()).iter().filter(|commit| commit.0 == "serving").count();
    assert_eq!(transactions, 2, "the held projections did not share one transaction");
}
