use std::sync::{Arc, OnceLock};

use async_trait::async_trait;
use mixdog_core::run_host::late::Bound;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_tools::orch::status::{StatusSurface, ToolSurfaceStatus};

/// `DaemonMcpSurface.surface`, bound to `SessionToolStatus`.
#[derive(Default)]
pub struct LateToolSurface(OnceLock<Arc<dyn ToolSurfaceStatus>>);

impl LateToolSurface {
    /// Binds the surface; a second bind is refused.
    pub fn bind(&self, surface: Arc<dyn ToolSurfaceStatus>) -> Result<(), Arc<dyn ToolSurfaceStatus>> {
        self.0.set(surface)
    }
}

#[async_trait]
impl ToolSurfaceStatus for LateToolSurface {
    async fn surface(&self, thread: Option<&ThreadId>) -> Result<StatusSurface, CoreError> {
        match self.0.get() {
            Some(surface) => surface.surface(thread).await,
            None => Err(CoreError::CapabilityUnavailable { capability: "tool surface".into(), detail: "the session layer is not up yet".into() }),
        }
    }

    async fn peek(&self, thread: Option<&ThreadId>) -> Result<StatusSurface, CoreError> {
        match self.0.get() {
            Some(surface) => surface.peek(thread).await,
            None => Err(CoreError::CapabilityUnavailable { capability: "tool surface".into(), detail: "the session layer is not up yet".into() }),
        }
    }

    /// `tools/toolsStatus` with `snapshot` reaches the surface through this cell, so it forwards the request
    /// build; the trait's default would answer every snapshot with `invalidParams`.
    async fn request_snapshot(&self, thread: &ThreadId, user_message: Option<&str>) -> Result<serde_json::Value, CoreError> {
        match self.0.get() {
            Some(surface) => surface.request_snapshot(thread, user_message).await,
            None => Err(CoreError::CapabilityUnavailable { capability: "tool surface".into(), detail: "the session layer is not up yet".into() }),
        }
    }
}

impl Bound for LateToolSurface {
    fn cell(&self) -> &'static str {
        "tool surface"
    }

    fn is_bound(&self) -> bool {
        self.0.get().is_some()
    }
}
