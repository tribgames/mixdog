//! `thread/getSessionUsage` (`usage-stats-api.mjs` `getSessionUsage`): one session's totals from
//! its first request, plus the sessions it names and, on request, the agents it ran.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::accounts::ACCOUNT_PROVIDERS;
use mixdog_ai::accounts::AccountStore;
use mixdog_app_protocol::v2::params::ThreadGetSessionUsageParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::service::Admit;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::failed;
use mixdog_core_base::support::wrong_method;
use mixdog_core_ports::ports::memory_source::ThreadMessages;
use mixdog_core_ports::ports::route::has_session;
use mixdog_core_ports::ports::route::header_names_session;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_ledger::stats::session_usage_snapshot;
use serde_json::Map;
use serde_json::Value;
use sha2::Digest;
use sha2::Sha256;

use super::DOMAIN;
use super::LedgerAccess;
use crate::domains::ai_account::failure::ledger_failure;

const METHOD: &str = "thread/getSessionUsage";
const MAX_SESSION_USAGE_IDS: usize = 64;

/// `accountScopedSessionId`: the provider-side session one account sent a session under.
pub fn account_scoped_session_id(provider: &str, account_id: &str, session_id: &str) -> String {
    let digest = Sha256::digest(format!("{provider}:{account_id}:{session_id}"));
    format!("account-{}", digest.iter().map(|b| format!("{b:02x}")).collect::<String>())
}

/// `otherSessionIds`: the distinct non-empty ids named beside the caller's own, at most 64.
pub fn other_session_ids(options: Option<&Value>, session_id: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for id in options.and_then(|o| o.get("sessionIds")).and_then(Value::as_array).into_iter().flatten() {
        if let Some(id) = id.as_str().filter(|id| !id.is_empty() && *id != session_id)
            && !ids.iter().any(|seen| seen == id)
        {
            ids.push(id.to_owned());
        }
        if ids.len() >= MAX_SESSION_USAGE_IDS {
            break;
        }
    }
    ids
}

pub struct SessionUsageService {
    ledger: Arc<dyn LedgerAccess>,
    accounts: AccountStore,
    /// The thread records, for whether a thread has its session yet (`has_session`).
    threads: Arc<dyn ThreadState>,
    messages: Arc<dyn ThreadMessages>,
}

impl SessionUsageService {
    pub fn new(ledger: Arc<dyn LedgerAccess>, accounts: AccountStore, threads: Arc<dyn ThreadState>, messages: Arc<dyn ThreadMessages>) -> Arc<Self> {
        Arc::new(Self { ledger, accounts, threads, messages })
    }

