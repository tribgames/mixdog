//! `browser_surfaces`: a reveal or hide of a session's browser surface, reported by the host as
//! `host/browser/surface` (Node's `browserRemoteOpen`), published to the attached clients as
//! `ui/openRequested { kind: "browser", ... }` on the app feed.

use mixdog_app_protocol::v2::host::UiOpenBrowser;
use mixdog_core_domains::domains::host::BrowserSurfaces;
use mixdog_tools::desktop::reveal::OpenFeed;
use serde_json::json;

pub struct FeedSurfaces<F: OpenFeed> {
    feed: F,
}

impl<F: OpenFeed> FeedSurfaces<F> {
    pub fn new(feed: F) -> Self {
        Self { feed }
    }
}

impl<F: OpenFeed> BrowserSurfaces for FeedSurfaces<F> {
    fn requested(&self, request: UiOpenBrowser) {
        let mut params = serde_json::to_value(&request).expect("protocol types serialize");
        params["kind"] = json!("browser");
        // With no client attached there is no one to tell; the request is not queued.
        self.feed.publish_open(params);
    }
}
