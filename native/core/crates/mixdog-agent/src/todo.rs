//! The Goal audit asked at the end of a turn whose todo list is all closed, and the state of the user's cycle it is
//! decided by.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_tools::state::todo::todo_call_mutates;

use crate::env::TurnGuards;
use crate::message::AgentMessage;
use crate::message::ToolKind;

pub const TODO_TOOL: &str = "todo";

/// The session's list and the facts around it.
#[async_trait]
pub trait TodoView: Send + Sync {
    /// Whether the list has steps and every one is completed or dropped, read from the session actor that owns it.
    async fn all_closed(&self) -> bool;
    async fn goal_active(&self) -> bool;
    async fn awaiting_background_work(&self) -> bool;
    /// The turn waits on the user outside the loop's own sight (an `ask_user` question left
    /// unanswered, which the todo store records).
    async fn user_waiting(&self) -> bool;
    /// A real user prompt clears any unanswered `ask_user` wait on this thread.
    fn turn_started(&self) {}
    /// A genuine user prompt arrived: the host's side of `beginTodoTurn` (a finished list's clearing).
    async fn genuine_prompt(&self);
}

#[derive(Default)]
struct Check {
    audit_asked: bool,
    /// User prompts since the last `todo` call that changed the list: the note after a compaction says it.
    prompts_since_todo: u32,
    user_wait: bool,
    /// `session.todoCheck` exists: a genuine prompt opened a cycle, or a check read it (`checkState`).
    kept: bool,
}

impl Check {
    /// `session.todoCheck` as the record holds it. Keys an older version kept there are left out.
    fn from_saved(saved: &serde_json::Value) -> Self {
        let flag = |key: &str| saved.get(key).and_then(serde_json::Value::as_bool).unwrap_or(false);
        let prompts = saved.get("promptsSinceTodo").and_then(serde_json::Value::as_u64);
        Self {
            audit_asked: flag("auditAsked"),
            prompts_since_todo: prompts.map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
            user_wait: flag("userWait"),
            kept: saved.is_object(),
        }
    }

    fn to_saved(&self) -> Option<serde_json::Value> {
        if !self.kept {
            return None;
        }
        let mut saved = serde_json::json!({ "auditAsked": self.audit_asked });
        if self.prompts_since_todo > 0 {
            saved["promptsSinceTodo"] = self.prompts_since_todo.into();
        }
        if self.user_wait {
            saved["userWait"] = true.into();
        }
        Some(saved)
    }
}

pub struct TodoGuards {
    view: Arc<dyn TodoView>,
    /// Hidden roles define their own output contract.
    hidden_agent: bool,
    check: Mutex<Check>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl TodoGuards {
    pub fn new(view: Arc<dyn TodoView>, hidden_agent: bool) -> Self {
        Self { view, hidden_agent, check: Mutex::new(Check::default()) }
    }

    /// The cycle state the session record carries (`session.todoCheck`), when it has any.
    pub fn with_saved(self, saved: Option<&serde_json::Value>) -> Self {
        if let Some(saved) = saved {
            *lock(&self.check) = Check::from_saved(saved);
        }
        self
    }

    /// A turn starts: `genuine` (a real user prompt) opens a new cycle.
    pub fn begin_turn(&self, genuine: bool) {
        if genuine {
            self.view.turn_started();
            let mut check = lock(&self.check);
            *check = Check { kept: true, prompts_since_todo: check.prompts_since_todo.saturating_add(1), ..Check::default() };
        }
    }

    /// `beginTodoTurn` whole: the cycle state, and what the host does for a genuine prompt.
    pub async fn start_turn(&self, genuine: bool) {
        self.begin_turn(genuine);
        if genuine {
            self.view.genuine_prompt().await;
        }
    }
}

#[async_trait]
impl TurnGuards for TodoGuards {
    fn note_user_input(&self) {
        self.begin_turn(true);
    }

    fn note_user_wait(&self) {
        let mut check = lock(&self.check);
        check.kept = true;
        check.user_wait = true;
    }

    fn saved(&self) -> Option<serde_json::Value> {
        lock(&self.check).to_saved()
    }

    async fn note_tool_batch(&self, calls: &[ToolCall], results: &[AgentMessage]) {
        if self.hidden_agent {
            return;
        }
        // Read before taking the lock: it is never held across an await.
        let user_waiting = self.view.user_waiting().await;
        let mut check = lock(&self.check);
        check.kept = true;
        check.user_wait |= user_waiting;
        let changed = |call: &ToolCall| results.iter().any(|m| m.tool_call_id() == Some(call.id.as_str()) && m.tool_kind == Some(ToolKind::Normal));
        if calls.iter().any(|call| call.name == TODO_TOOL && todo_call_mutates(&call.arguments) && changed(call)) {
            check.prompts_since_todo = 0;
        }
    }

