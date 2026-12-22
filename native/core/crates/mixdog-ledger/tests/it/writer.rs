//! The write side: queued records settle in order and once each, one bad record fails alone,
//! and the price refresh examines only what changed.
#![allow(clippy::disallowed_types, clippy::disallowed_methods, reason = "test fixture I/O; mixdog-store::sqlite has not landed")]

use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_ledger::LedgerError;
use mixdog_ledger::append::MAX_APPEND_ROWS;
use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::db::Connection;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::refresh::Refresh;
use mixdog_ledger::refresh::UsageRefresher;
use mixdog_ledger::repair::Change;
use mixdog_ledger::repair::PriceRequest;
use mixdog_ledger::repair::Priced;
use mixdog_ledger::repair::RepairOptions;
use mixdog_ledger::repair::RepairReport;
use mixdog_ledger::repair::plan_repair;
use mixdog_ledger::writer::UsageWriter;

fn record(id: &str, ts: i64, source: &str, cost: Option<f64>) -> UsageRecord {
    serde_json::from_value(serde_json::json!({
        "id": id, "ts": ts, "day": "2026-01-01", "provider": "p", "model": "m", "kind": "api",
        "sessionId": "s1", "sourceType": "user", "input": 10, "output": 5, "cacheRead": 1, "cacheWrite": 2,
        "costUsd": cost, "costSource": source, "origin": "live", "durationMs": 100
    }))
    .unwrap()
}

fn query<T: rusqlite::types::FromSql>(path: &Path, sql: &str) -> T {
    Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[tokio::test]
async fn queued_records_settle_in_order_once_each_and_a_bad_one_fails_alone() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();

    let mut queued = Vec::new();
    for i in 0..20_i64 {
        // Descending times: the first queued record is the first live one (`liveSince`).
        queued.push((i, writer.record_queued(record(&format!("r{i}"), 2000 - i, "catalog", Some(0.1)))));
    }
    let mut bad = record("bad", 1, "catalog", Some(0.1));
    bad.day = "not-a-day".into();
    let bad = writer.record_queued(bad);
    // A repeat of a stored id is not an error and is not counted twice.
    let repeat = writer.record_queued(record("r3", 1997, "catalog", Some(0.1)));
    writer.settle_writes().await.unwrap();

    // Everything queued before the barrier is committed before it resolves.
    assert_eq!(query::<i64>(&path, "SELECT COUNT(*) FROM usage_events"), 20);
    assert_eq!(query::<String>(&path, "SELECT value FROM metadata WHERE key='liveSince'"), "2000");
    for (_, outcome) in queued {
        outcome.await.unwrap();
    }
    repeat.await.unwrap();
    assert!(matches!(bad.await, Err(LedgerError::Invalid(_))));
}

struct Table {
    revision: Mutex<String>,
    calls: std::sync::atomic::AtomicUsize,
}

impl Pricer for Table {
    fn revision(&self) -> String {
        self.revision.lock().unwrap().clone()
    }

    fn price(&self, _: &PriceRequest) -> mixdog_ledger::Result<Priced> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Priced { cost_usd: Some(1.5), rates: None })
    }
}

#[tokio::test]
async fn the_refresh_reprices_only_what_changed() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    let table = Arc::new(Table { revision: Mutex::new("r1".into()), calls: 0.into() });
    let refresher = UsageRefresher::new(table.clone(), tokens.cpu_bulk);
    let ledger = UsageLedger { writer: writer.clone(), reader: reader.clone(), refresher: refresher.clone() };
    let unpriced = |sql: &str| query::<i64>(&path, sql);
    let open_rows = "SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL";
    let now = 10_000_i64;

    for i in 0..3_i64 {
        writer.record_queued(record(&format!("u{i}"), 100 + i, "unpriced", None)).await.unwrap();
    }
    ledger.writer.settle_writes().await.unwrap();
    let Refresh::Repaired(first) = refresher.refresh(&writer, &reader, now).await.unwrap() else {
        panic!("three unpriced records are examined");
    };
    assert_eq!((first.repriced, first.still_unpriced, first.conflict), (3, 0, false));
    assert_eq!(unpriced(open_rows), 0);

    // Nothing changed under the same table: skipped, whatever the clock.
    assert!(matches!(refresher.refresh(&writer, &reader, now).await.unwrap(), Refresh::Skipped));
    // A new table with nothing unpriced left has nothing to examine either.
    *table.revision.lock().unwrap() = "r2".into();
    assert!(matches!(refresher.refresh(&writer, &reader, now).await.unwrap(), Refresh::Skipped));

    // A record appended later is the only one examined.
    writer.record_queued(record("late", 200, "unpriced", None)).await.unwrap();
    let Refresh::Repaired(next) = refresher.refresh(&writer, &reader, now).await.unwrap() else {
        panic!("the appended record is examined");
    };
    assert_eq!((next.repriced, next.conflict), (1, false));
    assert_eq!(unpriced(open_rows), 0);
}

