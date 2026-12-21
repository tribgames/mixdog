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

    fn whole_counts(&self) -> usize {
        self.reader.reads_named("unpriced_pending")
    }
}

#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection looks at the file")]
fn one(path: &Path, sql: &str) -> i64 {
    Connection::open(path).unwrap().query_row(sql, [], |r| r.get(0)).unwrap()
}

/// Records appended in order are examined and counted alone; one with an older time brings back the count of them all.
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
    assert_eq!((rig.examined(3_000).await, rig.whole_counts()), (8, 2), "an older time says nothing of which record is new");
    rig.append(&[2_600], "plain").await;
    assert_eq!((rig.examined(3_000).await, rig.whole_counts()), (1, 2));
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
    assert_eq!((rig.examined(1_000).await, rig.whole_counts()), (6, 4), "the older of its two records is examined too");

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
