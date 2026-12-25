use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use super::Pricer;
use super::Refresh;
use super::UsageRefresher;
use crate::append::UsageRecord;
use crate::append::append_batch;
use crate::db::Connection;
use crate::reader::UsageReader;
use crate::repair::PriceRequest;
use crate::repair::Priced;
use crate::repair::RepairReport;
use crate::rollup::RollupQuery;
use crate::writer::UsageWriter;

/// A price for the model `priced` alone; what is set to happen `meanwhile` happens at the first price asked for.
#[derive(Default)]
struct OnePrice {
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Pricer for OnePrice {
    fn revision(&self) -> String {
        "r1".into()
    }

    fn price(&self, request: &PriceRequest) -> crate::Result<Priced> {
        if let Some(meanwhile) = self.meanwhile.lock().unwrap().take() {
            meanwhile();
        }
        Ok(Priced { cost_usd: (request.model == "priced").then_some(1.5), rates: None })
    }
}

fn unpriced(ts: i64, model: &str) -> UsageRecord {
    serde_json::from_value(serde_json::json!({
        "id": format!("{model}-{ts}"), "ts": ts, "day": "2026-01-01", "provider": "p", "model": model, "kind": "api",
        "sessionId": "s1", "sourceType": "user", "input": 10, "output": 5, "cacheRead": 1, "cacheWrite": 2,
        "costUsd": null, "costSource": "unpriced", "origin": "live", "durationMs": 100
    }))
    .unwrap()
}

struct Rig {
    _dir: tempfile::TempDir,
    path: PathBuf,
    writer: Arc<UsageWriter>,
    reader: Arc<UsageReader>,
    prices: Arc<OnePrice>,
    refresher: Arc<UsageRefresher>,
}

impl Rig {
    fn new() -> Self {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.sqlite");
        let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
        let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
        let prices = Arc::new(OnePrice::default());
        let refresher = UsageRefresher::new(prices.clone(), tokens.cpu_bulk);
        Self { _dir: dir, path, writer, reader, prices, refresher }
    }

    async fn append(&self, times: &[i64], model: &str) {
        for ts in times {
            self.writer.record_queued(unpriced(*ts, model)).await.unwrap();
        }
    }

    /// How many records the refresh at `now` examined; the check it keeps counts what the ledger holds.
    async fn examined(&self, now: i64) -> u64 {
        let examined = match self.refresher.refresh(&self.writer, &self.reader, now).await.unwrap() {
            Refresh::Skipped => 0,
            Refresh::Repaired(RepairReport { repriced, still_unpriced, conflict, .. }) => {
                assert!(!conflict);
                repriced + still_unpriced
            }
        };
        let held = one(&self.path, &format!("SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL AND ts<={now}"));
        assert_eq!(one(&self.path, "SELECT json_extract(value,'$.count') FROM metadata WHERE key='unpricedChecked'"), held);
        examined
    }

    /// The rollup, the daily totals and every record with its route and cost.
    async fn figures(&self) -> (serde_json::Value, Vec<String>) {
        let rollup = self.reader.rollup(RollupQuery::default()).await.unwrap();
        (rollup, rows(&self.path))
    }

    fn whole_counts(&self) -> usize {
        self.reader.reads_named("unpriced_pending")
    }
}

#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection looks at the file")]
fn one(path: &Path, sql: &str) -> i64 {
    Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection looks at the file")]
fn rows(path: &Path) -> Vec<String> {
    let conn = Connection::open(path).unwrap();
    let sql = "SELECT json_array(hex(e.id),e.ts,e.day,r.signature,e.cost_usd) FROM usage_events e JOIN usage_routes r ON r.id=e.route
               UNION ALL SELECT json_array(day,rank,provider,model,kind,cost_source,conversation,turns,input,output,cost_usd) FROM daily
               ORDER BY 1";
    let mut stmt = conn.prepare(sql).unwrap();
    stmt.query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
}

/// Records appended since the last check are examined and counted alone, whatever their times.
#[tokio::test]
async fn records_appended_since_the_last_check_are_counted_alone() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (3, 1));

    rig.append(&[200, 201], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (2, 1), "the two appended ones, with no count of the rest");

    // One timed after the refresh's clock is not examined yet, and is by the refresh whose clock has passed it.
    rig.append(&[2_000], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (0, 1));
    assert_eq!((rig.examined(3_000).await, rig.whole_counts()), (1, 1));

    rig.append(&[50, 2_500], "plain").await;
    assert_eq!((rig.examined(3_000).await, rig.whole_counts()), (2, 1), "one with an older time is found by its place in the order of appending");
    rig.append(&[2_600], "plain").await;
    assert_eq!((rig.examined(3_000).await, rig.whole_counts()), (1, 1));
}

