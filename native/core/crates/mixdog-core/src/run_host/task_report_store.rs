use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::{JobBoard, JobKind};
use mixdog_agent::agent_tool::flow::seams::OwnerNotify;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_core_agents::agents::AgentPool;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::work_provenance::{Holding, WorkKind};
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::agent_registry::AgentRegistry as Workers;
use mixdog_core_session::session::agent_registry::flow::SessionCompletions;
use mixdog_core_session::session::pending_read::PendingQueue;
use mixdog_rt::DurabilityIo;
use mixdog_services::task_reports::chain::{AgentTask, Owed};
use mixdog_services::task_reports::follow::{RuntimeView, SessionRecord};
use mixdog_services::task_reports::host::{AgentRegistry, InFlight, SessionStore, TurnArtifacts};
use mixdog_services::task_reports::rows::ChainRows;
use serde_json::Value;

use super::room_files::turn_files;

/// [`SessionStore`] over the session directory.
pub struct DirectoryReportSessions {
    pub directory: Arc<SessionDirectory>,
    pub queue: Arc<PendingQueue>,
    pub completions: Arc<SessionCompletions>,
    pub lane: DurabilityIo,
    pub data_dir: PathBuf,
    /// `sensitive_scopes(&[home, mixdog home, data dir])`: files under them are never reported.
    pub scopes: Vec<Vec<String>>,
}

