//! The `terminal` tool's run notice: after a command is entered, tell attached UIs which tabs the
//! session has (`ui/openRequested { kind: "terminal" }`) so they adopt them quietly without
//! opening the dock, switching tabs or waiting on any claim. A paired phone gets the projection
//! without any path (a tab's working directory is a PC path; the phone adopts the tab and binds
//! its own root), while keeping the shell id so the tab's title and respawn shell stay accurate.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_spawn::terminal::SessionTab;
use mixdog_spawn::terminal::TerminalBridgeHost;
use serde_json::Value;
use serde_json::json;

/// The core's `ui/openRequested` feed.
pub trait OpenFeed: Send + Sync {
    /// Publishes the event to the attached UIs; false when none is attached to take it.
    fn publish_open(&self, params: Value) -> bool;
}

/// Where a terminal run notice goes: the desktop gets the full tab list (including each tab's
/// directory and shell), a paired phone the projection without paths.
pub trait TerminalRunFeed: Send + Sync {
    /// Delivers `full` to local windows and other clients, `relay` to paired phones.
    fn publish_terminal_run(&self, full: Value, relay: Value);
}

/// What a paired phone is told of a terminal run (`remoteTerminalRun`): the session, the
/// terminal and the tabs by id, number and shell, with no `cwd`.
pub fn relay_projection(request: &Value) -> Value {
    let mut out = serde_json::Map::new();
    for key in ["kind", "sessionId"] {
        if let Some(v) = request.get(key) {
            out.insert(key.to_owned(), v.clone());
        }
    }
    if let Some(id) = request.get("terminalId").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
        out.insert("terminalId".to_owned(), id.clone());
    }
    if let Some(tabs) = request.get("tabs").and_then(Value::as_array) {
        let tabs = tabs
            .iter()
            .map(|t| {
                let mut tab = serde_json::Map::new();
                if let Some(id) = t.get("id") {
                    tab.insert("id".to_owned(), id.clone());
                }
                if let Some(n) = t.get("tab") {
                    tab.insert("tab".to_owned(), n.clone());
                }
                if let Some(shell) = t.get("shell").filter(|v| v.as_str().is_some_and(|s| !s.is_empty())) {
                    tab.insert("shell".to_owned(), shell.clone());
                }
                Value::Object(tab)
            })
            .collect::<Vec<_>>();
        out.insert("tabs".to_owned(), Value::Array(tabs));
    }
    Value::Object(out)
}

/// What only the host knows besides the run feed: the thread's working directory.
#[async_trait]
pub trait SessionCwds: Send + Sync {
    async fn session_cwd(&self, session_id: &str) -> Option<String>;
}

pub struct NotifyingTerminalHost {
    cwds: Arc<dyn SessionCwds>,
    feed: Arc<dyn TerminalRunFeed>,
}

impl NotifyingTerminalHost {
    pub fn new(cwds: Arc<dyn SessionCwds>, feed: Arc<dyn TerminalRunFeed>) -> Self {
        Self { cwds, feed }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    struct Cwds;
    #[async_trait]
    impl SessionCwds for Cwds {
        async fn session_cwd(&self, _session_id: &str) -> Option<String> {
            Some("/w".to_owned())
        }
    }

    #[derive(Default)]
    struct Feed {
        seen: Mutex<Vec<Value>>,
        relayed: Mutex<Vec<Value>>,
    }
    impl TerminalRunFeed for Feed {
        fn publish_terminal_run(&self, params: Value, relay: Value) {
            self.relayed.lock().unwrap().push(relay);
            self.seen.lock().unwrap().push(params);
        }
    }

    fn tab(n: u32, shell: &str) -> SessionTab {
        SessionTab { tab: n, id: format!("session-terminal:s{n}"), shell: shell.into(), running: true, cwd: Some("/w".into()) }
    }

    #[test]
    fn the_projection_leaves_out_an_empty_terminal_id_and_tolerates_no_tabs() {
        let p = relay_projection(&json!({ "kind": "terminal", "sessionId": "s1", "terminalId": "", "requestId": "r", "cwd": "/x" }));
        assert_eq!(p, json!({ "kind": "terminal", "sessionId": "s1" }));
    }

    #[test]
    fn a_terminal_run_announces_tabs_with_shell_and_strips_paths_for_paired_phones() {
        let feed = Arc::new(Feed::default());
        let host = NotifyingTerminalHost::new(Arc::new(Cwds), feed.clone());
        host.notify_run("s1", &tab(1, "pwsh"), &[tab(1, "pwsh"), tab(2, "git-bash")]);
        let seen = feed.seen.lock().unwrap().clone();
        let relayed = feed.relayed.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let request = &seen[0];
        assert_eq!(request["kind"], "terminal");
        assert_eq!(request["sessionId"], "s1");
        assert_eq!(request["terminalId"], "session-terminal:s1");
        assert!(request.get("requestId").is_none());
        assert_eq!(
            request["tabs"],
            json!([
                {"id": "session-terminal:s1", "tab": 1, "shell": "pwsh", "cwd": "/w"},
                {"id": "session-terminal:s2", "tab": 2, "shell": "git-bash", "cwd": "/w"}
            ])
        );
        assert_eq!(
            relayed,
            vec![json!({
                "kind": "terminal",
                "sessionId": "s1",
                "terminalId": "session-terminal:s1",
                "tabs": [
                    {"id": "session-terminal:s1", "tab": 1, "shell": "pwsh"},
                    {"id": "session-terminal:s2", "tab": 2, "shell": "git-bash"}
                ],
            })]
        );
        let text = relayed[0].to_string();
        assert!(!text.contains("requestId") && !text.contains("cwd") && !text.contains("/w"));
    }
}

#[async_trait]
impl TerminalBridgeHost for NotifyingTerminalHost {
    async fn session_cwd(&self, session_id: &str) -> Option<String> {
        self.cwds.session_cwd(session_id).await
    }

    fn notify_run(&self, session_id: &str, target: &SessionTab, tabs: &[SessionTab]) {
        let request = json!({
            "kind": "terminal",
            "sessionId": session_id,
            "terminalId": target.id,
            "tabs": tabs.iter().map(|t| {
                let mut tab = serde_json::Map::new();
                tab.insert("id".to_owned(), json!(t.id));
                tab.insert("tab".to_owned(), json!(t.tab));
                if !t.shell.is_empty() {
                    tab.insert("shell".to_owned(), json!(t.shell));
                }
                tab.insert("cwd".to_owned(), json!(t.cwd));
                Value::Object(tab)
            }).collect::<Vec<_>>(),
        });
        let relay = relay_projection(&request);
        self.feed.publish_terminal_run(request, relay);
    }
}
