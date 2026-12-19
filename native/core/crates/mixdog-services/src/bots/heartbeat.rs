//! Only the in-process mark makes a heartbeat session: the stored fields (source, owner) can be
//! supplied by any session create, so heartbeat limits and delegation refusals key on this set.
//! The mark also names the bot whose check the session runs.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use super::ids::MIXY_AGENT_ID;

pub struct HeartbeatSessions {
    marked: Mutex<HashMap<String, String>>,
}

impl HeartbeatSessions {
    pub fn new() -> Arc<Self> {
        Arc::new(Self { marked: Mutex::new(HashMap::new()) })
    }

    /// `markHeartbeatSession(id)` for Mixy's check.
    pub fn mark(&self, session_id: &str) {
        self.mark_for(session_id, MIXY_AGENT_ID);
    }

    /// Marks `session_id` as `agent_id`'s check: an empty id marks nothing.
    pub fn mark_for(&self, session_id: &str, agent_id: &str) {
        if !session_id.is_empty() {
            self.marked.lock().unwrap_or_else(PoisonError::into_inner).insert(session_id.to_owned(), agent_id.to_owned());
        }
    }

    /// `markHeartbeatSession(id, true)`: ending an unmarked session is harmless.
    pub fn unmark(&self, session_id: &str) {
        self.marked.lock().unwrap_or_else(PoisonError::into_inner).remove(session_id);
    }

    /// `isHeartbeatSession(id)`: the id matches exactly (no trimming).
    pub fn is_marked(&self, session_id: &str) -> bool {
        self.marked.lock().unwrap_or_else(PoisonError::into_inner).contains_key(session_id)
    }

    /// The bot whose check `session_id` runs; `None` for a session that is no heartbeat's.
    pub fn agent_of(&self, session_id: &str) -> Option<String> {
        self.marked.lock().unwrap_or_else(PoisonError::into_inner).get(session_id).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `routine-trigger.test.mjs`: "only the in-process mark makes a heartbeat session".
    #[test]
    fn only_the_mark_makes_a_heartbeat_session_set_ended_and_blank_ignored() {
        let sessions = HeartbeatSessions::new();
        let id = "sess_daemon_mark_test";
        assert!(!sessions.is_marked(id));
        sessions.mark(id);
        assert!(sessions.is_marked(id));
        assert!(!sessions.is_marked(&format!("{id} ")), "the id matches exactly");
        assert!(!sessions.is_marked("sess_daemon_other"));
        sessions.unmark(id);
        assert!(!sessions.is_marked(id));
        sessions.unmark(id);
        sessions.mark("");
        assert!(!sessions.is_marked(""), "a blank id is never a heartbeat session");
        sessions.mark_for("sess_daemon_bot", "scout");
        assert_eq!(sessions.agent_of("sess_daemon_bot").as_deref(), Some("scout"));
        sessions.mark(id);
        assert_eq!(sessions.agent_of(id).as_deref(), Some(MIXY_AGENT_ID));
        assert_eq!(sessions.agent_of("sess_daemon_other"), None);
    }
}