/// Records an earlier release appended are counted without their ids: in time order they are found by their times, and one
/// with an older time has every record examined, once.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays the earlier release")]
async fn records_appended_without_their_ids_are_not_missed() {
    let rig = Rig::new();
    rig.append(&[100, 101], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (2, 1));
    let forget = || Connection::open(&rig.path).unwrap().execute("DELETE FROM metadata WHERE key LIKE 'unpricedAppended:%'", []).unwrap();

    rig.append(&[200], "plain").await;
    forget();
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (1, 2));
    rig.append(&[50], "plain").await;
    forget();
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (4, 3));
    rig.append(&[60], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (1, 3));
}

/// Between the count and the reading of the records a burst can push the id of a counted late one out: it is examined still.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn a_late_record_whose_id_goes_before_it_is_read_is_examined() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102], "plain").await;
    assert_eq!(rig.examined(1_000).await, 3);
    rig.append(&[50], "priced").await;
    let path = rig.path.clone();
    let burst: Vec<UsageRecord> = (2_000..6_200).map(|ts| unpriced(ts, "plain")).collect();
    rig.reader
        .before_next("repair_candidates", Box::new(move || assert_eq!(append_batch(&mut Connection::open(&path).unwrap(), &burst).unwrap(), burst.len())));
    assert_eq!(rig.examined(1_000).await, 4, "the late one, and the three examined before it");
    assert_eq!(one(&rig.path, "SELECT COUNT(*) FROM usage_events WHERE ts=50 AND cost_usd=1.5"), 1);
}

/// Ids kept before an earlier release moved the counter far on go with the next record; the newest ones stay.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays the earlier release")]
async fn ids_behind_a_counter_moved_by_an_earlier_release_are_deleted() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102], "plain").await;
    Connection::open(&rig.path).unwrap().execute("UPDATE metadata SET value='9999' WHERE key='unpricedAppended'", []).unwrap();
    rig.append(&[103, 104], "plain").await;
    assert_eq!(one(&rig.path, "SELECT COUNT(*) FROM metadata WHERE key LIKE 'unpricedAppended:%'"), 2);
}

/// The figures refreshes leave behind that go on from the last check are those of refreshes that examine every record,
/// after random appends: late and future times, two days, two processes, restarts.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn going_on_from_the_last_check_gives_the_figures_of_a_full_read() {
    let (mut rig, mut full) = (Rig::new(), Rig::new());
    let mut seed = 0x2545_F491_4F6C_DD1D_u64;
    let mut random = |below: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        i64::try_from(seed % below).unwrap()
    };
    // The first refresh counts every record, and so does the one after another process's commit or the first append of a start.
    let mut counts_all = true;
    let mut quiet_rounds = 0;
    for round in 1..=60_i64 {
        let now = 10_000 + round * 100;
        let rows: Vec<UsageRecord> = (0..random(6))
            .map(|_| {
                let lateness = if random(3) == 0 { 5_000 } else { 250 };
                let ts = now + 150 - random(lateness);
                let day = if ts < 13_000 { "2026-01-01" } else { "2026-01-02" };
                UsageRecord { day: day.into(), ..unpriced(ts, if random(3) == 0 { "priced" } else { "plain" }) }
            })
            .collect();
        let elsewhere = random(8) == 0 && !rows.is_empty();
        let restarted = random(8) == 0;
        for side in [&rig, &full] {
            if elsewhere {
                append_batch(&mut Connection::open(&side.path).unwrap(), &rows).unwrap();
            } else {
                for row in &rows {
                    side.writer.record_queued(row.clone()).await.unwrap();
                }
            }
        }
        if restarted {
            rig.refresher = UsageRefresher::new(rig.prices.clone(), mixdog_rt::testing::tokens().cpu_bulk);
        }
        full.refresher = UsageRefresher::new(full.prices.clone(), mixdog_rt::testing::tokens().cpu_bulk);
        Connection::open(&full.path).unwrap().execute("DELETE FROM metadata WHERE key='unpricedChecked'", []).unwrap();
        counts_all |= elsewhere || restarted;
        let before = rig.whole_counts();
        rig.examined(now).await;
        full.examined(now).await;

        assert_eq!(rig.figures().await, full.figures().await, "round {round}");
        let counted_all = rig.whole_counts() > before;
        assert!(counts_all || !counted_all, "round {round} reads only what was appended");
        quiet_rounds += i32::from(!counts_all);
        counts_all &= !counted_all;
    }
    assert!(quiet_rounds > 20, "{quiet_rounds} rounds went on from the last check alone");
}