#[async_trait]
impl SessionStore for DirectoryReportSessions {
    async fn read_chain(&self, session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String> {
        match self.directory.read_chain(&ThreadId::from(session_id), rows).await {
            Ok(true) => Ok(SessionRecord::Read),
            Ok(false) => Ok(SessionRecord::Gone),
            Err(mixdog_core_api::CoreError::StoreDamaged { .. }) => Ok(SessionRecord::Damaged),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn materialize(&self, session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String> {
        // `materializeSession` of a session that does not exist throws `session <id> is not available`
        // (`session-loads.mjs:118`), the text a send's tool result carries.
        self.directory.report_runtime(&ThreadId::from(session_id)).await.map(Some).map_err(|error| match error {
            mixdog_core_api::CoreError::ThreadNotFound { .. } => format!("session {session_id} is not available"),
            other => format!("{other:?}"),
        })
    }

    async fn queued_submission_ids(&self, session_id: &str) -> Vec<String> {
        self.queue.queued_submission_ids(session_id).await
    }

    async fn notify_completion(&self, session_id: &str, text: &str, meta: &Value) -> bool {
        self.completions.notify(session_id, text, meta)
    }

    async fn turn_artifacts(&self, session_id: &str, run_id: &str) -> Result<TurnArtifacts, String> {
        let found = turn_files(&self.directory, self.lane, &self.data_dir, &self.scopes, session_id, run_id).await?;
        Ok(TurnArtifacts {
            files: found.get("files").and_then(Value::as_array).cloned().unwrap_or_default(),
            omitted: found.get("omitted").and_then(Value::as_f64).unwrap_or(0.0),
        })
    }
}

/// Whether a task session's report waits for work it left in the background: a shell job its model awaits, or a tool call. The
/// report lease outlives the run until the completion leaves the queue: the turn it wakes is about to start. The lease a job's
/// survivors carry (`has_survivors`) is no wait for the job's result, which was reported when the command exited.
fn holds_report(held: &Holding) -> bool {
    match held.work.kind {
        WorkKind::ShellJob => held.work.awaited && (held.reporting || !held.work.has_survivors),
        WorkKind::AgentTask => held.work.task_id.starts_with(JobKind::ToolCall.id_prefix()),
    }
}

/// [`AgentRegistry`] over this daemon's agent state.
pub struct DaemonReportAgents {
    pub directory: Arc<SessionDirectory>,
    pub queue: Arc<PendingQueue>,
    pub board: JobBoard,
    pub pool: Arc<AgentPool>,
    pub workers: Arc<Workers>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[async_trait]
impl AgentRegistry for DaemonReportAgents {
    async fn owed_results(&self, session_id: &str) -> Vec<Owed> {
        self.queue.owed_results(session_id).await
    }

    fn in_flight(&self) -> InFlight {
        let (working, agent_working) = self.directory.in_flight();
        InFlight { working: working.into_iter().map(|id| id.as_str().to_owned()).collect(), agent_working: agent_working.into_iter().collect() }
    }

    fn agent_task_owners(&self) -> HashSet<String> {
        self.board.running_owners()
    }

    fn agent_tasks(&self) -> Vec<AgentTask> {
        self.board
            .list_jobs(&Scope::default())
            .into_iter()
            .map(|job| AgentTask { task_id: job.task_id, session_id: job.meta.session_id.filter(|id| !id.is_empty()), running: job.status == "running" })
            .collect()
    }

    fn shell_holds(&self, session_id: &str) -> HashSet<String> {
        let Some(provenance) = self.directory.provenance() else { return HashSet::new() };
        provenance.holding(session_id).into_iter().filter(holds_report).map(|held| held.work.task_id).collect()
    }

    fn launched_by(&self, task_id: &str) -> Option<Option<String>> {
        self.directory.provenance()?.get(task_id).map(|work| work.parent_task_id)
    }

    async fn stored_workers(&self, _running: &HashSet<String>) -> Vec<Value> {
        self.pool.list().await.unwrap_or_default()
    }

    async fn settle_restart_failures(&self) -> Result<(), String> {
        let stamp = mixdog_agent::agent_tool::stamp::iso_from_ms((self.now_ms)());
        mixdog_core_session::session::agent_registry::restart::notify_restart_failures(&self.workers, &*self.directory, &self.board, &stamp)
            .await
            .map(|_| ())
            .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::work_provenance::{LaunchProvenance, WorkState};

    use super::*;

    struct Still;

    impl mixdog_agent::env::Clock for Still {
        fn now_ms(&self) -> i64 {
            1
        }
    }

    fn held(kind: WorkKind, task_id: &str, has_survivors: bool) -> Holding {
        let work = LaunchProvenance {
            task_id: task_id.to_owned(),
            kind,
            origin_thread: "worker".to_owned(),
            turn_id: Some("turn-1".to_owned()),
            tool_call_id: None,
            parent_task_id: None,
            operation: None,
            label: None,
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors,
            awaited: false,
            host_pid: 0,
            runtime_id: "test-rt".to_owned(),
            state: WorkState::Running,
            admitted_at_ms: 1,
            settled_at_ms: None,
            completion_qid: None,
        };
        Holding { work, running: true, reporting: false }
    }

    /// A worker's report waits for a generation it left running as for a shell job it awaits, never for a server; its agent jobs
    /// are counted by the agents' own table.
    #[test]
    fn a_report_waits_for_awaited_shells_and_tool_calls() {
        let calls = JobBoard::of_tool_calls(Arc::new(Still), None);
        let agents = JobBoard::new(Arc::new(Still), None, None);
        assert!(holds_report(&held(WorkKind::AgentTask, &calls.new_task_id(), false)));
        assert!(!holds_report(&held(WorkKind::AgentTask, &agents.new_task_id(), false)));
        let shell = |awaited, has_survivors, reporting| {
            let mut held = held(WorkKind::ShellJob, "task-c1", has_survivors);
            held.work.awaited = awaited;
            Holding { reporting, ..held }
        };
        assert!(holds_report(&shell(true, false, false)));
        assert!(!holds_report(&shell(true, true, false)), "only its survivors are left");
        assert!(!holds_report(&shell(false, false, false)), "a server left running");
        assert!(holds_report(&shell(true, true, true)), "its end is about to wake a turn");
        assert!(!holds_report(&shell(false, false, true)), "the end of a command nobody awaits");
    }
}
