//! End-of-turn and mid-turn reminders about the session's todo list and Goal.
//!
//! A turn that ends without a tool call while pending or in-progress items
//! remain gets one hidden reminder naming them, and the loop sends again.
//! Bounded: at most [`MAX_REMINDERS`] per user cycle (reset only by a genuine
//! user prompt), and silent after a reminder that produced no progress. Skipped
//! while the turn genuinely waits on the user, an agent or a background shell.

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_tools::state::todo::{todo_call_mutates, todo_waits_for_user};

use crate::env::TurnGuards;
use crate::message::AgentMessage;
use crate::message::ToolKind;

pub const MAX_REMINDERS: u32 = 3;
/// Successful mutating calls without a todo call before the mid-turn nudge.
pub const STALE_MUTATIONS: u32 = 10;
pub const TODO_TOOL: &str = "todo";
/// The owner receives a delegated agent's last answer only.
const REPORT_STANDS: &str = "Your last answer stands as your report if you end the turn without text. Any text you end with replaces it, so it must be the whole report again, not a note about the earlier one.";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TodoStatus {
    Pending,
    InProgress,
    Completed,
    Abandoned,
}

impl TodoStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::InProgress => "in_progress",
            Self::Completed => "completed",
            Self::Abandoned => "abandoned",
        }
    }

    fn open(self) -> bool {
        matches!(self, Self::Pending | Self::InProgress)
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TodoTask {
    pub content: String,
    pub status: TodoStatus,
}

#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TodoPhase {
    pub tasks: Vec<TodoTask>,
}

/// The session's list and the facts around it.
#[async_trait]
pub trait TodoView: Send + Sync {
    /// The list, read from the session actor that owns it.
    async fn phases(&self) -> Vec<TodoPhase>;
    async fn goal_active(&self) -> bool;
    async fn awaiting_background_work(&self) -> bool;
    /// The turn waits on the user outside the loop's own sight (an `ask_user` question left
    /// unanswered, which the todo store records).
    async fn user_waiting(&self) -> bool;
    /// Whether a call changes files, runs commands or mutates a repository
    /// (typed from the tool's annotations by the host).
    fn is_mutation(&self, call: &ToolCall) -> bool;
    /// A real user prompt clears any unanswered `ask_user` wait on this thread.
    fn turn_started(&self) {}
    /// A genuine user prompt arrived: the host's side of `beginTodoTurn` (a finished list's clearing).
    async fn genuine_prompt(&self);
}

#[derive(Default)]
struct Check {
    reminders: u32,
    awaiting_progress: bool,
    reminded_list: Vec<TodoPhase>,
    audit_asked: bool,
    /// `todoCheck.staleMutations`: absent until a todo call, a mutating call, a closed list or a fired reminder
    /// sets it, and a reset leaves a stored 0 (`todo-check.mjs` `staleTodoReminder`).
    stale_mutations: Option<u32>,
    prompts_since_todo: u32,
    create_nudged: bool,
    user_wait: bool,
    /// `session.todoCheck` exists: a genuine prompt opened a cycle, or a check read it (`checkState`).
    kept: bool,
}

impl Check {
    /// `session.todoCheck` as the record holds it.
    fn from_saved(saved: &serde_json::Value) -> Self {
        let count = |key: &str| saved.get(key).and_then(serde_json::Value::as_u64).map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
        let flag = |key: &str| saved.get(key).and_then(serde_json::Value::as_bool).unwrap_or(false);
        Self {
            reminders: count("reminders"),
            awaiting_progress: flag("awaitingProgress"),
            reminded_list: Vec::new(),
            audit_asked: flag("auditAsked"),
            stale_mutations: saved.get("staleMutations").is_some().then(|| count("staleMutations")),
            prompts_since_todo: count("promptsSinceTodo"),
            create_nudged: flag("createNudged"),
            user_wait: flag("userWait"),
            kept: saved.is_object(),
        }
    }

