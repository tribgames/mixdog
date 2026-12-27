//! `SessionSeams::todo_view`: the todo list, Goal and background work as the turn guards read
//! them. A thin binder over [`HostTodoView`]; the session id Node's `awaitingBackgroundWork`
//! takes is the thread's own id (`goal_lane::continuation_input` reads it the same way).

use std::sync::Arc;

use mixdog_agent::todo::TodoView;
use mixdog_protocol::ThreadId;
use mixdog_store::schema::record::Header;
use mixdog_tools::state::goal::GoalPort;
use mixdog_tools::state::todo::TodoStore;

use crate::run_host::guards::{HostTodoView, RunningWork};

/// What every session's guards read from, built once.
pub struct TodoViews {
    todos: Arc<dyn TodoStore>,
    goals: Arc<dyn GoalPort>,
    work: Arc<dyn RunningWork>,
}

impl TodoViews {
    pub fn new(todos: Arc<dyn TodoStore>, goals: Arc<dyn GoalPort>, work: Arc<dyn RunningWork>) -> Self {
        Self { todos, goals, work }
    }

    /// The seam: `todo_view(&ThreadId, &Header)`. The header names nothing the guards read.
    pub fn todo_view(&self, thread: &ThreadId, _header: &Header) -> Arc<dyn TodoView> {
        Arc::new(HostTodoView::new(thread.clone(), self.todos.clone(), self.goals.clone(), self.work.clone()))
    }
}
