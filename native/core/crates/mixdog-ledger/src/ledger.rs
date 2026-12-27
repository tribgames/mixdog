use std::collections::BTreeMap;
use std::sync::Arc;

use serde_json::Value;

use crate::error::Result;
use crate::quota::QuotaHistoryOptions;
use crate::reader::UsageReader;
use crate::refresh::UsageRefresher;
use crate::stats::UsageRequestsOptions;
use crate::stats::UsageStatsOptions;
use crate::writer::UsageWriter;

#[derive(Clone)]
pub struct UsageLedger {
    pub writer: Arc<UsageWriter>,
    pub reader: Arc<UsageReader>,
    pub refresher: Arc<UsageRefresher>,
}

impl UsageLedger {
    /// `getUsageStats`: settle the queued writes, import the legacy history that is not in the
    /// ledger yet, then read; unpriced records are refreshed behind the read ([`Self::refresh_behind`]).
    pub async fn get_usage_stats(&self, options: UsageStatsOptions, clock: impl Fn() -> i64) -> Result<Value> {
        self.writer.settle_writes().await;
        self.refresher.import_history(&self.writer, clock()).await?;
        self.refresh_behind(clock());
        let stamp = self.writer.commit_stamp().await?;
        self.reader.stamped_stats(stamp, options, clock()).await
    }

    /// Starts a refresh of the unpriced records and waits for none of it: a new price table has it price and write
    /// thousands. What it changes the writer tells like any commit ([`crate::writer::UsageChanged`]), and the figures are
    /// read again.
    fn refresh_behind(&self, now: i64) {
        let ledger = self.clone();
        drop(mixdog_rt::spawn("usage.refresh", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = ledger.refresher.refresh(&ledger.writer, &ledger.reader, now).await {
                mixdog_rt::node_stderr!("[usage-ledger] unpriced records were not refreshed: {error}");
            }
        }));
    }

    /// Has what earlier releases stored wrong corrected behind everything else, once per ledger ([`crate::corrections`]).
    pub fn correct_behind(&self, now: i64) {
        let (writer, reader) = (Arc::downgrade(&self.writer), self.reader.clone());
        drop(mixdog_rt::spawn("usage.corrections", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = crate::corrections::correct_once(writer, reader, now).await {
                mixdog_rt::node_stderr!("[usage-ledger] records of earlier releases were not corrected: {error}");
            }
        }));
    }

    /// `getUsageRequests`: settle, then read one page.
    pub async fn get_usage_requests(&self, options: UsageRequestsOptions, real_now: i64) -> Result<Value> {
        self.writer.settle_writes().await;
        self.reader.usage_requests(options, real_now).await
    }

    /// `getQuotaHistory` (before the account service adds its labels): settle, then read.
    pub async fn get_quota_history(&self, options: QuotaHistoryOptions, in_use: BTreeMap<String, String>, now: i64) -> Result<Value> {
        self.writer.settle_writes().await;
        self.reader.quota_history(options, in_use, now).await
    }

    /// The totals of the sessions named, after the queued writes settle (`readSessionUsage`).
    pub async fn session_usage(&self, session_ids: Vec<String>, owner_ids: Vec<String>) -> Result<Value> {
        self.writer.settle_writes().await;
        self.reader.session_usage(session_ids, owner_ids).await
    }
}
