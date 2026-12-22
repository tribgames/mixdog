//! The writer and the reads with the maintenance lane held: each test installs its own executors, which are process wide.
#![allow(clippy::disallowed_types, clippy::disallowed_methods, reason = "test fixture I/O; mixdog-store::sqlite has not landed")]

use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::time::Duration;

use mixdog_ledger::append::UsageRecord;
use mixdog_ledger::append::append_batch;
use mixdog_ledger::db::Connection;
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::quota::QuotaHistoryOptions;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::Pricer;
use mixdog_ledger::refresh::UsageRefresher;
use mixdog_ledger::repair::PriceRequest;
use mixdog_ledger::repair::Priced;
use mixdog_ledger::schema::prepare;
use mixdog_ledger::stats::UsageRequestsOptions;
use mixdog_ledger::stats::UsageStatsOptions;
use mixdog_ledger::sums::sums_complete;
use mixdog_ledger::writer::UsageChanged;
use mixdog_ledger::writer::UsageWriter;
use mixdog_rt::Backend;
use mixdog_rt::LaneFull;
use mixdog_rt::LaneKind;
use mixdog_rt::QueuedJob;
use mixdog_rt::TaskClass;
use mixdog_rt::ThreadKind;

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
}

impl Gate {
    fn wait_open(&self) {
        let mut open = self.open.lock().unwrap();
        while !*open {
            open = self.changed.wait(open).unwrap();
        }
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

/// Every lane job runs on its own thread; maintenance jobs wait for the gate first.
struct Gated(Arc<Gate>);

impl Backend for Gated {
    fn handle(&self, _: TaskClass) -> tokio::runtime::Handle {
        tokio::runtime::Handle::current()
    }

    fn record_poll(&self, _: &'static str, _: TaskClass, _: Duration) {}

    fn submit(&self, job: QueuedJob) -> Result<(), LaneFull> {
        let gate = self.0.clone();
        std::thread::spawn(move || {
            if job.lane() == LaneKind::MaintenanceIo {
                gate.wait_open();
            }
            job.run();
        });
        Ok(())
    }

    fn enter_thread(&self, _: ThreadKind) {}
}

fn record(n: u64, session: &str) -> UsageRecord {
    serde_json::from_value(serde_json::json!({
        "id": format!("{n:064x}"), "ts": 1_000 + n, "day": "2026-01-01", "provider": "p", "model": "m",
        "kind": "api", "sessionId": session, "sourceType": "user", "input": 10, "output": 5,
        "cacheRead": 1, "cacheWrite": 2, "costUsd": 0.5, "costSource": "catalog", "origin": "live",
        "durationMs": 100
    }))
    .unwrap()
}

#[tokio::test]
async fn queued_writes_commit_while_a_large_session_is_summed() {
    let gate = Arc::new(Gate::default());
    let tokens = mixdog_rt::install(Arc::new(Gated(gate.clone()))).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    {
        let mut conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        prepare(&mut conn).unwrap();
        // 'empty' is session 1 and holds nothing yet; 'big' is session 2, 'tail' session 3.
        conn.execute("INSERT INTO usage_sessions(value) VALUES ('empty')", []).unwrap();
        let rows: Vec<UsageRecord> = (0..600).map(|n| record(n, "big")).chain((1_000..1_005).map(|n| record(n, "tail"))).collect();
        for chunk in rows.chunks(500) {
            append_batch(&mut conn, chunk).unwrap();
        }
        conn.execute_batch("DELETE FROM usage_session_days; UPDATE usage_session_days_state SET complete=0,next=0").unwrap();
    }

    // The writer snapshots the ledger and sends the first batch (the 600-record session) to a
    // maintenance job, which the gate holds.
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    // Meanwhile it commits what is queued: to the session being summed, to an earlier session
    // that was empty, and to one the batch does not reach.
    writer.record_queued(record(10_000, "big")).await.unwrap();
    writer.record_queued(record(10_001, "empty")).await.unwrap();
    writer.record_queued(record(10_002, "tail")).await.unwrap();
    writer.settle_writes().await.unwrap();
    let check = Connection::open(&path).unwrap();
    assert!(!sums_complete(&check).unwrap(), "the batch is still being summed");
    let events: i64 = check.query_row("SELECT COUNT(*) FROM usage_events", [], |r| r.get(0)).unwrap();
    assert_eq!(events, 608);

    gate.open();
    writer.sums_built().await.unwrap();

    let turns = |session: &str| -> i64 {
        check
            .query_row(
                "SELECT COALESCE(SUM(turns),0) FROM usage_session_days d JOIN usage_sessions s ON s.id=d.session
                 WHERE s.value=?1",
                [session],
                |r| r.get(0),
            )
            .unwrap()
    };
    assert_eq!((turns("empty"), turns("big"), turns("tail")), (1, 601, 6));
    let mismatched: i64 = check
        .query_row(
            "SELECT COUNT(*) FROM (
               SELECT session,day,route,COUNT(*) t,SUM(input) i,SUM(cost_usd) c FROM usage_events GROUP BY session,day,route
               EXCEPT SELECT session,day,route,turns,input,cost_usd FROM usage_session_days)",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(mismatched, 0);
}

struct Signals(tokio::sync::mpsc::UnboundedSender<()>);

impl UsageChanged for Signals {
    fn usage_changed(&self) {
        // The test may be over while the writer still tells.
        let _ = self.0.send(());
    }
}

struct Flat;

impl Pricer for Flat {
    fn revision(&self) -> String {
        "r1".into()
    }

    fn price(&self, _: &PriceRequest) -> mixdog_ledger::Result<Priced> {
        Ok(Priced { cost_usd: Some(1.5), rates: None })
    }
}

/// Scans, backups and collections may hold every thread of the maintenance lane for minutes: a screen's read answers
/// meanwhile with what was written before it, and what the lane owes (a price, a finished day's rollup) comes when it is free.
#[tokio::test]
async fn a_screens_reads_answer_while_the_maintenance_lane_is_held() {
    let gate = Arc::new(Gate::default());
    let tokens = mixdog_rt::install(Arc::new(Gated(gate.clone()))).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let (signals, mut told) = tokio::sync::mpsc::unbounded_channel();
    let writer = UsageWriter::open_publishing(tokens.sqlite_writer_thread, tokens.maintenance_io, &path, Arc::new(Signals(signals))).unwrap();
    let ledger = UsageLedger {
        writer,
        reader: UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io),
        refresher: UsageRefresher::new(Arc::new(Flat), tokens.cpu_bulk),
    };
    // Noon UTC of 2026-01-01, that day in every time zone from UTC-12 to UTC+11. It is long over: its rollup is due, and
    // waits for the lane.
    let now = 1_767_268_800_000_i64;
    let unpriced = UsageRecord { ts: now - 1_000, cost_usd: None, cost_source: "unpriced".into(), ..record(1, "s") };
    ledger.writer.record_queued(unpriced).await.unwrap();
    told.recv().await.expect("the change is told before the day is rolled up");

    let turns_and_cost = || {
        let options: UsageStatsOptions = serde_json::from_str(r#"{"view":"hour"}"#).unwrap();
        let ledger = ledger.clone();
        async move {
            let stats = ledger.get_usage_stats(options, || now).await.unwrap();
            (stats["totals"]["turns"].as_f64(), stats["totals"]["costUsd"].as_f64())
        }
    };
    assert_eq!(turns_and_cost().await, (Some(1.0), Some(0.0)));
    let requests: UsageRequestsOptions = serde_json::from_str("{}").unwrap();
    let page = ledger.get_usage_requests(requests, now).await.unwrap();
    assert_eq!(page["requests"].as_array().unwrap().len(), 1, "{page}");
    ledger.get_quota_history(QuotaHistoryOptions::default(), Default::default(), now).await.unwrap();
    // The writer goes on, too.
    ledger.writer.record_queued(UsageRecord { ts: now - 500, ..record(2, "s") }).await.unwrap();

    let check = Connection::open(&path).unwrap();
    let count = |sql: &str| check.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap();
    let priced = || count("SELECT COUNT(*) FROM usage_events WHERE cost_usd=1.5");
    let rolled_up = || count("SELECT COUNT(*) FROM rollup_days");
    assert_eq!((priced(), rolled_up()), (0, 0), "the lane is held");
    gate.open();
    while priced() == 0 {
        told.recv().await.expect("the repair is told as a change");
    }
    assert_eq!(turns_and_cost().await, (Some(2.0), Some(2.0)));
    // The job's answer goes through the writer's queue, as these do.
    while rolled_up() == 0 {
        ledger.writer.commit_stamp().await.unwrap();
    }
}
