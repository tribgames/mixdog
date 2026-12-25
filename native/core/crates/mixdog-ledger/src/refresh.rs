use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;

use mixdog_rt::CancellationToken;
use mixdog_rt::CpuBulk;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use rusqlite::params;

use crate::append::UNPRICED_APPENDED;
use crate::append::UNPRICED_FRESH;
use crate::append::unpriced_key;
use crate::db::Connection;
use crate::error::LedgerError;
use crate::error::Result;
use crate::history::HistoryImporter;
use crate::history::OriginalTrace;
use crate::history::Postgres;
use crate::reader::UsageReader;
use crate::repair::PriceRequest;
use crate::repair::Priced;
use crate::repair::RepairOptions;
use crate::repair::RepairReport;
use crate::repair::plan_repair;
use crate::reply::ReplyTx;
use crate::reply::reply;
use crate::writer::UsageWriter;

/// The price table, from the model catalog (WP-AI-CORE).
pub trait Pricer: Send + Sync + 'static {
    /// The table's revision (`pricingCatalogRevisionSync()`): changes whenever any price may.
    /// It must come from a warm catalog; a cold one would stamp an empty revision as checked.
    fn revision(&self) -> String;

    /// What decides whether unpriced records are examined again ([`UsageRefresher`]): by default [`Self::revision`]. A
    /// table whose revision moves when it is merely fetched again (its fetch time is part of it) answers here something
    /// that moves only when its prices may: examining the unpriced records read about 53 MB of the ledger each time.
    fn repricing_key(&self) -> String {
        self.revision()
    }

    /// Whether the table can price at all: a refresh before it can (a catalog still loading at the start) has nothing to
    /// do and is not recorded as a check.
    fn ready(&self) -> bool {
        true
    }

    fn price(&self, request: &PriceRequest) -> Result<Priced>;

    /// The price of a daily sum of a restored legacy day (`historicalAggregate`): a sum cannot
    /// say which requests crossed a context-size tier, so a route with such tiers is unpriced.
    /// A table without tiers prices a sum as it prices a request, which is what this does.
    fn price_aggregate(&self, request: &PriceRequest) -> Result<Priced> {
        self.price(request)
    }
}

/// Unpriced records, read in one snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pending {
    /// How many are timed up to the bound, and the newest one's time.
    pub count: i64,
    pub latest: Option<i64>,
    /// How many are timed after the bound: records are written while a refresh waits for its turn.
    pub later: i64,
    /// The [`UNPRICED_APPENDED`] counter.
    pub appended: i64,
}

impl Pending {
    /// These records and the `newer` ones, those this check did not examine.
    fn with(self, newer: Self) -> Self {
        Self { count: self.count + newer.count, latest: newer.latest.max(self.latest), ..newer }
    }

    /// Whether the `newer` records are as many as were appended since this check.
    pub(crate) fn finds_all(self, newer: Self) -> bool {
        newer.count + newer.later - self.later == newer.appended - self.appended
    }
}

/// The unpriced records the check `after` did not examine ([`UNPRICED_FRESH`]), or all of them. For all, the unpriced routes
/// first (`CROSS JOIN` keeps that order), then their records through `usage_events_route_time`: only unpriced records are
/// read. Driven from the records, the read scanned the covering time index whole, every record of the ledger (1.08M records,
/// 64 unpriced routes and 9,274 unpriced records on one ledger: a cold start read most of the file for it).
pub(crate) fn unpriced_records(conn: &Connection, now: i64, after: Option<Pending>) -> Result<Pending> {
    let (with, from) = match after {
        Some(_) => (UNPRICED_FRESH, "fresh f CROSS JOIN usage_events e ON e.id=f.id CROSS JOIN usage_routes r ON r.id=e.route"),
        None => ("", "usage_routes r CROSS JOIN usage_events e ON e.route=r.id"),
    };
    let sql = format!(
        "{with}
         SELECT COUNT(*) FILTER (WHERE e.ts<=?1),MAX(e.ts) FILTER (WHERE e.ts<=?1),COUNT(*) FILTER (WHERE e.ts>?1),
                (SELECT CAST(value AS INTEGER) FROM metadata WHERE key='{UNPRICED_APPENDED}')
         FROM {from}
         WHERE json_extract(r.signature,'$[4]')='unpriced' AND e.cost_usd IS NULL"
    );
    let pending =
        |r: &rusqlite::Row<'_>| Ok(Pending { count: r.get(0)?, latest: r.get(1)?, later: r.get(2)?, appended: r.get::<_, Option<i64>>(3)?.unwrap_or(0) });
    Ok(match after {
        Some(last) => conn.query_row(&sql, params![now, last.latest.unwrap_or(i64::MIN), unpriced_key(last.appended)], pending)?,
        None => conn.query_row(&sql, params![now], pending)?,
    })
}