#[tokio::test]
async fn a_record_written_with_an_earlier_time_after_a_check_is_repriced_by_the_next_refresh() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    let table = Arc::new(Table { revision: Mutex::new("r1".into()), calls: 0.into() });
    let refresher = UsageRefresher::new(table, tokens.cpu_bulk);

    writer.record_queued(record("new", 500, "unpriced", None)).await.unwrap();
    writer.settle_writes().await.unwrap();
    assert!(matches!(refresher.refresh(&writer, &reader, 10_000).await.unwrap(), Refresh::Repaired(_)));

    writer.record_queued(record("older", 50, "unpriced", None)).await.unwrap();
    writer.settle_writes().await.unwrap();
    let Refresh::Repaired(report) = refresher.refresh(&writer, &reader, 10_000).await.unwrap() else {
        panic!("the older record is examined");
    };
    assert_eq!(report.repriced, 1);
    assert_eq!(query::<i64>(&path, "SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL"), 0);
}

#[tokio::test]
async fn the_write_ahead_log_returns_to_its_bound_after_a_burst_even_with_a_reader_in_the_way() {
    let rig = rig();
    rig.writer.record_queued(record("first", TS, "catalog", Some(0.1))).await.unwrap();
    rig.writer.sums_built().await.unwrap();
    let wal = rig.path.with_file_name("ledger.sqlite-wal");
    let len = || std::fs::metadata(&wal).map_or(0, |m| m.len());
    // What the automatic checkpoint keeps the log at: its pages of the file's page size.
    let bound = (query::<i64>(&rig.path, "PRAGMA page_size") * query::<i64>(&rig.path, "PRAGMA wal_autocheckpoint")) as u64;

    // A reader's snapshot held across the burst keeps any checkpoint from finishing.
    let reader = Connection::open(&rig.path).unwrap();
    reader.execute_batch("BEGIN").unwrap();
    reader.query_row("SELECT COUNT(*) FROM usage_events", [], |r| r.get::<_, i64>(0)).unwrap();

    let burst: Vec<_> = (0..600_i64)
        .map(|i| {
            let mut row = record(&format!("b{i}"), TS + 1 + i, "catalog", Some(0.1));
            row.model = format!("{i}-{}", "x".repeat(16_384));
            rig.writer.record_queued(row)
        })
        .collect();
    for write in burst {
        write.await.unwrap();
    }
    assert!(len() > bound, "the burst grew the log past its bound ({} <= {bound})", len());

    // Once the reader lets go, the commits that follow checkpoint the log and the next one truncates it.
    reader.execute_batch("COMMIT").unwrap();
    drop(reader);
    for i in 0..2_i64 {
        rig.writer.record_queued(record(&format!("after{i}"), TS + 10_000 + i, "catalog", Some(0.1))).await.unwrap();
    }
    assert!(len() <= bound, "the log is back within its bound ({} > {bound})", len());
}

#[tokio::test]
async fn the_writer_signals_a_change_once_idle_after_a_commit() {
    use mixdog_ledger::writer::UsageChanged;

    struct Signals(tokio::sync::mpsc::UnboundedSender<()>);
    impl UsageChanged for Signals {
        fn usage_changed(&self) {
            self.0.send(()).unwrap();
        }
    }

    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let (signals, mut told) = tokio::sync::mpsc::unbounded_channel();
    let writer = UsageWriter::open_publishing(tokens.sqlite_writer_thread, tokens.maintenance_io, &path, Arc::new(Signals(signals))).unwrap();

    // Booting is not a change: the first signal is the first record's.
    // A record that was already stored is not a change.
    let first = record("p0", 1_000, "catalog", Some(0.1));
    writer.record_queued(first.clone()).await.unwrap();
    told.recv().await.unwrap();
    writer.record_queued(first).await.unwrap();
    writer.settle_writes().await.unwrap();
    assert!(told.try_recv().is_err(), "a repeated id changes nothing");
    // A new record is.
    writer.record_queued(record("p1", 1_001, "catalog", Some(0.1))).await.unwrap();
    told.recv().await.unwrap();
}

