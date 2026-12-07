//! What the `terminal` tool's host (`NotifyingTerminalHost`) asks of the session core: the
//! thread's working directory, and the `ui/openRequested` event on the app feed.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::ConnectionNotifier;
use mixdog_core_api::DesktopPresence;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_base::state::SectionFeedState;
use mixdog_tools::desktop::reveal::OpenFeed;
use mixdog_tools::desktop::reveal::SessionCwds;
use mixdog_tools::desktop::reveal::TerminalRunFeed;
use serde_json::Value;

use super::run_stamps::Records;

/// `sessionCwd(id)` of the desktop's terminal bridge: `listSessions().find(id)?.cwd || null`.
/// The header is the one `thread/setCwd` writes: the live one of a loaded thread, else the
/// stored record. An unknown session, or one with no folder, has none.
pub struct DirectoryCwds {
    records: Arc<dyn Records>,
}

impl DirectoryCwds {
    /// `records` is the `SessionDirectory`.
    pub fn new(records: Arc<dyn Records>) -> Self {
        Self { records }
    }
}

#[async_trait]
impl SessionCwds for DirectoryCwds {
    async fn session_cwd(&self, session_id: &str) -> Option<String> {
        let header = self.records.record(session_id).await?;
        header.get("cwd").and_then(Value::as_str).filter(|cwd| !cwd.is_empty()).map(str::to_owned)
    }
}

/// `ui/openRequested` on the app feed. Node's `sendToWindow` is false unless the desktop window
/// exists; paired clients get a projection but never count. The request is published whether or
/// not a desktop window is attached (Node relays to the phones first, `run-dispatch.ts`).
pub struct AppFeedOpen {
    app: Arc<SectionFeedState>,
    ui: Arc<dyn DesktopPresence>,
}

impl AppFeedOpen {
    /// `app` is the section state over the app feed; `ui` is the server's connection table.
    pub fn new(app: Arc<SectionFeedState>, ui: Arc<dyn DesktopPresence>) -> Self {
        Self { app, ui }
    }
}

impl OpenFeed for AppFeedOpen {
    fn publish_open(&self, params: Value) -> bool {
        self.app.notify("ui/openRequested", &params);
        self.ui.desktop_attached()
    }
}

/// One connection live on the app feed, as far as a terminal run notice needs to know it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Audience {
    pub id: ConnectionId,
    /// A paired phone (origin relay): it receives the path-free projection.
    pub relay: bool,
}

/// The connections live on the app feed, asked of the connection table as they are.
pub trait AppFeedAudience: Send + Sync {
    fn audience(&self) -> Vec<Audience>;
}

/// The terminal run notice on the connections of the app feed: every non-relay client gets the
/// full `ui/openRequested` payload (with each tab's shell and cwd), a paired phone the projection
/// without `cwd` (`run-dispatch.ts`).
pub struct AudienceTerminalRun {
    audience: Arc<dyn AppFeedAudience>,
    notifier: Arc<dyn ConnectionNotifier>,
}

impl AudienceTerminalRun {
    pub fn new(audience: Arc<dyn AppFeedAudience>, notifier: Arc<dyn ConnectionNotifier>) -> Self {
        Self { audience, notifier }
    }
}