/// A pass's own repricing leaves the count right by itself; what another connection wrote is counted whole, once.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn a_repricing_a_deletion_and_another_process_leave_the_right_count() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (3, 1));

    rig.append(&[200], "priced").await;
    rig.append(&[201], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (2, 1), "one of the two got its price");

    let mut elsewhere = Connection::open(&rig.path).unwrap();
    assert_eq!(elsewhere.execute("DELETE FROM usage_events WHERE ts=101", []).unwrap(), 1);
    rig.append(&[300], "plain").await;
    rig.examined(1_000).await;
    assert_eq!(rig.whole_counts(), 2, "the deletion shows in no counter");

    assert_eq!(elsewhere.execute("UPDATE usage_events SET cost_usd=0.5 WHERE ts=102", []).unwrap(), 1);
    rig.append(&[400], "plain").await;
    rig.examined(1_000).await;
    assert_eq!(rig.whole_counts(), 3, "nor does a repricing made there");

    append_batch(&mut elsewhere, &[unpriced(60, "plain"), unpriced(500, "plain")]).unwrap();
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (2, 4), "its two records are examined, the older one too");

    rig.append(&[600], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (1, 4), "and the next check goes on from there");
}

/// A deletion or a repricing another connection makes with nothing appended is in the count the next refresh keeps, and
/// has nothing examined again.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn records_taken_away_elsewhere_with_nothing_appended_are_counted_out() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102], "plain").await;
    assert_eq!(rig.examined(1_000).await, 3);
    let elsewhere = Connection::open(&rig.path).unwrap();
    for sql in ["DELETE FROM usage_events WHERE ts=100", "UPDATE usage_events SET cost_usd=0.5 WHERE ts=101"] {
        assert_eq!(elsewhere.execute(sql, []).unwrap(), 1);
        assert_eq!(rig.examined(1_000).await, 0, "{sql}");
    }
}

/// What another connection commits while a refresh counts, before its pass or after it, is in the count it keeps.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn a_commit_made_elsewhere_during_a_refresh_is_in_its_count() {
    let rig = Rig::new();
    rig.append(&[100, 101, 102, 103], "plain").await;
    assert_eq!(rig.examined(1_000).await, 4);
    let delete = |ts: i64| {
        let elsewhere = Connection::open(&rig.path).unwrap();
        Box::new(move || assert_eq!(elsewhere.execute("DELETE FROM usage_events WHERE ts=?1", [ts]).unwrap(), 1))
    };

    rig.append(&[200], "plain").await;
    rig.reader.before_next("unpriced_after", delete(101));
    rig.examined(1_000).await;

    rig.append(&[300], "priced").await;
    *rig.prices.meanwhile.lock().unwrap() = Some(delete(102));
    assert_eq!(rig.examined(1_000).await, 1);
    assert_eq!(one(&rig.path, "SELECT COUNT(*) FROM usage_events"), 4, "three left unpriced, and the priced one");
}

/// A start goes on from the last check the ledger holds: nothing is counted while nothing was appended and no other
/// connection commits.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays another process")]
async fn a_start_with_nothing_appended_counts_nothing() {
    let mut rig = Rig::new();
    rig.append(&[100, 101], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (2, 1));
    rig.refresher = UsageRefresher::new(rig.prices.clone(), mixdog_rt::testing::tokens().cpu_bulk);
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (0, 1));
    rig.append(&[200], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (1, 2), "the first append is counted with them all, once");

    rig.refresher = UsageRefresher::new(rig.prices.clone(), mixdog_rt::testing::tokens().cpu_bulk);
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (0, 2));
    let elsewhere = Connection::open(&rig.path).unwrap();
    assert_eq!(elsewhere.execute("DELETE FROM usage_events WHERE ts=100", []).unwrap(), 1);
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (0, 3), "a deletion made since the start is counted out");
    rig.append(&[300], "plain").await;
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (1, 3));
}

/// A record appended while a pass reprices is examined by the next refresh.
#[tokio::test]
async fn a_record_appended_during_a_pass_is_examined_by_the_next() {
    let rig = Rig::new();
    rig.append(&[100, 101], "priced").await;
    let writer = rig.writer.clone();
    *rig.prices.meanwhile.lock().unwrap() = Some(Box::new(move || drop(writer.record_queued(unpriced(200, "priced")))));
    let Refresh::Repaired(first) = rig.refresher.refresh(&rig.writer, &rig.reader, 1_000).await.unwrap() else {
        panic!("the two records are examined");
    };
    assert_eq!(first.repriced, 2);
    assert_eq!(one(&rig.path, "SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL"), 1, "the third came in during the pass");

    assert_eq!(rig.examined(1_000).await, 1);
    assert_eq!(one(&rig.path, "SELECT COUNT(*) FROM usage_events WHERE cost_usd IS NULL"), 0);
}
