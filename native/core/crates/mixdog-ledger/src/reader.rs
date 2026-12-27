use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use rusqlite::OpenFlags;
use serde_json::Value;

use crate::corrections::Correction;
use crate::db::Connection;
use crate::error::LedgerError;
use crate::error::Result;
use crate::quota::QuotaHistoryOptions;
use crate::quota::get_quota_history;
use crate::refresh::Pending;
use crate::refresh::unpriced_records;
use crate::repair::Candidate;
use crate::repair::RepairOptions;
use crate::repair::select_candidates;
use crate::requests::RequestQuery;
use crate::requests::read_request_models;
use crate::requests::read_request_rows;
use crate::rollup::RollupQuery;
use crate::rollup::rollup_usage;
use crate::stats::UsageRequestsOptions;
use crate::stats::UsageStatsOptions;
use crate::stats::requests_plan;
use crate::stats::{StatsData, rollup_query_for, stats_period};
use crate::sums::read_session_usage;
use crate::sums::read_usage_token;

/// Read connections kept per lane; a job that finds the pool empty opens one.
const POOL: usize = 4;
/// A read that brought this many pages from the file into the connection's cache is logged too, however fast it was.
const SLOW_READ_PAGES: i64 = 4_096;

/// The pages the connection read from the file since the last reset (`SQLITE_DBSTATUS_CACHE_MISS`); `reset` starts a new
/// count.
#[allow(unsafe_code, reason = "sqlite3_db_status on the connection's own handle; rusqlite exposes no safe call for it")]
fn pages_read(conn: &Connection, reset: bool) -> i64 {
    let (mut current, mut highest) = (0, 0);
    // SAFETY: the handle is the live connection's, used on the thread that owns it for the call's duration; the two
    // out-parameters are valid for writes.
    let status =
        unsafe { rusqlite::ffi::sqlite3_db_status(conn.handle(), rusqlite::ffi::SQLITE_DBSTATUS_CACHE_MISS, &mut current, &mut highest, i32::from(reset)) };
    if status == rusqlite::ffi::SQLITE_OK { i64::from(current) } else { 0 }
}

mod stats_reads;
use stats_reads::{Claim, ReadKey, StatsReads};

#[allow(clippy::disallowed_methods, reason = "opens a connection inside a lane job; never on an async task")]
pub(crate) fn open_reader(path: &Path) -> Result<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    // Reads by mapping the file (shared with the OS page cache), as much of it as SQLite maps, instead of copying pages into a
    // private 2 MB cache: the usage scans read the same pages again and again. What a scan sorts stays in memory while it
    // runs: past 2 MB it would be written to a file.
    conn.execute_batch("PRAGMA query_only=1; PRAGMA mmap_size=2147418112; PRAGMA temp_store=MEMORY")?;
    Ok(conn)
}

#[derive(Default)]
struct Pool(Mutex<Vec<Connection>>);

impl Pool {
    fn with<T>(&self, path: &Path, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let held = self.0.lock().unwrap_or_else(|p| p.into_inner()).pop();
        let conn = match held {
            Some(conn) => conn,
            None => open_reader(path)?,
        };
        // One deferred read transaction per job: the first statement opens the WAL snapshot and
        // every later one (a rollup issues several) sees it, whatever the writer commits
        // meanwhile.
        conn.execute_batch("BEGIN")?;
        let out = f(&conn);
        // A connection that cannot end its transaction is not kept.
        if conn.execute_batch("COMMIT").is_ok() {
            let mut pool = self.0.lock().unwrap_or_else(|p| p.into_inner());
            if pool.len() < POOL {
                pool.push(conn);
            }
        }
        out
    }
}

/// The lane a read runs on. A read a screen waits for is `Interactive`, one that adds up a period's records too: the
/// maintenance lane is shared with directory scans, backups and collections that hold its threads for minutes, and runs
/// below normal priority. `Maintenance` is for the ledger's own upkeep, which no screen waits for.
#[derive(Clone, Copy)]
enum ReadLane {
    Interactive,
    Maintenance,
}

/// Reader of one ledger file on the process's lanes.
pub struct UsageReader {
    path: PathBuf,
    interactive: InteractiveIo,
    maintenance: MaintenanceIo,
    interactive_pool: Pool,
    maintenance_pool: Pool,
    stats: StatsReads,
    #[cfg(test)]
    probe: stats_reads::tests::Probe,
}

/// A read this long or longer is logged by name ([`UsageReader::run_named`]), as a step of the writer is.
pub(crate) const SLOW_READ: std::time::Duration = std::time::Duration::from_millis(250);
impl UsageReader {
    pub fn new(path: &Path, interactive: InteractiveIo, maintenance: MaintenanceIo) -> Arc<Self> {
        Arc::new(Self {
            path: path.to_path_buf(),
            interactive,
            maintenance,
            interactive_pool: Pool::default(),
            maintenance_pool: Pool::default(),
            stats: StatsReads::default(),
            #[cfg(test)]
            probe: Default::default(),
        })
    }