    /// `sessionUsageIdsFor`: the session's own id and the per-account ids it sent under.
    fn ids_for(scopes: &[(&'static str, Vec<String>)], session_id: &str) -> Vec<String> {
        let mut ids = vec![session_id.to_owned()];
        for (provider, accounts) in scopes {
            ids.extend(accounts.iter().map(|account| account_scoped_session_id(provider, account, session_id)));
        }
        ids
    }

    /// `accountScopes`: an unreadable pool leaves that provider's older records out.
    async fn scopes(&self) -> Vec<(&'static str, Vec<String>)> {
        let mut scopes = Vec::new();
        for provider in ACCOUNT_PROVIDERS {
            if let Ok(accounts) = self.accounts.accounts(provider).await {
                scopes.push((provider, accounts.into_iter().map(|account| account.id).collect()));
            }
        }
        scopes
    }

    async fn totals(&self, ids: Vec<String>, owners: Vec<String>) -> Result<Value, CoreError> {
        let ledger = self.ledger.ledger().await.map_err(|e| ledger_failure(e, DOMAIN))?;
        let bucket = ledger.session_usage(ids, owners).await.map_err(|e| ledger_failure(e, DOMAIN))?;
        Ok(session_usage_snapshot(&bucket))
    }

    /// A session on an ACP agent's route whose turns carried no measured tokens is counted by what the agent says its
    /// context holds. An agent that reported nothing countable leaves the session no figure, not zero.
    async fn read_as_agent_reports(&self, session_id: &str, totals: &mut Value) {
        let Ok(header) = self.threads.header(&ThreadId::from(session_id)).await else { return };
        if !header.get("provider").and_then(Value::as_str).is_some_and(|provider| provider.starts_with("acp-")) {
            return;
        }
        let Some(totals) = totals.as_object_mut() else { return };
        let count = |key: &str| totals.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        if count("tokens") > 0.0 && count("unmeasuredTurns") < count("turns") {
            return;
        }
        let stale = header.get("lastContextTokensStaleAfterCompact") == Some(&Value::Bool(true));
        let reported = header.get("lastContextTokens").and_then(Value::as_f64).filter(|used| *used > 0.0 && !stale);
        match reported {
            Some(used) => {
                totals.insert("tokens".into(), serde_json::json!(used));
                totals.insert("unmeasuredTurns".into(), serde_json::json!(0));
            }
            None if totals.get("tokens").and_then(Value::as_f64).is_none_or(|tokens| tokens == 0.0) => {
                totals.shift_remove("tokens");
            }
            None => {}
        }
    }

    /// The cache hit rate the session's own readout shows, `null` when it shows none; no value for a session whose record
    /// keeps no readout, whose rate is the ledger's.
    async fn conversation_cache_hit(&self, session_id: &str) -> Option<Value> {
        let header = self.threads.header(&ThreadId::from(session_id)).await.ok()?;
        let readout = header.get("usageReadout").filter(|readout| readout.is_object())?;
        Some(mixdog_agent::compact::pressure::conversation_cache_hit(readout).map_or(Value::Null, Value::from))
    }

    pub async fn read(&self, session_id: &str, options: Option<&Value>) -> Result<Value, CoreError> {
        let others = other_session_ids(options, session_id);
        let agents = options.and_then(|o| o.get("agents")) == Some(&Value::Bool(true));
        let scopes = self.scopes().await;
        let mut result = Map::new();
        result.insert("sessionId".into(), Value::String(session_id.to_owned()));
        if let Value::Object(own) = self.totals(Self::ids_for(&scopes, session_id), vec![]).await? {
            result.extend(own);
        }
        if let Some(rate) = self.conversation_cache_hit(session_id).await {
            result.insert("cacheHitRate".into(), rate);
        }
        if agents {
            let named = others.iter().flat_map(|id| Self::ids_for(&scopes, id)).collect();
            result.insert("agents".into(), self.totals(named, vec![session_id.to_owned()]).await?);
        }
        if others.is_empty() {
            return Ok(Value::Object(result));
        }
        let mut sessions = Map::new();
        for id in &others {
            let mut totals = self.totals(Self::ids_for(&scopes, id), vec![]).await?;
            self.read_as_agent_reports(id, &mut totals).await;
            sessions.insert(id.clone(), totals);
        }
        result.insert("sessions".into(), Value::Object(sessions));
        Ok(Value::Object(result))
    }
}

#[async_trait]
impl DomainService for SessionUsageService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        if req.method.as_str() != METHOD {
            return Err(wrong_method(DOMAIN, req.method.as_str()));
        }
        let params: ThreadGetSessionUsageParams = decode(&req)?;
        // No session is `getSessionId()` null: the answer is null.
        let Some(thread) = params.thread_id else { return Ok(Reply::Value(Value::Null)) };
        // A thread with no session yet is `getSessionId()` null as well. A thread the directory does not know is a session
        // that ran and is gone: its totals are still in the ledger.
        if let Ok(header) = self.threads.header(&thread).await {
            // The conversation is read only to find a session on a header that names no model: the read loads every stored row
            // of the thread (and waits on its actor), and a seated route, which is every running thread, needs none of it.
            let rows =
                if header_names_session(&header) { Vec::new() } else { self.messages.messages(&thread).await.map_err(|e| failed(DOMAIN, e.to_string()))? };
            if !has_session(&header, &rows) {
                return Ok(Reply::Value(Value::Null));
            }
        }
        self.read(thread.as_str(), params.options.as_ref()).await.map(Reply::Value)
    }

    fn methods(&self) -> &'static [&'static str] {
        &[METHOD]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}