    async fn completion_reminder(&self, turn_limited: bool) -> Option<String> {
        if turn_limited || self.hidden_agent || !self.view.all_closed().await {
            return None;
        }
        // Read before taking the lock: it is never held across an await.
        let background = self.view.awaiting_background_work().await;
        let goal = self.view.goal_active().await;
        let user_waiting = self.view.user_waiting().await;
        let mut check = lock(&self.check);
        check.kept = true;
        check.user_wait |= user_waiting;
        if check.user_wait || check.audit_asked || !goal || background {
            return None;
        }
        check.audit_asked = true;
        Some(
            [
                "<system-reminder>",
                "Every todo item is closed but the Goal is still active. Audit each user condition of the Goal objective against current evidence: when all are proven met, call goal with action complete; otherwise set the remaining work in todo and continue.",
                "</system-reminder>",
            ]
            .join("\n"),
        )
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[derive(Clone, Copy, Default)]
    struct View {
        all_closed: bool,
        goal: bool,
        background: bool,
        waiting: bool,
    }

    const AUDITED: View = View { all_closed: true, goal: true, background: false, waiting: false };

    #[async_trait]
    impl TodoView for View {
        async fn all_closed(&self) -> bool {
            self.all_closed
        }
        async fn goal_active(&self) -> bool {
            self.goal
        }
        async fn awaiting_background_work(&self) -> bool {
            self.background
        }
        async fn user_waiting(&self) -> bool {
            self.waiting
        }
        async fn genuine_prompt(&self) {}
    }

    fn guards(view: View) -> TodoGuards {
        TodoGuards::new(Arc::new(view), false)
    }

    fn todo_call(args: serde_json::Value, kind: ToolKind) -> (ToolCall, AgentMessage) {
        (ToolCall { id: "c0".into(), name: TODO_TOOL.into(), arguments: args, native_type: None }, AgentMessage::tool_text("c0", "ok", kind))
    }

    #[tokio::test]
    async fn the_goal_audit_comes_once_when_every_step_is_closed_and_nothing_is_waited_on() {
        let audit = guards(AUDITED).completion_reminder(false).await.expect("the audit");
        assert!(audit.contains("Every todo item is closed but the Goal is still active."), "{audit}");
        for (name, view, limited) in [
            ("open steps", View { all_closed: false, ..AUDITED }, false),
            ("no active Goal", View { goal: false, ..AUDITED }, false),
            ("background work", View { background: true, ..AUDITED }, false),
            ("a question unanswered", View { waiting: true, ..AUDITED }, false),
            ("a limited turn", AUDITED, true),
        ] {
            assert!(guards(view).completion_reminder(limited).await.is_none(), "{name}");
        }
        assert!(TodoGuards::new(Arc::new(AUDITED), true).completion_reminder(false).await.is_none(), "a hidden role");

        let asked = guards(AUDITED);
        assert!(asked.completion_reminder(false).await.is_some());
        let next = guards(AUDITED).with_saved(asked.saved().as_ref());
        next.start_turn(false).await;
        assert!(next.completion_reminder(false).await.is_none(), "a continuation of the same cycle");
        next.start_turn(true).await;
        assert!(next.completion_reminder(false).await.is_some(), "a user prompt opens a new cycle");
    }

    #[tokio::test]
    async fn a_todo_check_an_older_version_saved_loads_and_drops_its_old_keys() {
        let old = json!({
            "reminders": 2, "awaitingProgress": true, "auditAsked": true, "staleMutations": 7,
            "promptsSinceTodo": 3, "createNudged": true, "userWait": true,
        });
        let loaded = guards(AUDITED).with_saved(Some(&old));
        assert_eq!(loaded.saved(), Some(json!({ "auditAsked": true, "promptsSinceTodo": 3, "userWait": true })));
        assert!(loaded.completion_reminder(false).await.is_none());
        let reminded = guards(AUDITED).with_saved(Some(&json!({ "reminders": 3, "awaitingProgress": true, "auditAsked": false })));
        assert!(reminded.completion_reminder(false).await.is_some(), "an old reminder holds nothing back");
        assert_eq!(guards(AUDITED).saved(), None, "no check read yet");
    }

    #[tokio::test]
    async fn the_prompts_since_the_last_todo_call_are_counted_for_the_compaction_note() {
        let guards = guards(View::default());
        guards.start_turn(true).await;
        guards.start_turn(false).await;
        guards.start_turn(true).await;
        assert_eq!(guards.saved(), Some(json!({ "auditAsked": false, "promptsSinceTodo": 2 })));
        for (args, kind, count) in [
            (json!({ "op": "view" }), ToolKind::Normal, json!(2)),
            (json!({ "op": "view", "waitForUser": true }), ToolKind::Normal, json!(2)),
            (json!({ "op": "advance" }), ToolKind::Error, json!(2)),
            (json!({ "op": "advance" }), ToolKind::Normal, serde_json::Value::Null),
        ] {
            let (call, result) = todo_call(args, kind);
            guards.note_tool_batch(&[call], &[result]).await;
            assert_eq!(guards.saved().unwrap()["promptsSinceTodo"], count);
        }
    }

    #[tokio::test]
    async fn an_unanswered_question_holds_the_audit_back_until_the_user_writes() {
        let asked = guards(View { waiting: true, ..AUDITED });
        asked.note_tool_batch(&[], &[]).await;
        let resumed = guards(AUDITED).with_saved(asked.saved().as_ref());
        resumed.start_turn(false).await;
        assert!(resumed.completion_reminder(false).await.is_none(), "reopening the session is not an answer");
        resumed.start_turn(true).await;
        assert!(resumed.completion_reminder(false).await.is_some());
    }

    #[tokio::test]
    async fn a_denied_approval_makes_the_turn_wait_on_the_user() {
        let guards = guards(AUDITED);
        guards.note_user_wait();
        guards.begin_turn(false);
        assert!(guards.completion_reminder(false).await.is_none(), "an automatic continuation is not an answer");
        guards.begin_turn(true);
        assert!(guards.completion_reminder(false).await.is_some());
    }
}