    fn to_saved(&self) -> Option<serde_json::Value> {
        if !self.kept {
            return None;
        }
        let mut saved = serde_json::json!({ "reminders": self.reminders, "awaitingProgress": self.awaiting_progress, "auditAsked": self.audit_asked });
        if let Some(stale) = self.stale_mutations {
            saved["staleMutations"] = stale.into();
        }
        if self.prompts_since_todo > 0 {
            saved["promptsSinceTodo"] = self.prompts_since_todo.into();
        }
        if self.create_nudged {
            saved["createNudged"] = true.into();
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
    /// A delegated agent: its owner receives its last answer as the report.
    delegated: bool,
    check: Mutex<Check>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl TodoGuards {
    pub fn new(view: Arc<dyn TodoView>, hidden_agent: bool) -> Self {
        Self { view, hidden_agent, delegated: false, check: Mutex::new(Check::default()) }
    }

    pub fn delegated(mut self, delegated: bool) -> Self {
        self.delegated = delegated;
        self
    }

    /// The cycle state the session record carries (`session.todoCheck`), when it has any.
    pub fn with_saved(self, saved: Option<&serde_json::Value>) -> Self {
        if let Some(saved) = saved {
            *lock(&self.check) = Check::from_saved(saved);
        }
        self
    }

    /// A turn starts: `genuine` (a real user prompt) opens a new cycle while keeping the stale-list counter.
    pub fn begin_turn(&self, genuine: bool) {
        if genuine {
            self.view.turn_started();
            let mut check = lock(&self.check);
            let stale_mutations = check.stale_mutations;
            let prompts_since_todo = if stale_mutations.is_some() || check.prompts_since_todo > 0 { check.prompts_since_todo.saturating_add(1) } else { 0 };
            *check = Check { kept: true, stale_mutations, prompts_since_todo, ..Check::default() };
        }
    }

    /// `beginTodoTurn` whole: the cycle state, and what the host does for a genuine prompt.
    pub async fn start_turn(&self, genuine: bool) {
        self.begin_turn(genuine);
        if genuine {
            self.view.genuine_prompt().await;
        } else if lock(&self.check).awaiting_progress {
            // The session already stores the list; don't duplicate it in todoCheck.
            let phases = self.view.phases().await;
            lock(&self.check).reminded_list = phases;
        }
    }
}

fn reminder(lines: impl IntoIterator<Item = String>) -> String {
    let mut all = vec!["<system-reminder>".to_owned()];
    all.extend(lines);
    all.push("</system-reminder>".to_owned());
    all.join("\n")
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

    /// The no-list reminder of `stale_reminder` shares this state, so a cycle carries one creation reminder,
    /// whichever goes first.
    fn note_creation_told(&self) {
        let mut check = lock(&self.check);
        check.kept = true;
        check.create_nudged = true;
    }

    fn saved(&self) -> Option<serde_json::Value> {
        lock(&self.check).to_saved()
    }

    async fn stale_reminder(&self, calls: &[ToolCall], results: &[AgentMessage]) -> Option<String> {
        if self.hidden_agent {
            return None;
        }
        // Read before taking the lock: it is never held across an await.
        let phases = self.view.phases().await;
        let user_waiting = self.view.user_waiting().await;
        let mut check = lock(&self.check);
        check.kept = true;
        check.user_wait |= user_waiting;
        for call in calls {
            let kind = results.iter().find(|m| m.tool_call_id() == Some(call.id.as_str())).and_then(|m| m.tool_kind);
            if call.name == TODO_TOOL {
                if kind == Some(ToolKind::Normal) && todo_call_mutates(&call.arguments) {
                    check.user_wait |= todo_waits_for_user(&call.arguments);
                    if check.awaiting_progress && check.reminded_list != phases {
                        check.awaiting_progress = false;
                    }
                    check.stale_mutations = Some(0);
                    check.prompts_since_todo = 0;
                }
                continue;
            }
            // `mutatingCall`: `result?.toolKind` is neither `error` nor `skipped`, so a call with no result
            // message counts too.
            let landed = !matches!(kind, Some(ToolKind::Error | ToolKind::Skipped));
            if landed && self.view.is_mutation(call) {
                check.stale_mutations = Some(check.stale_mutations.unwrap_or(0) + 1);
                if kind == Some(ToolKind::Normal) {
                    check.awaiting_progress = false;
                }
            }
        }
        let has_open = phases.iter().flat_map(|p| &p.tasks).any(|t| t.status.open());
        if !phases.is_empty() && !has_open {
            check.stale_mutations = Some(0);
            check.prompts_since_todo = 0;
            return None;
        }
        if check.user_wait || (phases.is_empty() && check.create_nudged) {
            return None;
        }
        if check.stale_mutations.unwrap_or(0) < STALE_MUTATIONS {
            return None;
        }
        check.stale_mutations = Some(0);
        if phases.is_empty() {
            check.create_nudged = true;
            return Some(reminder([
                "No todo list exists for this work yet. If more than one step is left, set one now with the steps left and advance it as you go; if it is a single step, ignore this. Keep working; do not mention this reminder.".to_owned(),
            ]));
        }
        let mut lines = vec![
            "The todo list has not moved for a while. Advance past the steps that are finished, or set the list again if the plan changed, so the step in progress is the one you are on. Keep working; do not mention this reminder.".to_owned(),
        ];
        lines.extend(phases.iter().flat_map(|p| &p.tasks).map(|t| format!("- [{}] {}", t.status.label(), t.content)));
        Some(reminder(lines))
    }

    async fn completion_reminder(&self, turn_limited: bool) -> Option<String> {
        if turn_limited || self.hidden_agent {
            return None;
        }
        let phases = self.view.phases().await;
        if phases.is_empty() {
            return None;
        }
        // Read before taking the lock: it is never held across an await.
        let background = self.view.awaiting_background_work().await;
        let goal = self.view.goal_active().await;
        let user_waiting = self.view.user_waiting().await;
        let mut check = lock(&self.check);
        check.kept = true;
        check.user_wait |= user_waiting;
        if check.awaiting_progress || check.user_wait {
            return None;
        }
        let open: Vec<&TodoTask> = phases.iter().flat_map(|p| &p.tasks).filter(|t| t.status.open()).collect();
        if !open.is_empty() {
            if check.reminders >= MAX_REMINDERS || background {
                return None;
            }
            check.reminders += 1;
            check.awaiting_progress = true;
            let mut lines = vec![format!("You ended the turn with {} open todo item(s):", open.len())];
            lines.extend(open.iter().map(|t| format!("- {}", t.content)));
            lines.push(
                "Continue them. Mark finished steps done; drop a step only if its requirement was withdrawn or is covered elsewhere; leave blocked steps open."
                    .to_owned(),
            );
            if self.delegated {
                lines.push(REPORT_STANDS.to_owned());
            }
            lines.push(format!("(Reminder {}/{MAX_REMINDERS})", check.reminders));
            check.reminded_list = phases;
            return Some(reminder(lines));
        }
        if check.audit_asked || !goal || background {
            return None;
        }
        check.audit_asked = true;
        check.awaiting_progress = true;
        check.reminded_list = phases;
        Some(reminder([
            "Every todo item is closed but the Goal is still active. Audit each user condition of the Goal objective against current evidence: when all are proven met, call goal with action complete; otherwise set the remaining work in todo and continue.".to_owned(),
        ]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct View {
        phases: Vec<TodoPhase>,
        goal: bool,
    }

    #[async_trait]
    impl TodoView for View {
        async fn phases(&self) -> Vec<TodoPhase> {
            self.phases.clone()
        }
        async fn goal_active(&self) -> bool {
            self.goal
        }
        async fn awaiting_background_work(&self) -> bool {
            false
        }
        async fn user_waiting(&self) -> bool {
            false
        }
        fn is_mutation(&self, call: &ToolCall) -> bool {
            call.name == "edit"
        }
        async fn genuine_prompt(&self) {}
    }

    /// `session.todoCheck` rides the record: a reminder counted in one turn is still counted in the next
    /// (an automatic continuation keeps it), and a genuine prompt opens a new cycle.
    #[tokio::test]
    async fn the_cycle_state_round_trips_through_the_record() {
        let view = || Arc::new(View { phases: open_list(), goal: false });
        let first = TodoGuards::new(view(), false);
        assert_eq!(first.saved(), None, "no check read yet");
        first.start_turn(true).await;
        assert_eq!(first.saved(), Some(serde_json::json!({ "reminders": 0, "awaitingProgress": false, "auditAsked": false })));
        assert!(first.completion_reminder(false).await.is_some());
        let saved = first.saved();
        assert_eq!(saved, Some(serde_json::json!({ "reminders": 1, "awaitingProgress": true, "auditAsked": false })));
        let next = TodoGuards::new(view(), false).with_saved(saved.as_ref());
        next.start_turn(false).await;
        assert!(next.completion_reminder(false).await.is_none(), "the continuation still awaits progress");
        next.start_turn(true).await;
        assert_eq!(next.saved(), Some(serde_json::json!({ "reminders": 0, "awaitingProgress": false, "auditAsked": false })));
    }

    fn batch(names: &[&str]) -> (Vec<ToolCall>, Vec<AgentMessage>) {
        let calls: Vec<ToolCall> = names
            .iter()
            .enumerate()
            .map(|(i, name)| ToolCall { id: format!("c{i}"), name: (*name).into(), arguments: serde_json::json!({}), native_type: None })
            .collect();
        let results = calls.iter().map(|call| AgentMessage::tool_text(call.id.clone(), "ok", ToolKind::Normal)).collect();
        (calls, results)
    }

    /// `todo-check.mjs` `staleTodoReminder`: `todoCheck.staleMutations` is absent until something sets it,
    /// and a todo call, a closed list and a fired reminder each leave a stored 0 (`:104`, `:111`, `:116`).
    #[tokio::test]
    async fn stale_mutations_is_stored_as_zero_where_node_assigns_it() {
        let bare = serde_json::json!({ "reminders": 0, "awaitingProgress": false, "auditAsked": false });
        let with = |count: u64| serde_json::json!({ "reminders": 0, "awaitingProgress": false, "auditAsked": false, "staleMutations": count });
        let open = || Arc::new(View { phases: open_list(), goal: false });

        let guards = TodoGuards::new(open(), false);
        assert!(guards.stale_reminder(&[], &[]).await.is_none());
        assert_eq!(guards.saved(), Some(bare), "reading the check sets no count");

        let (calls, results) = batch(&["edit"]);
        assert!(guards.stale_reminder(&calls, &results).await.is_none());
        assert_eq!(guards.saved(), Some(with(1)));

        let (calls, results) = batch(&[TODO_TOOL]);
        assert!(guards.stale_reminder(&calls, &results).await.is_none());
        assert_eq!(guards.saved(), Some(with(0)), "a todo call resets to a stored 0");

        let (calls, results) = batch(&["edit"; 10]);
        assert!(guards.stale_reminder(&calls, &results).await.is_some(), "the tenth mutation fires the reminder");
        assert_eq!(guards.saved(), Some(with(0)), "a fired reminder resets to a stored 0");

        let closed = TodoGuards::new(
            Arc::new(View { phases: vec![TodoPhase { tasks: vec![TodoTask { content: "done".into(), status: TodoStatus::Completed }] }], goal: false }),
            false,
        );
        assert!(closed.stale_reminder(&[], &[]).await.is_none());
        assert_eq!(closed.saved(), Some(with(0)), "a finished list stores 0");

        let restored = TodoGuards::new(open(), false).with_saved(Some(&with(0)));
        assert_eq!(restored.saved(), Some(with(0)), "a stored 0 survives the record round trip");
    }

    /// A brief's start reminder already told the agent to create its list: ten mutations with no list add no
    /// second creation reminder, and the told state rides the record.
    #[tokio::test]
    async fn a_told_agent_gets_no_second_creation_reminder() {
        let empty = || Arc::new(View { phases: Vec::new(), goal: false });
        let told = TodoGuards::new(empty(), false);
        told.start_turn(true).await;
        told.note_creation_told();
        let (calls, results) = batch(&["edit"; 10]);
        assert!(told.stale_reminder(&calls, &results).await.is_none());
        assert_eq!(told.saved().unwrap()["createNudged"], true);
        let restored = TodoGuards::new(empty(), false).with_saved(told.saved().as_ref());
        assert!(restored.stale_reminder(&calls, &results).await.is_none());

        let untold = TodoGuards::new(empty(), false);
        untold.start_turn(true).await;
        assert!(untold.stale_reminder(&calls, &results).await.is_some(), "without the start reminder the ten-call one still fires");
    }

    /// `todo-check.mjs` `mutatingCall`: only a result whose `toolKind` is `error` or `skipped` keeps a mutating
    /// call out of the count; a call with no result message in the batch counts.
    #[tokio::test]
    async fn a_mutating_call_without_a_result_counts_unless_its_result_failed_or_was_skipped() {
        let with = |count: u64| serde_json::json!({ "reminders": 0, "awaitingProgress": false, "auditAsked": false, "staleMutations": count });
        let guards = TodoGuards::new(Arc::new(View { phases: open_list(), goal: false }), false);
        let (calls, _) = batch(&["edit", "edit", "edit", "edit"]);
        let results = vec![
            AgentMessage::tool_text("c0", "boom", ToolKind::Error),
            AgentMessage::tool_text("c1", "skipped", ToolKind::Skipped),
            AgentMessage::tool_text("c2", "ok", ToolKind::Normal),
        ];
        assert!(guards.stale_reminder(&calls, &results).await.is_none());
        assert_eq!(guards.saved(), Some(with(2)), "c2 has a normal result and c3 has none: both count; c0 and c1 do not");
    }

    fn open_list() -> Vec<TodoPhase> {
        vec![TodoPhase { tasks: vec![TodoTask { content: "write".into(), status: TodoStatus::InProgress }] }]
    }

    #[tokio::test]
    async fn open_items_remind_three_times_and_only_after_progress() {
        let guards = TodoGuards::new(Arc::new(View { phases: open_list(), goal: false }), false);
        let first = guards.completion_reminder(false).await.unwrap();
        assert!(first.contains("1 open todo item(s)") && first.contains("(Reminder 1/3)"));
        assert!(guards.completion_reminder(false).await.is_none(), "no progress yet");
        let (mut calls, mut results) = batch(&["read", TODO_TOOL, TODO_TOOL, "edit", "edit", "edit", "edit"]);
        calls[1].arguments = serde_json::json!({"op": "view"});
        calls[2].arguments = serde_json::json!({"op": "set", "items": ["write"]});
        results[3].tool_kind = Some(ToolKind::Error);
        results[4].tool_kind = Some(ToolKind::Skipped);
        results[5].tool_kind = Some(ToolKind::CacheHit);
        results.pop();
        guards.stale_reminder(&calls, &results).await;
        assert!(guards.completion_reminder(false).await.is_none(), "no change landed");
        let (calls, results) = batch(&["edit"]);
        for expected in ["Reminder 2/3", "Reminder 3/3"] {
            guards.stale_reminder(&calls, &results).await;
            assert!(guards.completion_reminder(false).await.unwrap().contains(expected));
        }
        guards.stale_reminder(&calls, &results).await;
        assert!(guards.completion_reminder(false).await.is_none(), "cap of three");
        assert!(guards.completion_reminder(true).await.is_none());
    }

    #[tokio::test]
    async fn only_a_delegated_agent_is_told_how_its_report_stands() {
        let reminder = |delegated: bool| async move {
            let guards = TodoGuards::new(Arc::new(View { phases: open_list(), goal: false }), false).delegated(delegated);
            guards.completion_reminder(false).await.unwrap()
        };
        let open = "<system-reminder>\nYou ended the turn with 1 open todo item(s):\n- write\nContinue them. Mark finished steps done; drop a step only if its requirement was withdrawn or is covered elsewhere; leave blocked steps open.\n";
        assert_eq!(reminder(false).await, format!("{open}(Reminder 1/3)\n</system-reminder>"), "the lead's reminder is unchanged");
        assert_eq!(reminder(true).await, format!("{open}{REPORT_STANDS}\n(Reminder 1/3)\n</system-reminder>"));
    }

    #[tokio::test]
    async fn a_denied_approval_makes_the_turn_wait_on_the_user() {
        let guards = TodoGuards::new(Arc::new(View { phases: open_list(), goal: false }), false);
        guards.note_user_wait();
        assert!(guards.completion_reminder(false).await.is_none());
        guards.begin_turn(false);
        assert!(guards.completion_reminder(false).await.is_none(), "an automatic continuation is not an answer");
        guards.begin_turn(true);
        assert!(guards.completion_reminder(false).await.is_some());
    }

    #[tokio::test]
    async fn only_a_successful_todo_can_mark_a_plain_question_as_waiting() {
        let view = || Arc::new(View { phases: open_list(), goal: false });
        let (mut calls, results) = batch(&[TODO_TOOL]);
        calls[0].arguments = serde_json::json!({"op": "view", "waitForUser": true});
        let failed = TodoGuards::new(view(), false);
        failed.stale_reminder(&calls, &[AgentMessage::tool_text("c0", "invalid", ToolKind::Error)]).await;
        assert!(failed.completion_reminder(false).await.is_some());

        let guards = TodoGuards::new(view(), false);
        guards.stale_reminder(&calls, &results).await;
        assert!(guards.completion_reminder(false).await.is_none(), "the question must stand without a second send");
        let resumed = TodoGuards::new(view(), false).with_saved(guards.saved().as_ref());
        resumed.start_turn(false).await;
        assert!(resumed.completion_reminder(false).await.is_none(), "reopening the session is not an answer");
        resumed.start_turn(true).await;
        assert!(resumed.completion_reminder(false).await.unwrap().contains("Reminder 1/3"));
    }

    /// A question left unanswered is recorded outside the loop (the todo store): the check
    /// reads it from the view (`userWaits.has(id)`).
    #[tokio::test]
    async fn a_question_the_view_reports_unanswered_makes_the_turn_wait_on_the_user() {
        struct Waiting(View);
        #[async_trait]
        impl TodoView for Waiting {
            async fn phases(&self) -> Vec<TodoPhase> {
                self.0.phases().await
            }
            async fn goal_active(&self) -> bool {
                false
            }
            async fn awaiting_background_work(&self) -> bool {
                false
            }
            async fn user_waiting(&self) -> bool {
                true
            }
            fn is_mutation(&self, _: &ToolCall) -> bool {
                false
            }
            async fn genuine_prompt(&self) {}
        }
        let guards = TodoGuards::new(Arc::new(Waiting(View { phases: open_list(), goal: false })), false);
        assert!(guards.completion_reminder(false).await.is_none());
    }

    #[tokio::test]
    async fn stale_counter_persists_across_user_prompts_until_todo_or_close() {
        let open = || Arc::new(View { phases: open_list(), goal: false });
        let first = TodoGuards::new(open(), false);
        first.start_turn(true).await;
        let (calls, results) = batch(&["edit"; 4]);
        assert!(first.stale_reminder(&calls, &results).await.is_none());

        // Second user prompt keeps the mutation count and increments promptsSinceTodo.
        let second = TodoGuards::new(open(), false).with_saved(first.saved().as_ref());
        second.start_turn(true).await;
        assert_eq!(second.saved().unwrap()["staleMutations"], 4);
        assert_eq!(second.saved().unwrap()["promptsSinceTodo"], 1);
        let (calls, results) = batch(&["edit"; 4]);
        assert!(second.stale_reminder(&calls, &results).await.is_none());

        // Third user prompt: 2 more mutations bring the total to 10 and fire the reminder.
        let third = TodoGuards::new(open(), false).with_saved(second.saved().as_ref());
        third.start_turn(true).await;
        assert_eq!(third.saved().unwrap()["promptsSinceTodo"], 2);
        let (calls, results) = batch(&["edit"; 2]);
        let nudge = third.stale_reminder(&calls, &results).await.expect("tenth mutation across three prompts fires");
        assert!(nudge.contains("The todo list has not moved for a while"), "{nudge}");
        assert_eq!(third.saved().unwrap()["staleMutations"], 0);

        // A todo call resets both staleMutations and promptsSinceTodo.
        let (calls, results) = batch(&[TODO_TOOL]);
        assert!(third.stale_reminder(&calls, &results).await.is_none());
        assert!(third.saved().unwrap().get("promptsSinceTodo").is_none());
    }
}
