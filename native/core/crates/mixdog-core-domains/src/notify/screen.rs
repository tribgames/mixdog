//! The sessions the desktop UI is looking at (`ui/screenSessions/changed`). Each notification carries the whole effective
//! set (focus, visibility and minimize already applied by the host); the latest one wins, and a
//! detached UI is an empty set.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_app_protocol::v2::host::UiScreenSessionsChangedParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_remote::registry::{DeviceRegistry, ScreenReport};
use serde_json::Value;

use mixdog_core_base::support::wrong_method;

const CHANGED: &str = "ui/screenSessions/changed";

pub struct ScreenSessions {
    latest: Mutex<Option<(ConnectionId, HashSet<String>)>>,
    /// A paired phone sends the same notification over its relay connection; its set belongs to
    /// that connection in the registry and never replaces the desktop's.
    registry: Arc<DeviceRegistry>,
}

impl ScreenSessions {
    pub fn new(registry: Arc<DeviceRegistry>) -> Self {
        Self { latest: Mutex::new(None), registry }
    }

    fn latest(&self) -> std::sync::MutexGuard<'_, Option<(ConnectionId, HashSet<String>)>> {
        self.latest.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    pub fn shows(&self, session_id: &str) -> bool {
        self.latest().as_ref().is_some_and(|(_, ids)| ids.contains(session_id))
    }

    /// The composition calls this when a connection closes: the UI that sent the latest set is gone.
    pub fn connection_closed(&self, connection: ConnectionId) {
        let mut latest = self.latest();
        if latest.as_ref().is_some_and(|(owner, _)| *owner == connection) {
            *latest = None;
        }
    }
}

#[async_trait]
impl DomainService for ScreenSessions {
    fn methods(&self) -> &'static [&'static str] {
        &[CHANGED]
    }

    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        Err(wrong_method("ui", req.method.as_str()))
    }

    fn notify(&self, method: Method, params: Value, from: ConnectionId) -> Admit {
        if method.as_str() == CHANGED
            && let Ok(params) = serde_json::from_value::<UiScreenSessionsChangedParams>(params)
        {
            let ids: Option<HashSet<String>> = params.session_ids.map(|ids| ids.into_iter().collect());
            let report = ScreenReport {
                sessions: ids.clone(),
                browser_id: params.browser_id.as_deref(),
                visualize: params.visualize_session_ids.as_deref(),
                foreground: params.foreground,
            };
            if !self.registry.report_screen(from.0, report)
                && let Some(ids) = ids
            {
                *self.latest() = Some((from, ids));
            }
        }
        Admit::Accepted
    }
}
