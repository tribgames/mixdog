//! The setup tool's desktop request notice (`setup-tool/ui-requests.mjs` `request`):
//! `notifySessionUi(sessionId, 'Desktop settings request', { kind: 'setup-ui', id })` is taken by
//! the session store, which sets `setupUiRequest`; here the request's thread holds it as its
//! `setupUiRequest` section (`thread/setupUiRequest/updated`, and in every snapshot) until the
//! broker settles it or its claim window ends, and the request goes on when the thread is live
//! here. Node's taker is the session runtime's own store, whatever client views it; `mixdog
//! exec`'s headless runtime has none, and its tool profile has no `setup` tool.
//!
//! The windows told of a change are the Desktop windows that hold the thread (a window's own socket
//! subscribed to its feed, live or still attaching: the only way a window is told the section):
//! with none, no window could claim it and the broker answers at once instead of waiting out the
//! claim window.
//!
//! A request any Desktop window may claim (a read of the host's own state) is not the thread's:
//! each Desktop window's own socket is told it (`setup/hostRequest`), and no paired phone is. A page to open is told the
//! same way, to chosen apps that show the thread, a phone included.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_agents::setup::SetupUiSurface;
use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::ThreadId;

use super::SessionDirectory;

/// The Desktop app's windows as the connection table knows them: the sockets of its renderer windows that follow the app
/// feed, never a paired phone or the Desktop's own host connection.
pub trait DesktopWindows: Send + Sync {
    /// Tells every window of a request any of them may claim; the windows told.
    fn tell(&self, request_id: &str) -> Vec<ConnectionId>;
    /// Tells the window `window` of a request any window may claim; whether it was told.
    fn tell_one(&self, window: ConnectionId, request_id: &str) -> bool;
    /// The windows that hold `thread`: each socket has a subscription to the thread's feed, live or still attaching.
    fn holders(&self, thread: &ThreadId) -> Vec<ConnectionId>;
    /// The paired phones that show `thread` in the foreground.
    fn phones(&self, thread: &ThreadId) -> Vec<ConnectionId>;
    /// The terminal app that shows `thread`.
    fn terminal(&self, thread: &ThreadId) -> Option<ConnectionId>;
    /// Asks the app `to` to open the page `target` for `thread`; whether it was told (an app that declared no `openPages` is
    /// not).
    fn tell_open(&self, to: ConnectionId, request_id: &str, thread: &ThreadId, target: &str) -> bool;
}

/// [`SetupUiSurface`] over the session directory and the Desktop windows.
pub struct SessionSetupUi {
    directory: Arc<SessionDirectory>,
    windows: Arc<dyn DesktopWindows>,
}

impl SessionSetupUi {
    pub fn new(directory: Arc<SessionDirectory>, windows: Arc<dyn DesktopWindows>) -> Self {
        Self { directory, windows }
    }
}

#[async_trait]
impl SetupUiSurface for SessionSetupUi {
    fn holders(&self, thread: &ThreadId) -> Vec<ConnectionId> {
        self.windows.holders(thread)
    }

    async fn notify(&self, thread: &ThreadId, request_id: &str, window: Duration) -> bool {
        self.directory.request_setup_ui(thread, request_id, window).await
    }

    async fn settled(&self, thread: &ThreadId, request_id: &str) {
        self.directory.settle_setup_ui(thread, request_id).await;
    }

    fn notify_desktop(&self, request_id: &str) -> Vec<ConnectionId> {
        self.windows.tell(request_id)
    }

    fn notify_window(&self, window: ConnectionId, request_id: &str) -> bool {
        self.windows.tell_one(window, request_id)
    }

    fn phones(&self, thread: &ThreadId) -> Vec<ConnectionId> {
        self.windows.phones(thread)
    }

    fn tell_open(&self, to: ConnectionId, request_id: &str, thread: &ThreadId, target: &str) -> bool {
        self.windows.tell_open(to, request_id, thread, target)
    }

    fn terminal(&self, thread: &ThreadId) -> Option<ConnectionId> {
        self.windows.terminal(thread)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mixdog_core_agents::setup::DesktopAnswer;
    use mixdog_core_agents::setup::SetupDesktop;
    use mixdog_core_agents::setup::SetupRequests;
    use serde_json::json;

    use super::*;

    /// The windows that hold every thread; no window is ever told a status read.
    #[derive(Default)]
    struct Windows {
        holders: Mutex<Vec<ConnectionId>>,
    }

    impl DesktopWindows for Windows {
        fn tell(&self, _: &str) -> Vec<ConnectionId> {
            Vec::new()
        }
        fn tell_one(&self, _: ConnectionId, _: &str) -> bool {
            false
        }
        fn holders(&self, _: &ThreadId) -> Vec<ConnectionId> {
            self.holders.lock().unwrap().clone()
        }
        fn phones(&self, _: &ThreadId) -> Vec<ConnectionId> {
            Vec::new()
        }
        fn tell_open(&self, _: ConnectionId, _: &str, _: &ThreadId, _: &str) -> bool {
            false
        }
        fn terminal(&self, _: &ThreadId) -> Option<ConnectionId> {
            None
        }
    }

    /// Issue #418: a change asked from a conversation driven from the phone waited out the claim window, because the loaded
    /// thread took the notice though no Desktop window held it to claim it.
    #[tokio::test]
    async fn a_change_of_a_loaded_thread_no_desktop_window_holds_answers_without_the_claim_window() {
        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let handle = crate::session::tests::start_thread(&directory).await;
        let windows = Arc::new(Windows::default());
        let ui = Arc::new(SessionSetupUi::new(directory, windows.clone()));
        let broker = SetupRequests::new(ui.clone());
        let started = tokio::time::Instant::now();
        let answer = broker.request(&handle.id, &json!({ "action": "save_project" })).await.unwrap();
        assert!(matches!(answer, DesktopAnswer::Unclaimed(_)), "shown only on the phone: {answer:?}");
        assert!(started.elapsed() < Duration::from_secs(15), "no claim window is waited out");
        windows.holders.lock().unwrap().push(ConnectionId(2));
        assert_eq!(ui.holders(&handle.id), [ConnectionId(2)]);
        assert!(ui.notify(&handle.id, "r2", Duration::from_secs(15)).await, "the loaded thread takes the notice");
    }
}
