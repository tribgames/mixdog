//! The host half of the todo/goal turn guards (Node `session/loop/no-tool-turn/todo-check.mjs`
//! and `shared/background-wait.mjs`). The logic is `mixdog_agent::todo::TodoGuards`; this
//! supplies what it reads — the list and the Goal through the session actor's stores, the
//! background work a turn waits on, and which calls count as work — and the turn-start step.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::seams::RunningTask;
use mixdog_agent::env::TurnGuards;
use mixdog_agent::todo::{TodoGuards, TodoView};
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_tools::state::goal::GoalPort;
use mixdog_tools::state::todo::{TodoList, TodoStore};

/// The running background work of the process (`hasActiveBackgroundTasks`).
#[async_trait]
pub trait RunningWork: Send + Sync {
    /// Whether a task owned by `session_id` on `surface` is running. `awaited_only` leaves out the shell commands the model
    /// did not say it waits for.
    async fn has_active(&self, session_id: &str, surface: &str, awaited_only: bool) -> bool;
    /// The tasks of `session_id` that run on `surface`, awaited or not, in the order they started.
    fn running(&self, session_id: &str, surface: &str) -> Vec<RunningTask>;
}

/// The surfaces a session waits on, each with its `awaited_only`: a shell command may be a server that never ends.
const AWAITED_SURFACES: [(&str, bool); 3] = [("agent", false), ("tool", false), ("shell", true)];

/// Whether the session waits on work that will wake it: an agent it started is still running, a call of its tools that
/// went on in the background is, or a background shell command it said it waits for is, for as long as it runs: a question the
/// user asks meanwhile does not end the wait.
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

/// The tasks the session left running, one by one, those it does not wait for among them.
pub fn background_tasks(work: &dyn RunningWork, session_id: &str) -> Vec<RunningTask> {
    let id = mixdog_js::js_trim(session_id);
    if id.is_empty() {
        return Vec::new();
    }
    AWAITED_SURFACES.into_iter().flat_map(|(surface, _)| work.running(id, surface)).collect()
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

fn is_agent_work(name: &str, args: &JsonValue) -> bool {
    strip_mcp(name).eq_ignore_ascii_case("agent")
        && mixdog_tools::orch::agent::resolve_agent_action(args).is_some_and(|a| a.eq_ignore_ascii_case("spawn") || a.eq_ignore_ascii_case("send"))
}

/// The work a todo list tracks: file edits, command execution, managed-worktree changes and delegated agent work.
fn is_mutating_call(name: &str, args: &JsonValue) -> bool {
    let lowered = strip_mcp(name).to_lowercase();
    lowered == "apply_patch" || lowered == "edit" || is_git_mutation(name, args) || is_shell_tool(name) || is_agent_work(name, args)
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

    /// Running tasks as `(session, surface, not awaited)`.
    struct Work(Vec<(&'static str, &'static str, bool)>);

    #[async_trait]
    impl RunningWork for Work {
        async fn has_active(&self, session_id: &str, surface: &str, awaited_only: bool) -> bool {
            self.0.iter().any(|(s, sf, unawaited)| *s == session_id && *sf == surface && !(awaited_only && *unawaited))
        }
        fn running(&self, session_id: &str, surface: &str) -> Vec<RunningTask> {
            let counted = self.0.iter().filter(|(s, sf, _)| *s == session_id && *sf == surface);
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
    async fn the_goal_audit_waits_out_a_background_job_across_the_users_next_prompts() {
        // An awaited command is waited on however many prompts the user sent since it started; one left running never is; a
        // running agent always is.
        let closed = |work| guards(list("completed"), Some("active"), Work(work)).0;
        let g = closed(vec![("s1", "shell", false)]);
        g.begin_turn(true).await;
        assert!(g.guards().completion_reminder(false).await.is_none());
        g.begin_turn(true).await;
        assert!(g.guards().completion_reminder(false).await.is_none(), "a question asked meanwhile does not end the wait");
        assert!(closed(vec![("s1", "shell", true)]).guards().completion_reminder(false).await.is_some(), "a server left running is not awaited");
        assert!(closed(vec![("s1", "agent", false)]).guards().completion_reminder(false).await.is_none());
        assert!(closed(vec![("other", "agent", false)]).guards().completion_reminder(false).await.is_some(), "another session's agent is not ours");
    }

    #[tokio::test]
    async fn a_closed_list_asks_for_the_goal_audit_once() {
        let (g, _) = guards(list("completed"), Some("active"), Work(vec![]));
        assert!(g.guards().completion_reminder(false).await.expect("audit").contains("Audit each user condition"));
        assert!(g.guards().completion_reminder(false).await.is_none(), "asked once");
        let (g, _) = guards(list("completed"), Some("blocked"), Work(vec![]));
        assert!(g.guards().completion_reminder(false).await.is_none(), "only an active Goal");
    }

    #[tokio::test]
    async fn the_view_tells_work_from_reads_and_lists_the_open_steps() {
        let todos = Arc::new(Todos::new(list("in_progress")));
        let view = HostTodoView::new(ThreadId::from("t"), todos, Arc::new(Goal(None)), Arc::new(Work(vec![])));
        assert_eq!(view.open_steps().await, ["1. [>] a"]);
        for (name, args, work) in [
            ("edit", json!({}), true),
            ("shell", json!({ "command": "ls" }), true),
            ("agent", json!({ "action": "spawn", "agent": "worker", "prompt": "do it" }), true),
            ("agent", json!({ "action": "status" }), false),
            ("worktree", json!({ "action": "list" }), false),
            ("read", json!({}), false),
            ("grep", json!({}), false),
            ("todo", json!({ "op": "advance" }), false),
        ] {
            let call = ToolCall { id: "c".into(), name: name.into(), arguments: args, native_type: None };
            assert_eq!(view.is_mutation(&call), work, "{name} {}", call.arguments);
        }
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

    async fn open_steps(&self) -> Vec<String> {
        self.todos.read(&self.thread).await.open_lines()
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

    fn is_mutation(&self, call: &ToolCall) -> bool {
        is_mutating_call(&call.name, &call.arguments)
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