    /// [`Self::run`] with the read named: one that takes [`SLOW_READ`] or longer is logged with its name, so a read that
    /// scans the ledger shows which one it is (one at each start read 220 MB of it, unnamed).
    async fn run_named<T: Send + 'static>(
        self: &Arc<Self>,
        name: &'static str,
        lane: ReadLane,
        read: impl FnOnce(&Connection) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        #[cfg(test)]
        self.probe.name_read(name);
        let read = move |conn: &Connection| {
            pages_read(conn, true);
            let started = std::time::Instant::now();
            let out = read(conn);
            let took = started.elapsed();
            let pages = pages_read(conn, false);
            if took >= SLOW_READ || pages >= SLOW_READ_PAGES {
                mixdog_rt::node_stderr!("[usage-ledger] slow read {name} {}ms {pages} pages read", took.as_millis());
            }
            out
        };
        let me = self.clone();
        self.on_lane(lane, move || match lane {
            ReadLane::Interactive => me.interactive_pool.with(&me.path, read),
            ReadLane::Maintenance => me.maintenance_pool.with(&me.path, read),
        })
        .await?
    }

    async fn on_lane<T: Send + 'static>(&self, lane: ReadLane, work: impl FnOnce() -> T + Send + 'static) -> Result<T> {
        let cancel = CancellationToken::new();
        match lane {
            ReadLane::Interactive => {
                let job = move |_: &InLane<InteractiveIo>| work();
                self.interactive.submit(&cancel, job).map_err(|_| LedgerError::Busy { queue: "io-interactive" })?.await
            }
            ReadLane::Maintenance => {
                let job = move |_: &InLane<MaintenanceIo>| work();
                self.maintenance.submit(&cancel, job).map_err(|_| LedgerError::Busy { queue: "io-maintenance" })?.await
            }
        }
        .map_err(|_| LedgerError::Stopped)
    }

    /// `getUsageStats`.
    pub async fn usage_stats(self: &Arc<Self>, options: UsageStatsOptions, now: i64) -> Result<Value> {
        let now = options.clock(now)?;
        self.run_named("usage_stats", ReadLane::Interactive, move |conn| {
            let period = stats_period(&options, now)?;
            Ok(StatsData::read(conn, &rollup_query_for(period.as_ref()), now)?.snapshot(&options, period.as_ref(), now))
        })
        .await
    }

    pub(crate) async fn stamped_stats(self: &Arc<Self>, stamp: String, options: UsageStatsOptions, now: i64) -> Result<Value> {
        let now = options.clock(now)?;
        let period = stats_period(&options, now)?;
        let query = rollup_query_for(period.as_ref());
        let key = ReadKey { stamp, query: query.clone(), today: crate::time::day_key(now) };
        #[cfg(test)]
        self.probe.pause("claim").await;
        let data = match self.stats.claim(format!("{:?}", options.whole()), key, options.as_of.is_some()) {
            Claim::Ready(data) => data,
            Claim::Join(rx) => {
                #[cfg(test)]
                self.probe.pause("joined").await;
                rx.await?.map_err(LedgerError::SharedStats)?
            }
            Claim::Read(flight) => {
                #[cfg(test)]
                let reader = self.clone();
                let result = self
                    .run_named("usage_stats", ReadLane::Interactive, move |conn| {
                        #[cfg(test)]
                        reader.probe.count_read();
                        StatsData::read(conn, &query, now)
                    })
                    .await;
                #[cfg(test)]
                self.probe.pause("publish").await;
                flight.finish(result)?
            }
        };
        self.on_lane(ReadLane::Interactive, move || data.snapshot(&options, period.as_ref(), now)).await
    }

    /// `getUsageRequests`: one page of the request log (requests unlabelled by session).
    pub async fn usage_requests(self: &Arc<Self>, options: UsageRequestsOptions, real_now: i64) -> Result<Value> {
        let plan = requests_plan(&options, real_now)?;
        let page = self.requests_page(plan.query.clone()).await?;
        Ok(plan.envelope(&page))
    }

    /// One page of the request log for explicit bounds: `{requests, nextCursor, models}`
    /// (`models` is `null` after the first page). The first page's rows and models come from one snapshot.
    pub async fn requests_page(self: &Arc<Self>, query: RequestQuery) -> Result<Value> {
        self.run_named("requests_page", ReadLane::Interactive, move |conn| {
            let mut page = read_request_rows(conn, &query)?;
            page["models"] = if query.is_first_page() { read_request_models(conn, query.from_ms, query.to_ms)? } else { Value::Null };
            Ok(page)
        })
        .await
    }

    /// A rollup document (`{days, hourly?}`).
    pub async fn rollup(self: &Arc<Self>, query: RollupQuery) -> Result<Value> {
        self.run_named("rollup", ReadLane::Interactive, move |conn| Ok(rollup_usage(conn, &query)?.to_value())).await
    }

    /// The totals of the sessions named, and of the sessions recorded as run for `owner_ids`.
    pub async fn session_usage(self: &Arc<Self>, session_ids: Vec<String>, owner_ids: Vec<String>) -> Result<Value> {
        self.run_named("session_usage", ReadLane::Interactive, move |conn| read_session_usage(conn, &session_ids, &owner_ids)).await
    }

    /// Every unpriced record as of `now` (a maintenance read: it visits them all).
    pub async fn unpriced_pending(self: &Arc<Self>, now: i64) -> Result<Pending> {
        self.run_named("unpriced_pending", ReadLane::Maintenance, move |conn| unpriced_records(conn, now, None)).await
    }

    /// The unpriced records the check `last` did not examine: appended after it, or timed after its newest one.
    pub async fn unpriced_after(self: &Arc<Self>, now: i64, last: Pending) -> Result<Pending> {
        self.run_named("unpriced_after", ReadLane::Maintenance, move |conn| unpriced_records(conn, now, Some(last))).await
    }

    #[cfg(test)]
    pub(crate) fn reads_named(&self, name: &str) -> usize {
        self.probe.reads_named(name)
    }

    #[cfg(test)]
    pub(crate) fn before_next(&self, name: &'static str, act: Box<dyn FnOnce() + Send>) {
        self.probe.before_next(name, act);
    }

    /// The rows a repair examines (`selectUsageRepairCandidates`).
    pub async fn repair_candidates(self: &Arc<Self>, options: RepairOptions) -> Result<Vec<Candidate>> {
        self.run_named("repair_candidates", ReadLane::Maintenance, move |conn| select_candidates(conn, &options)).await
    }

    /// [`Self::repair_candidates`] for what the check `last` did not examine; every unpriced record when some of it cannot be
    /// found any more in the snapshot they are read from.
    pub(crate) async fn repair_candidates_after(self: &Arc<Self>, options: RepairOptions, last: Pending) -> Result<Vec<Candidate>> {
        self.run_named("repair_candidates", ReadLane::Maintenance, move |conn| {
            if last.finds_all(unpriced_records(conn, options.through_ts, Some(last))?) {
                select_candidates(conn, &RepairOptions { since_ts: last.latest, appended_after: Some(last.appended), ..options })
            } else {
                select_candidates(conn, &options)
            }
        })
        .await
    }

    /// The records an earlier release stored wrong.
    pub(crate) async fn corrections(self: &Arc<Self>) -> Result<Vec<Correction>> {
        self.run_named("corrections", ReadLane::Maintenance, crate::corrections::plan).await
    }

    /// The change token of a group of sessions (see [`read_usage_token`]).
    pub async fn usage_token(self: &Arc<Self>, session_ids: Vec<String>, owner_ids: Vec<String>) -> Result<String> {
        self.run_named("usage_token", ReadLane::Interactive, move |conn| read_usage_token(conn, &session_ids, &owner_ids)).await
    }

    /// The change tokens of several session groups, read in one snapshot (see [`read_usage_token`]).
    pub async fn usage_tokens(self: &Arc<Self>, groups: Vec<(Vec<String>, Vec<String>)>) -> Result<Vec<String>> {
        self.run_named("usage_token", ReadLane::Interactive, move |conn| {
            groups.iter().map(|(session_ids, owner_ids)| read_usage_token(conn, session_ids, owner_ids)).collect()
        })
        .await
    }

    /// `getQuotaHistory` (before the account service adds its labels).
    pub async fn quota_history(self: &Arc<Self>, options: QuotaHistoryOptions, in_use: std::collections::BTreeMap<String, String>, now: i64) -> Result<Value> {
        self.run_named("quota_history", ReadLane::Interactive, move |conn| get_quota_history(conn, &options, &in_use, now)).await
    }

    /// A read of the shared statistics (`crate::share`): for a screen that waits for it, or below normal priority.
    pub async fn share<T: Send + 'static>(self: &Arc<Self>, waited_for: bool, read: impl FnOnce(&Connection) -> Result<T> + Send + 'static) -> Result<T> {
        self.run_named("share", if waited_for { ReadLane::Interactive } else { ReadLane::Maintenance }, read).await
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test fixture: a second connection plays the writer")]
mod tests {
    use super::*;

    /// A job's statements all read the snapshot its first statement opened: a commit that lands
    /// between two of them (a rollup issues several) never shows in the same answer.
    #[test]
    fn a_job_reads_one_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ledger.sqlite");
        let writer = Connection::open(&path).unwrap();
        writer.execute_batch("PRAGMA journal_mode=WAL; CREATE TABLE t(x); INSERT INTO t VALUES (1)").unwrap();
        let pool = Pool::default();
        let count = |conn: &Connection| conn.query_row("SELECT COUNT(*) FROM t", [], |r| r.get::<_, i64>(0));

        let (before, after) = pool
            .with(&path, |conn| {
                let before = count(conn)?;
                writer.execute("INSERT INTO t VALUES (2)", [])?;
                Ok((before, count(conn)?))
            })
            .unwrap();
        assert_eq!((before, after), (1, 1));

        // The next job, on the same pooled connection, opens a fresh snapshot.
        assert_eq!(pool.with(&path, |conn| Ok(count(conn)?)).unwrap(), 2);
    }
}
