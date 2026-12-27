//! What the store tells its subscribers, and the page the setup tool asks this UI to open (`setup/hostRequest` with `open`), told
//! as the command that opens it. (The updater's `update-notice` is the app feed's `notice` section entry `update-ready`: the store
//! reads it there.)

use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_app_server_client::RpcNotification;
use tokio::sync::broadcast;

use super::StoreEvent;

/// The channel the store's events travel on and the counter of the UI-open requests heard (Node's `uiOpenSeq`).
pub struct StoreFeed {
    events: broadcast::Sender<StoreEvent>,
    ui_open_seq: AtomicU64,
}

impl StoreFeed {
    pub(super) fn new(capacity: usize) -> Arc<Self> {
        Arc::new(Self { events: broadcast::channel(capacity).0, ui_open_seq: AtomicU64::new(0) })
    }

    pub(super) fn emit(&self, event: StoreEvent) {
        // No subscriber is not an error: the state is read with `state()`.
        let _ = self.events.send(event);
    }

    pub(super) fn subscribe(&self) -> broadcast::Receiver<StoreEvent> {
        self.events.subscribe()
    }

    /// Whether anyone listens: a standing notice is told once there is someone to tell it to.
    pub(super) fn has_subscribers(&self) -> bool {
        self.events.receiver_count() > 0
    }

    /// The page a `setup/hostRequest` asks for; `bound` is the session this UI shows. Whether it was told to anyone.
    pub(super) fn observe(&self, open: &SetupOpen, bound: Option<&str>) -> bool {
        if bound != Some(open.thread.as_str()) || !self.has_subscribers() {
            return false;
        }
        let seq = self.ui_open_seq.fetch_add(1, Ordering::AcqRel) + 1;
        self.emit(StoreEvent::UiOpenRequest { id: open.id.clone(), command: open.target.clone(), seq });
        true
    }
}

/// A page the setup tool asks an app to open for a conversation.
pub(super) struct SetupOpen {
    pub(super) id: String,
    thread: String,
    target: String,
}

impl SetupOpen {
    /// The page `notification` asks for; none for any other notification, a status read included.
    pub(super) fn of(notification: &RpcNotification) -> Option<Self> {
        let params = notification.params.as_ref().filter(|_| notification.method == "setup/hostRequest")?;
        let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
        Some(Self { id: text(&params["id"])?, thread: text(&params["open"]["threadId"])?, target: text(&params["open"]["target"])? })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn asked(params: serde_json::Value) -> Option<SetupOpen> {
        SetupOpen::of(&serde_json::from_value(json!({ "method": "setup/hostRequest", "params": params })).expect("a notification"))
    }

    #[test]
    fn a_page_to_open_is_told_for_the_session_shown_with_a_rising_seq() {
        let feed = StoreFeed::new(16);
        let open = |id: &str| asked(json!({ "id": id, "open": { "threadId": "t", "target": "settings" } })).expect("a page");
        assert!(!feed.observe(&open("r0"), Some("t")), "nobody listens");
        let mut events = feed.subscribe();
        assert!(!feed.observe(&open("r0"), Some("other")));
        assert!(feed.observe(&open("r1"), Some("t")) && feed.observe(&open("r2"), Some("t")));
        for (id, seq) in [("r1", 1), ("r2", 2)] {
            assert_eq!(events.try_recv().unwrap(), StoreEvent::UiOpenRequest { id: id.to_owned(), command: "settings".to_owned(), seq });
        }
    }

    #[test]
    fn a_status_read_asks_for_no_page() {
        assert!(asked(json!({ "id": "r1" })).is_none());
    }
}
