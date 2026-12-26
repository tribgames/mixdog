//! The host half of the todo/goal turn guards (Node `session/loop/no-tool-turn/todo-check.mjs`
//! and `shared/background-wait.mjs`). The logic is `mixdog_agent::todo::TodoGuards`; this
//! supplies what it reads — the list and the Goal through the session actor's stores and the
//! background work a turn waits on — and the turn-start step.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::seams::RunningTask;
use mixdog_agent::env::TurnGuards;
use mixdog_agent::todo::{TodoGuards, TodoView};
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_tools::state::goal::GoalPort;
use mixdog_tools::state::todo::{TodoList, TodoStore};

/// The running background work of the process (`hasActiveBackgroundTasks`).
#[async_trait]
pub trait RunningWork: Send + Sync {
    /// Whether a task owned by `session_id` on `surface` is running. `awaited_only` leaves out
    /// `detached` tasks.
    async fn has_active(&self, session_id: &str, surface: &str, awaited_only: bool) -> bool;
    /// The tasks [`Self::has_active`] counts, in the order they started.
    fn running(&self, session_id: &str, surface: &str, awaited_only: bool) -> Vec<RunningTask>;
}

/// The surfaces a session waits on, each with its `awaited_only`: a detached shell job wakes nobody.
const AWAITED_SURFACES: [(&str, bool); 3] = [("agent", false), ("tool", false), ("shell", true)];

/// Whether the session waits on work that will wake it: an agent it started is still running, a call of its tools that
/// went on in the background is, or a background shell job it started is, for as long as it runs: a question the user asks
/// meanwhile does not end the wait.
pub async fn awaiting_background_work(work: &dyn RunningWork, session_id: &str) -> bool {
    let id = mixdog_js::js_trim(session_id);
    if id.is_empty() {
        return false;
    }
    for (surface, awaited_only) in AWAITED_SURFACES {
        if work.has_active(id, surface, awaited_only).await {
            return true;
        }
    }
    false
}

/// The tasks [`awaiting_background_work`] waits on, one by one.
pub fn background_tasks(work: &dyn RunningWork, session_id: &str) -> Vec<RunningTask> {
    let id = mixdog_js::js_trim(session_id);
    if id.is_empty() {
        return Vec::new();
    }
    AWAITED_SURFACES.into_iter().flat_map(|(surface, awaited_only)| work.running(id, surface, awaited_only)).collect()
}

/// What the guards read, from the session's own stores.
pub struct HostTodoView {
    thread: ThreadId,
    session_id: String,
    todos: Arc<dyn TodoStore>,
    goals: Arc<dyn GoalPort>,
    work: Arc<dyn RunningWork>,
}

impl HostTodoView {
    /// The view of one thread; its session id (`awaitingBackgroundWork`'s key) is the thread's id.
    pub fn new(thread: ThreadId, todos: Arc<dyn TodoStore>, goals: Arc<dyn GoalPort>, work: Arc<dyn RunningWork>) -> Self {
        Self { session_id: thread.as_str().to_owned(), thread, todos, goals, work }
    }
}

/// The turn guards of one session, with the turn-start step that belongs to them.
pub struct SessionGuards {
    guards: Arc<TodoGuards>,
}

impl SessionGuards {
    /// `hidden_agent`: the role's name is one of the hidden agents (it defines its own output).
    pub fn new(
        thread: ThreadId,
        session_id: &str,
        hidden_agent: bool,
        todos: Arc<dyn TodoStore>,
        goals: Arc<dyn GoalPort>,
        work: Arc<dyn RunningWork>,
    ) -> Self {
        let view = Arc::new(HostTodoView { thread, session_id: session_id.to_owned(), todos, goals, work });
        Self { guards: Arc::new(TodoGuards::new(view, hidden_agent)) }
    }

    /// Install as the loop's `guards`.
    pub fn guards(&self) -> Arc<dyn TurnGuards> {
        self.guards.clone()
    }

    /// `beginTodoTurn`: a turn starts; `genuine` (a real user prompt) opens a new cycle.
    /// A finished list stays on screen until the user moves on, then goes the way a finished Goal
    /// does; an active Goal keeps it for its audit.
    pub async fn begin_turn(&self, genuine: bool) {
        self.guards.start_turn(genuine).await;
    }
}

const TODO_START_TEXT: &str = "Apply the Plan rule to this brief now, before your first tool call. Do not mention this reminder.";

/// `todoStartReminder`: a delegated agent received a new brief with no open list — the hidden
/// reminder trailing that prompt, once per prompt. `has_todo_tool` is whether its tools include
/// the todo tool; `hidden_agent` whether its role is a hidden one.
pub fn todo_start_reminder(delegated: bool, hidden_agent: bool, has_todo_tool: bool, open_items: usize) -> Option<String> {
    if !delegated || hidden_agent || !has_todo_tool || open_items > 0 {
        return None;
    }
    Some(format!("<system-reminder>\n{TODO_START_TEXT}\n</system-reminder>"))
}

const MCP_TOOL_PREFIX: &str = "mcp__plugin_mixdog_mixdog__";

