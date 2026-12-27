use std::sync::Arc;

use mixdog_core_api::ids::ThreadId;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::SessionSurface;

use super::seams::ToolSurfaceSource;

/// Tools the provider rejected for the thread's current route, with the model text of why
/// (`providerToolExclusionReason`).
pub trait RouteExclusions: Send + Sync + 'static {
    /// The tools the thread's route left out, as `(tool, reason)`; `header` names the route.
    fn excluded(&self, thread: &ThreadId, header: &Header) -> Vec<(String, String)>;
}

/// No route has excluded anything (a run that has not started, or a provider without schema
/// validation).
pub struct NoRouteExclusions;

impl RouteExclusions for NoRouteExclusions {
    fn excluded(&self, _thread: &ThreadId, _header: &Header) -> Vec<(String, String)> {
        Vec::new()
    }
}

pub struct HeaderToolSurfaces {
    exclusions: Arc<dyn RouteExclusions>,
}

impl HeaderToolSurfaces {
    pub fn new(exclusions: Arc<dyn RouteExclusions>) -> Self {
        Self { exclusions }
    }
}

impl ToolSurfaceSource for HeaderToolSurfaces {
    fn surface(&self, thread: &ThreadId, header: &Header) -> SessionSurface {
        SessionSurface::from_header(header, self.exclusions.excluded(thread, header))
    }
}
