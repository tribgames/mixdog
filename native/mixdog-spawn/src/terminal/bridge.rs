//! Host interface and command-input formatting for the `terminal` tool over [`super::TerminalTabs`].

use async_trait::async_trait;

use super::SessionTab;

/// Terminal input that runs `command`, entering each line in turn.
pub fn terminal_command_input(command: &str) -> String {
    let unified = command.replace("\r\n", "\n").replace('\r', "\n");
    format!("{}\r", unified.trim_end_matches('\n').replace('\n', "\r"))
}

/// The two things only the host can answer for [`super::TerminalTabs`].
#[async_trait]
pub trait TerminalBridgeHost: Send + Sync {
    /// The session's working directory, where its first terminal starts.
    async fn session_cwd(&self, session_id: &str) -> Option<String>;
    /// Announces the session's tabs to attached UIs so they adopt them quietly without opening the dock.
    fn notify_run(&self, session_id: &str, target: &SessionTab, tabs: &[SessionTab]);
}