impl TerminalRunFeed for AudienceTerminalRun {
    fn publish_terminal_run(&self, full: Value, relay: Value) {
        for member in self.audience.audience() {
            let params = if member.relay { &relay } else { &full };
            let _ = self.notifier.notify(member.id, Method("ui/openRequested"), params.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::FeedEpoch;
    use mixdog_core_api::ids::FeedId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_base::state::empty_view;
    use mixdog_spawn::terminal::SessionTab;
    use mixdog_spawn::terminal::TerminalBridgeHost;
    use mixdog_store::schema::record::Header;
    use mixdog_tools::desktop::reveal::NotifyingTerminalHost;
    use serde_json::json;

    use super::super::FeedFactory;
    use super::super::testing::RecFeeds;
    use super::*;

    struct Stored(Option<Header>);

    #[async_trait]
    impl Records for Stored {
        async fn record(&self, _session: &str) -> Option<Header> {
            self.0.clone()
        }
    }

    fn header(value: Value) -> Header {
        value.as_object().cloned().unwrap()
    }

    async fn cwd_of(stored: Option<Header>) -> Option<String> {
        DirectoryCwds::new(Arc::new(Stored(stored))).session_cwd("s1").await
    }

    #[tokio::test]
    async fn the_cwd_is_the_threads_folder_or_nothing() {
        assert_eq!(cwd_of(Some(header(json!({ "cwd": "/work/app" })))).await.as_deref(), Some("/work/app"));
        // `|| null`: an empty folder, a missing one and a non-text one are all none.
        assert_eq!(cwd_of(Some(header(json!({ "cwd": "" })))).await, None);
        assert_eq!(cwd_of(Some(header(json!({ "title": "x" })))).await, None);
        assert_eq!(cwd_of(Some(header(json!({ "cwd": 7 })))).await, None);
        assert_eq!(cwd_of(None).await, None, "an unknown session");
    }

    struct Ui(AtomicBool);

    impl DesktopPresence for Ui {
        fn desktop_attached(&self) -> bool {
            self.0.load(Ordering::SeqCst)
        }
    }

    fn app_feed(feeds: &RecFeeds) -> Arc<SectionFeedState> {
        let id = FeedId::from("app");
        let epoch = FeedEpoch::from("e1".to_owned());
        let feed = feeds.thread_feed(id.clone(), epoch.clone(), empty_view(&id, &epoch));
        Arc::new(SectionFeedState::new(feed))
    }

    fn tab() -> SessionTab {
        SessionTab { id: "session-terminal:s1".into(), tab: 1, shell: "pwsh".into(), running: true, cwd: Some("/w".into()) }
    }

    #[tokio::test]
    async fn an_open_is_published_on_the_app_feed_only_while_a_ui_is_attached() {
        let feeds = RecFeeds::default();
        let ui = Arc::new(Ui(AtomicBool::new(false)));
        let open = AppFeedOpen::new(app_feed(&feeds), ui.clone());
        let params = json!({ "kind": "browser", "sessionId": "s1" });

        // No desktop window: the phones still get it (Node relays first), and the caller is told no one took it.
        assert!(!open.publish_open(params.clone()));
        assert_eq!(feeds.frames("app").len(), 1, "paired clients are told with no desktop attached");

        ui.0.store(true, Ordering::SeqCst);
        assert!(open.publish_open(params.clone()));
        let frames = feeds.frames("app");
        assert_eq!(frames.len(), 2);
        assert_eq!((frames[1].1.as_str(), &frames[1].2), ("ui/openRequested", &params));
    }

    struct Table(Vec<Audience>);

    impl AppFeedAudience for Table {
        fn audience(&self) -> Vec<Audience> {
            self.0.clone()
        }
    }

    #[derive(Default)]
    struct Sent(std::sync::Mutex<Vec<(u64, Value)>>);

    impl ConnectionNotifier for Sent {
        fn notify(&self, to: ConnectionId, method: Method, params: Value) -> Result<(), mixdog_core_api::CoreError> {
            assert_eq!(method.as_str(), "ui/openRequested");
            if to.0 == 9 {
                return Err(mixdog_core_api::CoreError::ConnectionClosed);
            }
            self.0.lock().unwrap().push((to.0, params));
            Ok(())
        }
    }

    fn member(id: u64, relay: bool) -> Audience {
        Audience { id: ConnectionId(id), relay }
    }

    #[test]
    fn closed_windows_do_not_block_delivery_to_paired_phones() {
        let sent = Arc::new(Sent::default());
        let table = Table(vec![member(2, true), member(9, false)]);
        let feed = AudienceTerminalRun::new(Arc::new(table), sent.clone());
        feed.publish_terminal_run(json!({ "kind": "terminal" }), json!({ "kind": "terminal" }));
        assert_eq!(sent.0.lock().unwrap().len(), 1, "the phone is still told");
    }

    #[tokio::test]
    async fn paired_phones_get_the_run_notice_with_shell_and_no_path_while_the_window_keeps_the_full_notice() {
        let sent = Arc::new(Sent::default());
        let table = Table(vec![member(1, false), member(2, true), member(3, false)]);
        let host = NotifyingTerminalHost::new(
            Arc::new(DirectoryCwds::new(Arc::new(Stored(Some(header(json!({ "cwd": "/w" }))))))),
            Arc::new(AudienceTerminalRun::new(Arc::new(table), sent.clone())),
        );
        let target = tab();
        assert_eq!(host.session_cwd("s1").await.as_deref(), Some("/w"));
        host.notify_run("s1", &target, std::slice::from_ref(&target));

        let sent = sent.0.lock().unwrap();
        let full = json!({
            "kind": "terminal",
            "sessionId": "s1",
            "terminalId": "session-terminal:s1",
            "tabs": [{ "id": "session-terminal:s1", "tab": 1, "shell": "pwsh", "cwd": "/w" }]
        });
        let relay = json!({
            "kind": "terminal",
            "sessionId": "s1",
            "terminalId": "session-terminal:s1",
            "tabs": [{ "id": "session-terminal:s1", "tab": 1, "shell": "pwsh" }]
        });
        assert_eq!(*sent, vec![(1, full.clone()), (2, relay), (3, full)]);
        assert!(!sent[1].1.to_string().contains("/w") && sent[1].1.get("requestId").is_none());
    }
}
