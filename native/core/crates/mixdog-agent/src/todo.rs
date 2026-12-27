//! The note about a todo list the work left behind, the Goal audit asked at the end of a turn whose list is all closed,
//! and the state of the user's cycle both are decided by.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_tools::state::todo::todo_call_mutates;

use crate::env::TurnGuards;
use crate::message::AgentMessage;
use crate::message::ToolKind;

pub const TODO_TOOL: &str = "todo";
/// Model responses that did work without changing the list before the note about it, and before its repeat.
const STALE_RESPONSES: u32 = 10;
const MAX_STALE_NOTES: u32 = 2;

/// The session's list and the facts around it.
#[async_trait]
pub trait TodoView: Send + Sync {
    /// Whether the list has steps and every one is completed or dropped, read from the session actor that owns it.
    async fn all_closed(&self) -> bool;
    /// The open steps, one line each, under the numbers the list gives them.
    async fn open_steps(&self) -> Vec<String>;
    async fn goal_active(&self) -> bool;
    async fn awaiting_background_work(&self) -> bool;
    /// The turn waits on the user outside the loop's own sight (an `ask_user` question left
    /// unanswered, which the todo store records).
    async fn user_waiting(&self) -> bool;
    /// Whether a call is work a todo list tracks: a change or a command run.
    fn is_mutation(&self, call: &ToolCall) -> bool;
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
    /// Responses that did work since the list last changed, the user last wrote or the last note.
    stale_responses: u32,
    /// Notes given since the list last changed or the user last wrote.
    stale_notes: u32,
    /// `session.todoCheck` exists: a genuine prompt opened a cycle, or a check read it (`checkState`).
    kept: bool,
}

impl Check {
    /// `session.todoCheck` as the record holds it. Keys an older version kept there are left out: its `staleMutations`
    /// counted calls, so the count of responses has a key of its own, which 1.5.9 ignores in turn.
    fn from_saved(saved: &serde_json::Value) -> Self {
        let flag = |key: &str| saved.get(key).and_then(serde_json::Value::as_bool).unwrap_or(false);
        let count = |key: &str| saved.get(key).and_then(serde_json::Value::as_u64).map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
        Self {
            audit_asked: flag("auditAsked"),
            prompts_since_todo: count("promptsSinceTodo"),
            user_wait: flag("userWait"),
            stale_responses: count("staleResponses"),
            stale_notes: count("staleNotes"),
            kept: saved.is_object(),
        }
    }