// ---- the ledger's read methods, the queue bound and the refresh's serialization ----

use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::quota::QuotaReading;
use mixdog_ledger::quota::QuotaSample;
use mixdog_ledger::stats::UsageRequestsOptions;
use mixdog_ledger::stats::UsageStatsOptions;
use serde_json::Value;

const TS: i64 = 1_800_000_000_000;

struct Rig {
    _dir: tempfile::TempDir,
    path: std::path::PathBuf,
    writer: Arc<UsageWriter>,
    refresher: Arc<UsageRefresher>,
    table: Arc<Table>,
    ledger: UsageLedger,
}

fn rig() -> Rig {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    let table = Arc::new(Table { revision: Mutex::new("r1".into()), calls: 0.into() });
    let refresher = UsageRefresher::new(table.clone(), tokens.cpu_bulk);
    let ledger = UsageLedger { writer: writer.clone(), reader, refresher: refresher.clone() };
    Rig { _dir: dir, path, writer, refresher, table, ledger }
}

/// Holds the ledger's write lock: the writer thread cannot commit until it is released.
fn hold_writes(path: &Path) -> Connection {
    let lock = Connection::open(path).unwrap();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    lock
}

/// Queues a write behind a held write lock, starts a read, and checks that the read has not
/// answered while the write is pending; releases the lock and returns the read's answer. A read
/// that does not settle first answers at once, from the ledger without the write.
async fn read_waits_for_the_queued_write<W, R>(rig: &Rig, write: impl FnOnce(&UsageWriter) -> W, read: impl FnOnce(UsageLedger) -> R) -> Value
where
    W: Future<Output = ()>,
    R: Future<Output = mixdog_ledger::Result<Value>> + Send + 'static,
{
    let lock = hold_writes(&rig.path);
    let queued = write(&rig.writer);
    let task = tokio::spawn(read(rig.ledger.clone()));
    for _ in 0..40 {
        tokio::task::yield_now().await;
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(!task.is_finished(), "the read answered before the queued write committed");
    lock.execute_batch("COMMIT").unwrap();
    queued.await;
    task.await.unwrap().unwrap()
}

#[tokio::test]
async fn session_usage_and_requests_wait_for_queued_records() {
    let rig = rig();
    let stored = |w: &UsageWriter| {
        let queued = w.record_queued(record("q1", TS, "catalog", Some(0.1)));
        async move { queued.await.unwrap() }
    };
    let usage = read_waits_for_the_queued_write(&rig, stored, |l| async move { l.session_usage(vec!["s1".into()], vec![]).await }).await;
    assert!(usage.to_string().contains("\"turns\":1"), "{usage}");

    let page = read_waits_for_the_queued_write(
        &rig,
        |w| {
            let queued = w.record_queued(record("q2", TS + 1, "catalog", Some(0.1)));
            async move { queued.await.unwrap() }
        },
        |l| async move {
            let options: UsageRequestsOptions = serde_json::from_str("{}").unwrap();
            l.get_usage_requests(options, TS + 1_000).await
        },
    )
    .await;
    assert_eq!(page["requests"].as_array().unwrap().len(), 2, "{page}");
}

#[tokio::test]
async fn statistics_wait_for_queued_records() {
    let rig = rig();
    let stats = read_waits_for_the_queued_write(
        &rig,
        |w| {
            let queued = w.record_queued(record("q1", TS, "catalog", Some(0.1)));
            async move { queued.await.unwrap() }
        },
        |l| async move {
            let options: UsageStatsOptions = serde_json::from_str(r#"{"view":"day"}"#).unwrap();
            l.get_usage_stats(options, || TS + 1_000).await
        },
    )
    .await;
    // `liveSince` is the first live record's time: the read saw the record.
    assert_eq!(stats["coverage"]["liveSince"], TS, "{stats}");
}

#[tokio::test]
async fn quota_history_waits_for_queued_readings() {
    let rig = rig();
    let reading = QuotaReading {
        provider: "prov".into(),
        account: "acc".into(),
        label: "5h".into(),
        rolling: false,
        sample: QuotaSample { ts: TS, used_pct: 12.5, reset_at: Some(TS + 3_600_000) },
    };
    let history = read_waits_for_the_queued_write(
        &rig,
        move |w| {
            let queued = w.record_quota_queued(vec![reading]);
            async move { assert_eq!(queued.await.unwrap(), 1) }
        },
        |l| async move {
            let options: QuotaHistoryOptions = serde_json::from_str(r#"{"provider":"prov","account":"acc","window":"5h"}"#).unwrap();
            l.get_quota_history(options, Default::default(), TS + 1_000).await
        },
    )
    .await;
    assert!(history.to_string().contains("12.5"), "{history}");
}

/// `count` unpriced records in the ledger and a repair that prices them all at 1.5.
async fn planned_repair(rig: &Rig, count: i64) -> (RepairReport, Vec<Change>, RepairOptions) {
    let queued: Vec<_> = (0..count).map(|i| rig.writer.record_queued(record(&format!("u{i}"), TS + i, "unpriced", None))).collect();
    for write in queued {
        write.await.unwrap();
    }
    let options = RepairOptions { through_ts: TS + count, only_unpriced: true, ..RepairOptions::default() };
    let candidates = rig.ledger.reader.repair_candidates(options.clone()).await.unwrap();
    let (report, changes) = plan_repair(candidates, &options, &mut |_| Ok(Priced { cost_usd: Some(1.5), rates: None })).unwrap();
    assert_eq!(changes.len() as i64, count);
    (report, changes, options)
}

const UNPRICED: &str = "SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL";

/// A read waits for the writes queued before it, and for nothing else the writer is held by.
#[tokio::test]
async fn a_quota_read_answers_while_a_repair_holds_the_writer() {
    let rig = rig();
    let reading = QuotaReading {
        provider: "prov".into(),
        account: "acc".into(),
        label: "5h".into(),
        rolling: false,
        sample: QuotaSample { ts: TS, used_pct: 12.5, reset_at: Some(TS + 3_600_000) },
    };
    rig.writer.record_quota_queued(vec![reading]).await.unwrap();
    let (report, changes, options) = planned_repair(&rig, 1).await;

    let lock = hold_writes(&rig.path);
    let mut repair = Box::pin(rig.writer.apply_repair(report, changes, options, TS));
    assert!(futures_now(repair.as_mut()).is_none(), "the repair is the writer's next step, and cannot take the write lock");
    let options: QuotaHistoryOptions = serde_json::from_str(r#"{"provider":"prov","account":"acc","window":"5h"}"#).unwrap();
    let history = rig.ledger.get_quota_history(options, Default::default(), TS + 1_000).await.unwrap();
    assert!(history.to_string().contains("12.5"), "{history}");

    // Had the read waited, the repair would have given up on the lock by now.
    lock.execute_batch("COMMIT").unwrap();
    assert_eq!(repair.await.unwrap().repriced, 1);
}

/// A repair is written a bounded number of records at a time, and what is queued meanwhile goes between.
#[tokio::test]
async fn a_write_queued_during_a_repair_waits_for_one_step_of_it() {
    let rig = rig();
    let count = MAX_APPEND_ROWS as i64 + 1;
    let (report, changes, options) = planned_repair(&rig, count).await;

    let lock = hold_writes(&rig.path);
    let mut repair = Box::pin(rig.writer.apply_repair(report, changes, options, TS));
    assert!(futures_now(repair.as_mut()).is_none(), "the first step is queued, and the next one once this future goes on");
    let turn = rig.writer.record_queued(record("turn", TS + count, "catalog", Some(0.1)));
    lock.execute_batch("COMMIT").unwrap();
    turn.await.unwrap();
    assert_eq!(query::<i64>(&rig.path, UNPRICED), 1, "the step before the write is all of the repair that was waited for");

    let report = repair.await.unwrap();
    assert_eq!((report.repriced, report.integrity, report.conflict), (count as u64, Some(count as u64), false));
    assert_eq!(query::<i64>(&rig.path, UNPRICED), 0);
    assert_eq!(query::<i64>(&rig.path, "SELECT SUM(turns) FROM daily"), count + 1);
}

#[tokio::test]
async fn a_full_queue_answers_busy_with_its_name() {
    let rig = rig();
    let lock = hold_writes(&rig.path);
    // The first record blocks the writer thread inside its commit; the rest wait in the queue.
    let blocked = rig.writer.record_queued(record("b0", TS, "catalog", Some(0.1)));
    let mut waiting = Vec::new();
    let mut busy = None;
    for _ in 0..2_000 {
        let barrier = rig.writer.commit_stamp();
        let queued = rig.writer.record_queued(record("b1", TS + 1, "catalog", Some(0.1)));
        // An overflowing command answers at once, without waiting for the writer.
        let answer = futures_now(queued);
        if let Some(Err(error)) = answer {
            busy = Some(error);
            break;
        }
        waiting.push(barrier);
    }
    assert!(matches!(busy, Some(LedgerError::Busy { queue: "usage-writer" })), "{busy:?}");
    assert!(waiting.len() <= 1_024, "{} commands were accepted", waiting.len());
    lock.execute_batch("COMMIT").unwrap();
    blocked.await.unwrap();
    for barrier in waiting {
        barrier.await.unwrap();
    }
}

/// The replay's barrier on the ledger: a record queued before it holds it until committed; a record queued after it, held
/// at the write lock, does not.
#[tokio::test]
async fn the_barrier_waits_for_the_writes_before_it_and_not_the_later_ones() {
    let rig = rig();
    let marks = rig.writer.marks();
    let lock = hold_writes(&rig.path);
    let before = rig.writer.record_queued(record("m1", TS, "catalog", Some(0.1)));
    let mark = marks.accepted();
    let mut settled = Box::pin(marks.reached(mark));
    assert!(futures_now(settled.as_mut()).is_none(), "the record from before the barrier is not committed");
    lock.execute_batch("COMMIT").unwrap();
    before.await.unwrap();
    assert_eq!(settled.await, Ok(()));

    let mark = marks.accepted();
    let lock = hold_writes(&rig.path);
    let later = rig.writer.record_queued(record("m2", TS + 1, "catalog", Some(0.1)));
    assert_eq!(futures_now(marks.reached(mark)), Some(Ok(())), "a record queued after the barrier does not hold it");
    assert_eq!((marks.committed(), marks.accepted()), (mark, mark + 1));
    lock.execute_batch("COMMIT").unwrap();
    later.await.unwrap();
}

/// A record that failed before the barrier is its error, naming the ledger.
#[tokio::test]
async fn a_failed_record_before_the_barrier_is_its_error() {
    let rig = rig();
    let mut bad = record("bad", TS, "catalog", Some(0.1));
    bad.day = "not-a-day".into();
    let bad = rig.writer.record_queued(bad);
    let marks = rig.writer.marks();
    let answer = marks.reached(marks.accepted()).await;
    assert!(bad.await.is_err());
    let error = answer.expect_err("the failed record is the barrier's error");
    assert!(error.starts_with("the usage ledger: write 1, accepted before the barrier, failed: "), "{error}");
}

/// The future's output if it is ready at its first poll (an enqueue that failed is).
fn futures_now<T>(future: impl Future<Output = T>) -> Option<T> {
    let mut future = std::pin::pin!(future);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    match future.as_mut().poll(&mut cx) {
        std::task::Poll::Ready(value) => Some(value),
        std::task::Poll::Pending => None,
    }
}

#[tokio::test]
async fn two_concurrent_refreshes_are_serialized() {
    let rig = rig();
    for i in 0..3_i64 {
        rig.writer.record_queued(record(&format!("u{i}"), TS + i, "unpriced", None)).await.unwrap();
    }
    rig.writer.settle_writes().await.unwrap();
    let reader = rig.ledger.reader.clone();
    let (first, second) = tokio::join!(rig.refresher.refresh(&rig.writer, &reader, TS + 10_000), rig.refresher.refresh(&rig.writer, &reader, TS + 10_000),);
    let outcomes = [first.unwrap(), second.unwrap()];
    let repaired = outcomes.iter().filter(|o| matches!(o, Refresh::Repaired(_))).count();
    // One pass priced the three records; the other found nothing new once it had its turn.
    assert_eq!(repaired, 1, "{outcomes:?}");
    assert_eq!(rig.table.calls.load(std::sync::atomic::Ordering::SeqCst), 3);
}
