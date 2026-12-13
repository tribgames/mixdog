//! `worktree`: the session's Mixdog-managed Git worktrees ([`worktree`]). Git itself runs in the
//! shell; only the worktrees Mixdog cleans up go through this tool, so their session moves, guards and
//! journal stay the session runtime's. Every answer is text: failures are `error: …` strings or a
//! coded refusal's JSON, not tool errors.

#[cfg(test)]
mod feature_tests;
mod worktree;

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_scm::exec::Exec;
use mixdog_scm::git::Git;

use self::worktree::Env;
pub use self::worktree::SessionOp;
pub use self::worktree::SessionWorktrees;
pub use self::worktree::WorktreeServices;
pub use self::worktree::worktree_call_mutates;

use crate::code_graph::text_output;
use crate::orch::util::spec_from_def;

/// The tool's name.
pub const WORKTREE_TOOL: &str = "worktree";

const SPEC: &str = include_str!("specs/worktree.json");
const AGENT_SPEC: &str = include_str!("specs/worktree.agent.json");

pub struct WorktreeTool {
    spec: ToolSpec,
    /// What a delegated agent's session is sent: `list` and its own read-only snapshot.
    agent_spec: ToolSpec,
    worktrees: Option<Arc<WorktreeServices>>,
}

impl WorktreeTool {
    /// Without worktree services only `list` works and every other operation is refused as "not
    /// the Lead".
    pub fn new() -> Self {
        Self { spec: spec_from_def(SPEC, false, &[]), agent_spec: spec_from_def(AGENT_SPEC, false, &[]), worktrees: None }
    }

    /// The managed-worktree services: `mixdog-scm`'s manager and the session transitions.
    #[must_use]
    pub fn with_worktrees(mut self, services: Arc<WorktreeServices>) -> Self {
        self.worktrees = Some(services);
        self
    }
}

impl Default for WorktreeTool {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Tool for WorktreeTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn agent_spec(&self) -> Option<&ToolSpec> {
        Some(&self.agent_spec)
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        // On every exit, a cancelled call included, the call is a turn boundary for the session's folder.
        let _settled = crate::exec::settle::SettleGuard::new(ctx.review.clone(), ctx.cwd.as_path().to_string_lossy().into_owned());
        let env = Env {
            git: Git::new(Arc::new(Exec::new(ctx.processes.clone())), ctx.io.maintenance),
            lane: ctx.io.maintenance,
            cancel: &ctx.cancel,
            session_id: ctx.thread_id.to_string(),
            tool_call_id: ctx.call_id.to_string(),
            cwd: ctx.cwd.as_path().to_path_buf(),
            services: self.worktrees.as_ref(),
        };
        Ok(text_output(worktree::execute(args, &env).await))
    }
}