/// What a refresh did.
#[derive(Clone, Debug)]
pub enum Refresh {
    /// Nothing new to examine under this price table.
    Skipped,
    /// A repair pass ran; `conflict` means another writer repriced a planned row first, nothing
    /// was written, and the next refresh re-examines.
    Repaired(RepairReport),
}

#[derive(Clone)]
struct Checked {
    revision: String,
    pending: Pending,
    stamp: String,
    /// What other connections had committed by the time `pending` was counted, or a little before it ([`elsewhere`]).
    elsewhere: String,
    /// `pending` was counted by an earlier process: `elsewhere` tells nothing of what was committed between the two.
    recalled: bool,
}

/// The part of a commit stamp that moves only when another connection commits (`data_version`).
fn elsewhere(stamp: &str) -> String {
    stamp.rsplit_once(':').map_or(stamp, |(_, shared)| shared).to_owned()
}

/// What a refresh has to examine.
struct Due {
    pending: Pending,
    /// The check it goes on from: every unpriced record it counts up to its latest was examined.
    after: Option<Pending>,
    /// How many records are to be examined.
    records: i64,
    /// [`Checked::elsewhere`] of `pending`.
    elsewhere: String,
}

#[derive(Default)]
struct State {
    checked: Option<Checked>,
    /// The last check was read back from the ledger ([`CHECK_NOTE`]), or there was none to read.
    loaded: bool,
    /// What the ledger holds as the last check (its revision and pending), so an unchanged one is not written again.
    noted: Option<(String, Pending)>,
    running: bool,
    waiters: Vec<ReplyTx<()>>,
}

/// The `metadata` row the last check is kept in between starts (`{"key","count","latest","later","appended"}`): without it
/// each start examined every unpriced record again (about 73 MB of the ledger read at each start).
const CHECK_NOTE: &str = "unpricedChecked";

/// One refresh at a time per ledger; a caller that arrives meanwhile waits for it and then
/// re-evaluates (an unchanged ledger skips).
pub struct UsageRefresher {
    pricer: Arc<dyn Pricer>,
    cpu_bulk: CpuBulk,
    state: Mutex<State>,
    /// The import of the earlier daemon's usage history; absent until [`enable_history`](Self::enable_history).
    history: OnceLock<HistoryImporter>,
}

/// Ends a refresh however it ends: frees the slot and wakes its waiters.
struct Running<'a>(&'a UsageRefresher);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        let waiters = {
            let mut state = self.0.lock();
            state.running = false;
            std::mem::take(&mut state.waiters)
        };
        for waiter in waiters {
            waiter.send(());
        }
    }
}

impl UsageRefresher {
    pub fn new(pricer: Arc<dyn Pricer>, cpu_bulk: CpuBulk) -> Arc<Self> {
        Arc::new(Self { pricer, cpu_bulk, state: Mutex::new(State::default()), history: OnceLock::new() })
    }

    /// Statistics reads import the usage history the earlier daemon left under `data_dir`
    /// (`importUsageHistory`): the legacy usage-rollup document, the gateway store, the rotated
    /// agent traces and the earlier daemon's read-only database, once, whatever is not in the
    /// ledger yet. The first call wins.
    pub fn enable_history(&self, data_dir: PathBuf, maintenance: MaintenanceIo) {
        self.enable_history_from(data_dir, maintenance, Arc::new(Postgres));
    }

    /// [`enable_history`](Self::enable_history) with another source of the database's rows.
    pub fn enable_history_from(&self, data_dir: PathBuf, maintenance: MaintenanceIo, trace: Arc<dyn OriginalTrace>) {
        let importer = HistoryImporter::new(data_dir, maintenance, self.cpu_bulk, self.pricer.clone(), trace);
        let _ = self.history.set(importer);
    }