    fn to_saved(&self) -> Option<serde_json::Value> {
        if !self.kept {
            return None;
        }
        let mut saved = serde_json::json!({ "auditAsked": self.audit_asked });
        for (key, count) in [("promptsSinceTodo", self.prompts_since_todo), ("staleResponses", self.stale_responses), ("staleNotes", self.stale_notes)] {
            if count > 0 {
                saved[key] = count.into();
            }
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

fn succeeded(call: &ToolCall, results: &[AgentMessage]) -> bool {
    results.iter().any(|m| m.tool_call_id() == Some(call.id.as_str()) && m.tool_kind == Some(ToolKind::Normal))
}

fn changed_list(calls: &[ToolCall], results: &[AgentMessage]) -> bool {
    calls.iter().any(|call| call.name == TODO_TOOL && todo_call_mutates(&call.arguments) && succeeded(call, results))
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
    fn begin_turn(&self, genuine: bool) {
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
        if changed_list(calls, results) {
            check.prompts_since_todo = 0;
            check.stale_responses = 0;
            check.stale_notes = 0;
        }
    }

    async fn stale_note(&self, calls: &[ToolCall], results: &[AgentMessage]) -> Option<String> {
        let worked = calls.iter().any(|call| self.view.is_mutation(call) && succeeded(call, results));
        if self.hidden_agent || !worked || changed_list(calls, results) {
            return None;
        }
        let open = self.view.open_steps().await;
        let mut check = lock(&self.check);
        if open.is_empty() || check.user_wait || check.stale_notes >= MAX_STALE_NOTES {
            return None;
        }
        check.stale_responses += 1;
        if check.stale_responses < STALE_RESPONSES {
            return None;
        }
        check.stale_responses = 0;
        check.stale_notes += 1;
        let count = if open.len() == 1 { "1 todo step is open".to_owned() } else { format!("{} todo steps are open", open.len()) };
        Some(format!(
            "<system-reminder>\n{count}. If you finished any since the last update, mark them done now; otherwise keep working.\n{}\n</system-reminder>",
            open.join("\n")
        ))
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
        open: bool,
        goal: bool,
        background: bool,
        waiting: bool,
    }

    const AUDITED: View = View { all_closed: true, open: false, goal: true, background: false, waiting: false };
    const WORKING: View = View { all_closed: false, open: true, goal: false, background: false, waiting: false };

    #[async_trait]
    impl TodoView for View {
        async fn all_closed(&self) -> bool {
            self.all_closed
        }
        async fn open_steps(&self) -> Vec<String> {
            if self.open { vec!["2. [>] Build the checkbox".to_owned(), "3. [ ] Run its tests".to_owned()] } else { Vec::new() }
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
        fn is_mutation(&self, call: &ToolCall) -> bool {
            call.name == "edit"
        }
        async fn genuine_prompt(&self) {}
    }

    fn guards(view: View) -> TodoGuards {
        TodoGuards::new(Arc::new(view), false)
    }

    /// One model response of `count` calls to `name`, each ended as `kind`: the note that goes with its results.
    async fn respond(guards: &TodoGuards, name: &str, args: serde_json::Value, kind: ToolKind, count: usize) -> Option<String> {
        let calls: Vec<ToolCall> =
            (0..count).map(|n| ToolCall { id: format!("c{n}"), name: name.into(), arguments: args.clone(), native_type: None }).collect();
        let results: Vec<AgentMessage> = calls.iter().map(|call| AgentMessage::tool_text(call.id.clone(), "ok", kind)).collect();
        guards.note_tool_batch(&calls, &results).await;
        guards.stale_note(&calls, &results).await
    }

    async fn edits(guards: &TodoGuards, responses: usize) -> Vec<bool> {
        let mut told = Vec::new();
        for _ in 0..responses {
            told.push(respond(guards, "edit", json!({}), ToolKind::Normal, 1).await.is_some());
        }
        told
    }

    fn told_at(responses: &[bool]) -> Vec<usize> {
        responses.iter().enumerate().filter(|(_, told)| **told).map(|(at, _)| at + 1).collect()
    }

    #[tokio::test]
    async fn the_stale_note_names_the_open_steps_after_ten_working_responses_and_comes_twice_at_most() {
        let guards = guards(WORKING);
        assert_eq!(told_at(&edits(&guards, 9).await), Vec::<usize>::new());
        assert_eq!(
            respond(&guards, "edit", json!({}), ToolKind::Normal, 1).await.as_deref(),
            Some(
                "<system-reminder>\n2 todo steps are open. If you finished any since the last update, mark them done now; otherwise keep working.\n2. [>] Build the checkbox\n3. [ ] Run its tests\n</system-reminder>"
            )
        );
        assert_eq!(told_at(&edits(&guards, 40).await), [10], "once more after ten, then no more");
        assert!(guards.completion_reminder(false).await.is_none(), "the turn's end is never held for open steps");
    }

    #[tokio::test]
    async fn only_responses_with_a_successful_change_count_and_each_counts_once() {
        let guards = guards(WORKING);
        for _ in 0..12 {
            assert!(respond(&guards, "read", json!({}), ToolKind::Normal, 3).await.is_none());
            assert!(respond(&guards, "edit", json!({}), ToolKind::Error, 3).await.is_none());
            assert!(respond(&guards, "edit", json!({}), ToolKind::Skipped, 3).await.is_none());
        }
        assert!(respond(&guards, "edit", json!({}), ToolKind::Normal, 12).await.is_none(), "twelve edits are one response");
        assert_eq!(told_at(&edits(&guards, 9).await), [9]);
    }

    #[tokio::test]
    async fn a_changed_list_and_a_user_message_start_the_stale_count_anew() {
        for reset in ["list", "steer", "prompt"] {
            let guards = guards(WORKING);
            edits(&guards, 29).await;
            respond(&guards, TODO_TOOL, json!({ "op": "view" }), ToolKind::Normal, 1).await;
            respond(&guards, TODO_TOOL, json!({ "op": "advance" }), ToolKind::Error, 1).await;
            guards.start_turn(false).await;
            assert_eq!(told_at(&edits(&guards, 10).await), Vec::<usize>::new(), "nothing changed the list");
            match reset {
                "list" => assert!(respond(&guards, TODO_TOOL, json!({ "op": "advance" }), ToolKind::Normal, 1).await.is_none()),
                "steer" => guards.note_user_input(),
                _ => guards.start_turn(true).await,
            }
            assert_eq!(told_at(&edits(&guards, 30).await), [10, 20], "{reset}");
        }
    }

    #[tokio::test]
    async fn no_stale_note_for_a_hidden_role_a_closed_list_or_a_turn_waiting_for_the_user() {
        let denied = guards(WORKING);
        denied.note_user_wait();
        for (name, silent) in [
            ("hidden role", TodoGuards::new(Arc::new(WORKING), true)),
            ("nothing open", guards(AUDITED)),
            ("a question unanswered", guards(View { waiting: true, ..WORKING })),
            ("a denied approval", denied),
        ] {
            assert_eq!(told_at(&edits(&silent, 30).await), Vec::<usize>::new(), "{name}");
        }
    }

    #[tokio::test]
    async fn the_stale_count_and_its_notes_survive_a_restart() {
        let first = guards(WORKING);
        assert_eq!(told_at(&edits(&first, 13).await), [10]);
        let saved = first.saved();
        assert_eq!(saved, Some(json!({ "auditAsked": false, "staleResponses": 3, "staleNotes": 1 })));
        let next = guards(WORKING).with_saved(saved.as_ref());
        next.start_turn(false).await;
        assert_eq!(told_at(&edits(&next, 30).await), [7]);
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
    async fn a_denied_approval_makes_the_turn_wait_on_the_user() {
        let guards = guards(AUDITED);
        guards.note_user_wait();
        guards.begin_turn(false);
        assert!(guards.completion_reminder(false).await.is_none(), "an automatic continuation is not an answer");
        guards.begin_turn(true);
        assert!(guards.completion_reminder(false).await.is_some());
    }
}