/// A tool name without its MCP plugin prefix.
pub fn strip_mcp(name: &str) -> &str {
    name.strip_prefix(MCP_TOOL_PREFIX).unwrap_or(name)
}

pub fn is_shell_tool(name: &str) -> bool {
    matches!(strip_mcp(name), "shell" | "bash_session")
}

/// `_isGitMutationTool`: a `worktree` call that changes anything.
pub fn is_git_mutation(name: &str, args: &JsonValue) -> bool {
    match strip_mcp(name).to_lowercase().as_str() {
        "worktree" => mixdog_tools::git::worktree_call_mutates(args),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use mixdog_tools::orch::util::PortError;
    use mixdog_tools::state::goal::{GoalSettlement, GoalSnapshot};
    use serde_json::json;

    use super::*;

    struct Todos {
        list: Mutex<TodoList>,
        waiting: Mutex<bool>,
    }

    impl Todos {
        fn new(list: TodoList) -> Self {
            Self { list: Mutex::new(list), waiting: Mutex::new(false) }
        }
    }

    struct Goal(Option<&'static str>);

    #[async_trait]
    impl GoalPort for Goal {
        async fn status(&self, _: &ThreadId) -> Result<GoalSnapshot, PortError> {
            Ok(GoalSnapshot { goal: self.0.map(|s| json!({ "id": "g", "status": s })), remaining_ms: None })
        }
        async fn create(&self, _: &ThreadId, _: String, _: Option<u64>) -> Result<GoalSnapshot, PortError> {
            unreachable!()
        }
        async fn revise(&self, _: &ThreadId, _: String) -> Result<GoalSnapshot, PortError> {
            unreachable!()
        }
        async fn settle(&self, _: &ThreadId, _: GoalSettlement) -> Result<GoalSnapshot, PortError> {
            unreachable!()
        }
        async fn extend(&self, _: &ThreadId, _: u64) -> Result<GoalSnapshot, PortError> {
            unreachable!()
        }
    }

    /// Running tasks as `(session, surface, detached)`.
    struct Work(Vec<(&'static str, &'static str, bool)>);

    #[async_trait]
    impl RunningWork for Work {
        async fn has_active(&self, session_id: &str, surface: &str, awaited_only: bool) -> bool {
            !self.running(session_id, surface, awaited_only).is_empty()
        }
        fn running(&self, session_id: &str, surface: &str, awaited_only: bool) -> Vec<RunningTask> {
            let counted = self.0.iter().filter(|(s, sf, detached)| *s == session_id && *sf == surface && !(awaited_only && *detached));
            counted.map(|(_, sf, _)| RunningTask { task_id: format!("{sf}-task"), surface: (*sf).to_owned(), label: String::new(), running_ms: None }).collect()
        }
    }

    fn list(status: &str) -> TodoList {
        serde_json::from_value(json!({
            "phases": [{ "name": "p", "tasks": [{ "content": "a", "status": status }] }],
            "updated_at_ms": 0,
        }))
        .unwrap()
    }
    fn guards(list: TodoList, goal: Option<&'static str>, work: Work) -> (SessionGuards, Arc<Todos>) {
        let todos = Arc::new(Todos::new(list));
        let guards = SessionGuards::new(ThreadId::from("t"), "s1", false, todos.clone(), Arc::new(Goal(goal)), Arc::new(work));
        (guards, todos)
    }

    #[tokio::test]
    async fn a_genuine_prompt_clears_a_finished_list_unless_a_goal_is_active() {
        let (g, todos) = guards(list("completed"), None, Work(vec![]));
        g.begin_turn(false).await;
        assert!(!todos.list.lock().unwrap().phases.is_empty(), "an automatic continuation keeps it");
        g.begin_turn(true).await;
        assert!(todos.list.lock().unwrap().phases.is_empty());
        let (g, todos) = guards(list("completed"), Some("active"), Work(vec![]));
        g.begin_turn(true).await;
        assert!(!todos.list.lock().unwrap().phases.is_empty(), "an active Goal keeps it for its audit");
        let (g, todos) = guards(list("pending"), None, Work(vec![]));
        g.begin_turn(true).await;
        assert!(!todos.list.lock().unwrap().phases.is_empty(), "open items stay");
    }

    #[tokio::test]
    async fn the_goal_audit_waits_out_a_background_job_across_the_users_next_prompts() {
        // A running shell job is waited on however many prompts the user sent since it started;
        // a detached one never is; a running agent always is.
        let closed = |work| guards(list("completed"), Some("active"), Work(work)).0;
        let g = closed(vec![("s1", "shell", false)]);
        g.begin_turn(true).await;
        assert!(g.guards().completion_reminder(false).await.is_none());
        g.begin_turn(true).await;
        assert!(g.guards().completion_reminder(false).await.is_none(), "a question asked meanwhile does not end the wait");
        assert!(closed(vec![("s1", "shell", true)]).guards().completion_reminder(false).await.is_some(), "a detached process is not awaited");
        assert!(closed(vec![("s1", "agent", false)]).guards().completion_reminder(false).await.is_none());
        assert!(closed(vec![("other", "agent", false)]).guards().completion_reminder(false).await.is_some(), "another session's agent is not ours");
    }

    #[tokio::test]
    async fn a_list_with_open_steps_asks_for_nothing_and_keeps_its_state() {
        for status in ["pending", "in_progress"] {
            for goal in [None, Some("active")] {
                let (g, todos) = guards(list(status), goal, Work(vec![]));
                g.begin_turn(true).await;
                assert!(g.guards().completion_reminder(false).await.is_none(), "{status} {goal:?}");
                assert_eq!(*todos.list.lock().unwrap(), list(status));
            }
        }
    }

    #[tokio::test]
    async fn a_closed_list_asks_for_the_goal_audit_once() {
        let (g, _) = guards(list("completed"), Some("active"), Work(vec![]));
        assert!(g.guards().completion_reminder(false).await.expect("audit").contains("Audit each user condition"));
        assert!(g.guards().completion_reminder(false).await.is_none(), "asked once");
        let (g, _) = guards(list("completed"), Some("blocked"), Work(vec![]));
        assert!(g.guards().completion_reminder(false).await.is_none(), "only an active Goal");
    }

    #[test]
    fn the_start_reminder_only_trails_a_brief_of_an_agent_with_no_open_list() {
        assert!(todo_start_reminder(true, false, true, 0).unwrap().starts_with("<system-reminder>\nApply the Plan rule"));
        for (delegated, hidden, tool, open) in [(false, false, true, 0), (true, true, true, 0), (true, false, false, 0), (true, false, true, 2)] {
            assert!(todo_start_reminder(delegated, hidden, tool, open).is_none());
        }
    }

    #[tokio::test]
    async fn only_a_user_turn_clears_ask_user_wait_and_lets_the_audit_come() {
        let thread = ThreadId::from("t-wait");
        let todos = Arc::new(Todos::new(list("completed")));
        let view = Arc::new(HostTodoView::new(thread.clone(), todos.clone(), Arc::new(Goal(Some("active"))), Arc::new(Work(vec![]))));

        // Dismissed ask_user marks the thread as waiting on the user, holding the audit back for that turn.
        todos.note_user_wait(&thread);
        let dismissed_turn = TodoGuards::new(view.clone(), false);
        assert!(dismissed_turn.completion_reminder(false).await.is_none());

        let automatic = TodoGuards::new(view.clone(), false);
        automatic.start_turn(false).await;
        assert!(automatic.completion_reminder(false).await.is_none(), "a task notification cannot answer the question");

        // The next user turn runs the production path (`TodoGuards::start_turn`) and clears the wait.
        let next_turn = TodoGuards::new(view, false);
        next_turn.start_turn(true).await;
        assert!(!todos.user_waiting(&thread));
        assert!(next_turn.completion_reminder(false).await.is_some(), "the audit comes on the next turn");
    }

    #[async_trait]
    impl TodoStore for Todos {
        async fn read(&self, _: &ThreadId) -> TodoList {
            self.list.lock().unwrap().clone()
        }
        async fn update(&self, _: &ThreadId, f: &mut mixdog_tools::state::todo::TodoEdit<'_>) -> Result<(), String> {
            let current = self.list.lock().unwrap().clone();
            let next = f(&current)?;
            *self.list.lock().unwrap() = next;
            Ok(())
        }
        fn note_user_wait(&self, _: &ThreadId) {
            *self.waiting.lock().unwrap() = true;
        }
        fn user_waiting(&self, _: &ThreadId) -> bool {
            *self.waiting.lock().unwrap()
        }
        fn turn_started(&self, _: &ThreadId) {
            *self.waiting.lock().unwrap() = false;
        }
    }
}

#[async_trait]
impl TodoView for HostTodoView {
    async fn all_closed(&self) -> bool {
        self.todos.read(&self.thread).await.all_closed()
    }

    async fn goal_active(&self) -> bool {
        // A Goal that cannot be read is no active Goal (`activeGoal` catches).
        self.goals
            .status(&self.thread)
            .await
            .ok()
            .and_then(|snapshot| snapshot.goal)
            .is_some_and(|goal| goal.get("status").and_then(|s| s.as_str()) == Some("active"))
    }

    async fn awaiting_background_work(&self) -> bool {
        awaiting_background_work(self.work.as_ref(), &self.session_id).await
    }

    async fn user_waiting(&self) -> bool {
        self.todos.user_waiting(&self.thread)
    }

    fn turn_started(&self) {
        self.todos.turn_started(&self.thread);
    }

    /// A finished list stays on screen until the user moves on and then goes the way a finished Goal does; an active
    /// Goal keeps it for its audit.
    async fn genuine_prompt(&self) {
        if self.todos.read(&self.thread).await.all_closed() && !self.goal_active().await {
            // `clearTodo`; a failed write leaves the list as it was.
            let _ = self.todos.update(&self.thread, &mut |_| Ok(TodoList::default())).await;
        }
    }
}
