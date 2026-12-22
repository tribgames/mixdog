//! The client notifications `client/activity{at}` (read by the heartbeat's idle gate),
//! `client/draftRoute{providers}` (reconciles ACP standby servers with active New Task drafts), and
//! `client/perfLog{line}`, which writes `[mixdog-service] <line>` to stderr only when
//! `MIXDOG_DESKTOP_PERF=1`. None has a reply or loads a session.

use std::collections::BTreeSet;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_app_protocol::v2::host::ClientActivityParams;
use mixdog_app_protocol::v2::host::ClientDraftRouteParams;
use mixdog_app_protocol::v2::host::ClientPerfLogParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use serde_json::Value;

use mixdog_core_base::support::wrong_method;

/// The consumer of the user's last input: the Mixy heartbeat (`noteUserInput`), which clamps
/// the time to now, keeps the latest and persists it.
pub trait AppInputSink: Send + Sync {
    /// `at_ms`: milliseconds since the Unix epoch, always positive.
    fn note_user_input(&self, at_ms: i64);
}

/// Where a renderer perf line goes.
pub trait PerfSink: Send + Sync {
    fn line(&self, line: &str);
}

/// Reconciles prewarmed ACP standby servers with the deduplicated union of providers demanded across live connections.
pub trait DraftRouteSink: Send + Sync {
    fn sync_providers(&self, providers: &[String]);
}

/// No-op [`DraftRouteSink`] for compositions or tests without ACP standby warming.
pub struct NoopDraftRoute;

impl DraftRouteSink for NoopDraftRoute {
    fn sync_providers(&self, _providers: &[String]) {}
}

/// `console.error("[mixdog-service] " + line)` when the desktop's perf switch is on.
pub struct StderrPerf {
    enabled: bool,
}

impl StderrPerf {
    /// `enabled`: `MIXDOG_DESKTOP_PERF == "1"`.
    pub fn new(enabled: bool) -> Self {
        Self { enabled }
    }
}

impl PerfSink for StderrPerf {
    fn line(&self, line: &str) {
        if self.enabled {
            mixdog_rt::node_console_error!("[mixdog-service] {line}");
        }
    }
}

#[derive(Default)]
struct DraftRouteDemand {
    by_connection: HashMap<ConnectionId, BTreeSet<String>>,
    active: Vec<String>,
}

impl DraftRouteDemand {
    fn union(&self) -> Vec<String> {
        let mut combined = BTreeSet::new();
        for providers in self.by_connection.values() {
            combined.extend(providers.iter().cloned());
        }
        combined.into_iter().collect()
    }
}

pub struct ClientService {
    input: Arc<dyn AppInputSink>,
    perf: Arc<dyn PerfSink>,
    draft_routes: Arc<dyn DraftRouteSink>,
    demanded: Mutex<DraftRouteDemand>,
}

impl ClientService {
    pub fn new(input: Arc<dyn AppInputSink>, perf: Arc<dyn PerfSink>, draft_routes: Arc<dyn DraftRouteSink>) -> Arc<Self> {
        Arc::new(Self { input, perf, draft_routes, demanded: Mutex::default() })
    }

    fn set_connection_providers(&self, connection: ConnectionId, providers: Vec<String>) {
        let normalized: BTreeSet<String> = providers.into_iter().map(|provider| provider.trim().to_owned()).filter(|provider| !provider.is_empty()).collect();
        let mut demanded = self.demanded.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if normalized.is_empty() {
            demanded.by_connection.remove(&connection);
        } else {
            demanded.by_connection.insert(connection, normalized);
        }
        let next = demanded.union();
        if next != demanded.active || !next.is_empty() {
            demanded.active = next.clone();
            self.draft_routes.sync_providers(&next);
        }
    }

    /// Releases any draft providers held by `connection` and reconciles standbys when no remaining connection demands them.
    pub fn connection_closed(&self, connection: ConnectionId) {
        let mut demanded = self.demanded.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if demanded.by_connection.remove(&connection).is_none() {
            return;
        }
        let next = demanded.union();
        if next != demanded.active {
            demanded.active = next.clone();
            self.draft_routes.sync_providers(&next);
        }
    }
}

#[async_trait]
impl DomainService for ClientService {
    /// The namespace has notifications only.
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        Err(wrong_method("client", req.method.as_str()))
    }

    fn methods(&self) -> &'static [&'static str] {
        &["client/activity", "client/draftRoute", "client/perfLog"]
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        // A notification has no reply to carry a refusal: params that do not decode, and a
        // time that is not positive (`ipc-validation.ts`), are dropped.
        match method.as_str() {
            "client/activity" => {
                if let Ok(ClientActivityParams { at }) = serde_json::from_value(params)
                    && at > 0
                {
                    self.input.note_user_input(at);
                }
            }
            "client/draftRoute" => {
                if let Ok(ClientDraftRouteParams { providers }) = serde_json::from_value(params) {
                    self.set_connection_providers(from, providers);
                }
            }
            "client/perfLog" => {
                if let Ok(ClientPerfLogParams { line }) = serde_json::from_value(params) {
                    self.perf.line(&line);
                }
            }
            _ => {}
        }
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests;
