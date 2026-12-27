//! `thread/getSessionUsage`: the ids a session sent under, which threads answer null, and when a thread's conversation is read.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test fixture I/O")]

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use mixdog_ai::accounts::AccountStore;
use mixdog_ai::oauth::CredentialIo;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::{Method, ThreadId};
use mixdog_core_api::{CoreRequest, DomainService, Reply};
use mixdog_core_ports::ports::threads::{Section, ThreadState};
use mixdog_ledger::ledger::UsageLedger;
use mixdog_ledger::reader::UsageReader;
use mixdog_ledger::refresh::{Pricer, UsageRefresher};
use mixdog_ledger::repair::{PriceRequest, Priced};
use mixdog_ledger::writer::UsageWriter;
use mixdog_store::schema::record::Header;
use mixdog_tools::orch::util::PortError;
use serde_json::{Map, Value, json};

use super::session_usage::SessionUsageService;
use super::session_usage::{account_scoped_session_id, other_session_ids};

struct NoPrices;

impl Pricer for NoPrices {
    fn revision(&self) -> String {
        String::new()
    }
    fn price(&self, _: &PriceRequest) -> mixdog_ledger::Result<Priced> {
        Ok(Priced { cost_usd: None, rates: None })
    }
}

#[derive(Default)]
struct Records {
    unseated: Mutex<HashSet<String>>,
    gone: HashSet<String>,
    message_reads: AtomicUsize,
    /// Header members of threads that carry more than the model.
    extra: std::collections::HashMap<String, Value>,
}

#[async_trait::async_trait]
impl ThreadState for Records {
    async fn header(&self, thread: &ThreadId) -> Result<Header, PortError> {
        if self.gone.contains(thread.as_str()) {
            return Err(PortError::Failed { capability: "threads".into(), message: "no such thread".into() });
        }
        let mut header = Header::new();
        if !self.unseated.lock().unwrap().contains(thread.as_str()) {
            header.insert("model".into(), json!("harness-model"));
        }
        if let Some(Value::Object(extra)) = self.extra.get(thread.as_str()) {
            header.extend(extra.clone());
        }
        Ok(header)
    }
    async fn patch_header(&self, _: &ThreadId, _: Map<String, Value>, _: Vec<String>) -> Result<(), PortError> {
        unreachable!("the usage read writes no header")
    }
    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &mixdog_core_ports::ports::threads::RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, PortError> {
        mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
    }
    async fn patch_header_if(
        &self,
        _: &ThreadId,
        _: Map<String, Value>,
        _: Map<String, Value>,
        _: Vec<String>,
    ) -> Result<Option<Map<String, Value>>, PortError> {
        unreachable!("the usage read writes no header")
    }
    async fn store_header(&self, thread: &ThreadId, write: mixdog_core_ports::ports::threads::HeaderWrite) -> mixdog_core_ports::ports::threads::HeaderStored {
        mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
    }
    fn log_identity(&self, _: &ThreadId) -> Option<String> {
        None
    }
    /// This fake holds nothing but the header it answers.
    async fn held_fields(
        &self,
        thread: &ThreadId,
        keys: &'static [&'static str],
    ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
        Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
    }
    async fn publish(&self, _: &ThreadId, _: Section) -> Result<(), PortError> {
        unreachable!("the usage read publishes no section")
    }
}

#[async_trait::async_trait]
impl mixdog_core_ports::ports::memory_source::ThreadMessages for Records {
    async fn messages(&self, _: &ThreadId) -> Result<Vec<Value>, PortError> {
        self.message_reads.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }
}

async fn service(dir: &tempfile::TempDir, threads: Arc<Records>) -> Arc<SessionUsageService> {
    let path = dir.path().join("ledger.sqlite");
    let tokens = mixdog_rt::testing::tokens();
    let writer = UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).unwrap();
    writer.sums_built().await.unwrap();
    let reader = UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
    let ledger = UsageLedger { writer, reader, refresher: UsageRefresher::new(Arc::new(NoPrices), tokens.cpu_bulk) };
    let accounts = AccountStore::new(dir.path().join("accounts"), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    SessionUsageService::new(Arc::new(Arc::new(ledger)), accounts, threads.clone(), threads)
}