    /// The import of a statistics read; a ledger without history enabled has nothing to import.
    pub(crate) async fn import_history(&self, writer: &Arc<UsageWriter>, now_ms: i64) -> Result<()> {
        if let Some(history) = self.history.get() {
            history.ensure(writer, now_ms).await?;
        }
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `refreshUnpricedUsageAsync`. `now_ms` is the clock at the call (`Date.now()`).
    pub async fn refresh(&self, writer: &Arc<UsageWriter>, reader: &Arc<UsageReader>, now_ms: i64) -> Result<Refresh> {
        let _running = loop {
            let wait = {
                let mut state = self.lock();
                if state.running {
                    let (tx, rx) = reply();
                    state.waiters.push(tx);
                    Some(rx)
                } else {
                    state.running = true;
                    None
                }
            };
            match wait {
                Some(rx) => {
                    let _ = rx.await;
                }
                None => break Running(self),
            }
        };
        self.run(writer, reader, now_ms).await
    }

    async fn run(&self, writer: &Arc<UsageWriter>, reader: &Arc<UsageReader>, now: i64) -> Result<Refresh> {
        if !self.pricer.ready() {
            return Ok(Refresh::Skipped);
        }
        let revision = self.pricer.repricing_key();
        // Taken before anything is read: a commit landing later moves the stamp again, so the
        // next refresh can never skip it.
        let stamp = writer.commit_stamp().await?;
        let committed = elsewhere(&stamp);
        // Taken with the stamp, before the unpriced records are read, so an append landing later shows at the next refresh.
        let appended = writer.note(UNPRICED_APPENDED).await?.and_then(|count| count.parse().ok()).unwrap_or(0);
        let held = self.lock().checked.clone();
        let previous = match held {
            Some(checked) => Some(checked),
            None => self.noted_check(writer, &committed).await,
        }
        .filter(|p| p.revision == revision);
        // Never behind the records already examined: a caller that waited for another refresh asked at an earlier clock.
        let bound = previous.as_ref().and_then(|p| p.pending.latest).map_or(now, |latest| latest.max(now));
        // A record timed after the last check's bound is still to be examined, whatever was written since.
        if let Some(p) = previous.as_ref().filter(|p| p.pending.later == 0) {
            if p.stamp == stamp {
                return Ok(Refresh::Skipped);
            }
            // Under the same table, records become unpriced only by being appended, and the ledger counts those in the
            // order they come ([`UNPRICED_APPENDED`]), whatever their times: when the count has not moved nothing new is to
            // be examined. Another connection's commit may have taken records away, so they are counted again.
            if p.pending.appended == appended && p.elsewhere == committed {
                self.keep(writer, Checked { stamp, ..p.clone() }).await;
                return Ok(Refresh::Skipped);
            }
        }
        let Due { pending, after, records, elsewhere } = due(writer, reader, previous.as_ref(), committed, bound).await?;
        if records == 0 {
            self.keep(writer, Checked { revision, pending, stamp, elsewhere, recalled: false }).await;
            return Ok(Refresh::Skipped);
        }
        let options = RepairOptions { through_ts: bound, only_unpriced: true, ..RepairOptions::default() };
        let candidates = match after {
            Some(last) => reader.repair_candidates_after(options.clone(), last).await?,
            None => reader.repair_candidates(options.clone()).await?,
        };
        let (report, changes) = {
            let pricer = self.pricer.clone();
            let plan_options = options.clone();
            let job = move |_: &mixdog_rt::InLane<CpuBulk>| plan_repair(candidates, &plan_options, &mut |request| pricer.price(request));
            self.cpu_bulk
                .submit(&CancellationToken::new(), job)
                .map_err(|_| LedgerError::Busy { queue: "cpu-bulk" })?
                .await
                .map_err(|_| LedgerError::Stopped)??
        };
        let result = writer.apply_repair(report, changes, options, now).await?;
        if result.conflict {
            return Ok(Refresh::Repaired(result));
        }
        // A pass that changed nothing left the unpriced records as they were counted.
        let (settled, elsewhere) = if result.changes.is_empty() {
            (pending, elsewhere)
        } else {
            let (settled, elsewhere) = recount(writer, reader, after, elsewhere, bound).await?;
            // A record appended during the pass is in this count and was not examined: the check is not kept, and the next
            // refresh examines it.
            if settled.appended != pending.appended {
                return Ok(Refresh::Repaired(result));
            }
            (settled, elsewhere)
        };
        self.keep(writer, Checked { revision, pending: settled, stamp, elsewhere, recalled: false }).await;
        Ok(Refresh::Repaired(result))
    }

    /// The last check as the ledger keeps it ([`CHECK_NOTE`]), read once per process. Its stamp is empty: a commit stamp is
    /// the process's own, so the first refresh after a start always looks at what was appended since. What others had
    /// `committed` before that refresh is not known to be in its count: the first append has every record counted.
    async fn noted_check(&self, writer: &Arc<UsageWriter>, committed: &str) -> Option<Checked> {
        if std::mem::replace(&mut self.lock().loaded, true) {
            return None;
        }
        let text = writer.note(CHECK_NOTE).await.ok().flatten()?;
        let value: serde_json::Value = serde_json::from_str(&text).ok()?;
        let revision = value.get("key")?.as_str()?.to_owned();
        let pending = Pending {
            count: value.get("count")?.as_i64()?,
            latest: value.get("latest").and_then(serde_json::Value::as_i64),
            later: value.get("later")?.as_i64()?,
            appended: value.get("appended")?.as_str()?.parse().ok()?,
        };
        self.lock().noted = Some((revision.clone(), pending));
        Some(Checked { revision, pending, stamp: String::new(), elsewhere: committed.to_owned(), recalled: true })
    }

    /// Records `checked` as the last check, and in the ledger when its revision or pending moved. A failed write only means
    /// the next start checks again.
    async fn keep(&self, writer: &Arc<UsageWriter>, checked: Checked) {
        let note = (checked.revision.clone(), checked.pending);
        let changed = {
            let mut state = self.lock();
            state.checked = Some(checked);
            state.loaded = true;
            state.noted.as_ref() != Some(&note)
        };
        if changed {
            let (key, Pending { count, latest, later, appended }) = &note;
            let text = serde_json::json!({ "key": key, "count": count, "latest": latest, "later": later, "appended": appended.to_string() }).to_string();
            if writer.put_note(CHECK_NOTE, text).await.is_ok() {
                self.lock().noted = Some(note);
            }
        }
    }
}

/// The records `last` did not examine, and what other connections had committed once they were read.
async fn newer(writer: &Arc<UsageWriter>, reader: &Arc<UsageReader>, last: Pending, now: i64) -> Result<(Pending, String)> {
    let newer = reader.unpriced_after(now, last).await?;
    Ok((newer, elsewhere(&writer.commit_stamp().await?)))
}

/// Counts what was appended since the last check. When the records found after it are as many as the counter says were
/// appended, none is missing: an earlier release counts a record without keeping its id, and only the last ids are kept. The
/// count before them then holds, unless another connection committed since: a repricing or a deletion made there shows only
/// in a count of every record.
async fn due(writer: &Arc<UsageWriter>, reader: &Arc<UsageReader>, previous: Option<&Checked>, committed: String, now: i64) -> Result<Due> {
    let every = |pending: Pending, elsewhere: String| Due { pending, after: None, records: pending.count, elsewhere };
    let Some(checked) = previous else {
        return Ok(every(reader.unpriced_pending(now).await?, committed));
    };
    let last = checked.pending;
    let (newer, elsewhere) = newer(writer, reader, last, now).await?;
    let pending = last.with(newer);
    let none_missing = last.finds_all(newer);
    if none_missing && !checked.recalled && checked.elsewhere == elsewhere {
        return Ok(Due { pending, after: Some(last), records: newer.count, elsewhere });
    }
    let whole = reader.unpriced_pending(now).await?;
    if none_missing && pending == whole {
        return Ok(Due { pending, after: Some(last), records: newer.count, elsewhere });
    }
    // Records were only taken away: the ones left were examined.
    if whole.appended == last.appended && last.later == 0 {
        return Ok(Due { pending: whole, after: None, records: 0, elsewhere });
    }
    Ok(every(whole, elsewhere))
}

/// The count after a pass over the records past `after`, or over all of them, and its [`Checked::elsewhere`]; `counted` is
/// that of the count before the pass.
async fn recount(writer: &Arc<UsageWriter>, reader: &Arc<UsageReader>, after: Option<Pending>, counted: String, now: i64) -> Result<(Pending, String)> {
    let Some(last) = after else {
        return Ok((reader.unpriced_pending(now).await?, counted));
    };
    let (newer, elsewhere) = newer(writer, reader, last, now).await?;
    let settled = if elsewhere == counted { last.with(newer) } else { reader.unpriced_pending(now).await? };
    Ok((settled, elsewhere))
}

#[cfg(test)]
mod tests;