async fn usage_of(service: &SessionUsageService, thread: &str, options: Option<Value>) -> Value {
    let mut params = json!({ "threadId": thread });
    if let Some(options) = options {
        params["options"] = options;
    }
    let request = CoreRequest { method: Method("thread/getSessionUsage"), params, op: None, ctx: CallContext::internal("session-usage-test") };
    let Ok(Reply::Value(got)) = service.call(request).await else { panic!("{thread}: a value reply") };
    got
}

#[test]
fn an_account_sends_a_session_under_the_sha256_of_its_provider_account_and_session() {
    assert_eq!(
        account_scoped_session_id("anthropic-oauth", "7d1f3c52-0a4e-4b8e-9c61-2f5a6b3d8e10", "sess_a"),
        "account-da4249513ad617d74ac15d7d02ae9d535c5d753418285bd6c6867fe3f2e4e507"
    );
}

#[test]
fn the_other_sessions_named_are_distinct_non_empty_and_at_most_sixty_four() {
    let named = json!({ "sessionIds": ["b", "", "own", "b", "c", 7] });
    assert_eq!(other_session_ids(Some(&named), "own"), ["b", "c"]);
    assert!(other_session_ids(None, "own").is_empty());
    let many = json!({ "sessionIds": (0..100).map(|n| format!("s{n}")).collect::<Vec<_>>() });
    let ids = other_session_ids(Some(&many), "own");
    assert_eq!((ids.len(), ids[0].as_str(), ids[63].as_str()), (64, "s0", "s63"));
}

/// The context an agent reports stands in for its tokens only while the ledger measured none of them: a measured session
/// reads the ledger's total, a floor where some of its turns went unmeasured.
#[tokio::test]
async fn a_measured_agent_sessions_row_figure_is_the_ledgers_total() {
    let dir = tempfile::tempdir().unwrap();
    let extra = ["measured", "partly", "unmeasured"]
        .map(|id| (id.to_owned(), json!({ "provider": "acp-antigravity", "lastContextTokens": 9606 })))
        .into_iter()
        .collect();
    let service = service(&dir, Arc::new(Records { extra, ..Records::default() })).await;
    let row = |id: &str, session: &str, input: f64, output: f64, known: bool| -> mixdog_ledger::append::UsageRecord {
        serde_json::from_value(json!({
            "id": id, "ts": 1_767_268_800_000_i64, "day": "2026-01-01", "provider": "acp-antigravity", "model": "m", "kind": "oauth",
            "sessionId": session, "ownerSessionId": "lead", "sourceType": "cli", "input": input, "output": output, "cacheRead": 0,
            "cacheWrite": 0, "costUsd": null, "costSource": "unpriced", "origin": "live", "durationMs": 1,
            "rates": if known { Value::Null } else { json!("{\"inputTokensKnown\":false}") },
        }))
        .unwrap()
    };
    let mut ledger = mixdog_ledger::db::Connection::open(dir.path().join("ledger.sqlite")).unwrap();
    let rows = [
        row("a", "measured", 40_000_000.0, 1_560_000.0, true),
        row("b", "partly", 50_000.0, 10.0, true),
        row("c", "partly", 0.0, 0.0, false),
        row("d", "unmeasured", 0.0, 70.0, false),
    ];
    mixdog_ledger::append::append_batch(&mut ledger, &rows).unwrap();
    let asked = usage_of(&service, "lead", Some(json!({ "sessionIds": ["measured", "partly", "unmeasured"], "agents": true }))).await;
    let sessions = &asked["sessions"];
    let of = |id: &str| (sessions[id]["tokens"].as_f64().unwrap(), sessions[id]["unmeasuredTurns"].as_f64().unwrap());
    assert_eq!((of("measured"), of("partly"), of("unmeasured")), ((41_560_000.0, 0.0), (50_010.0, 1.0), (9606.0, 0.0)));
}
