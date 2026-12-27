//! The agent tool's worker sessions (`Workers`): a worker's record as the job views read it
//! (`mgr.getSession`, `job-lookup.mjs`, `agent-list.mjs`), its live progress from the session
//! cell, and the tag-bound sessions (`agentSessionEntries`) from the registry.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::agent_tool::flow::seams::shown_route;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::views::Stamp;
use mixdog_agent::agent_tool::views::WorkerFacts;
use mixdog_agent::agent_tool::views::WorkerLive;
use mixdog_agent::agent_tool::views::Workers;
use mixdog_core_api::ids::ThreadId;
use serde_json::Value;

use super::AgentRegistry;
use super::Row;
use super::rows::truthy;
use super::status_rows::text;
use crate::session::Clock;
use crate::session::SessionDirectory;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_core_run::run_host::progress::WaitedJobs;

/// The header members [`facts_of`] and [`worker_result_text`] read.
const FACT_FIELDS: [&str; 18] = [
    "agent",
    "tag",
    "provider",
    "model",
    "pendingRoute",
    "presetName",
    "effort",
    "fast",
    "autoEffort",
    "effortAuto",
    "status",
    "closed",
    "stage",
    "createdAt",
    "updatedAt",
    "lastUsedAt",
    "clientHostPid",
    "lastHandoff",
];

/// `workerResultText`'s placeholder.
const NO_OUTPUT: &str = "(worker session has no assistant output yet)";

pub struct AgentWorkers {
    directory: Arc<SessionDirectory>,
    threads: Arc<dyn ThreadState>,
    registry: Arc<AgentRegistry>,
    jobs: Arc<dyn WaitedJobs>,
    clock: Arc<dyn Clock>,
}

impl AgentWorkers {
    pub fn new(
        directory: Arc<SessionDirectory>,
        threads: Arc<dyn ThreadState>,
        registry: Arc<AgentRegistry>,
        jobs: Arc<dyn WaitedJobs>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self { directory, threads, registry, jobs, clock }
    }

    /// `descriptor.parked === true && status === 'idle' && !owner` (`agentDescriptor`, `agent-tree.mjs`): the idle
    /// release parked the agent, it is still idle and no runtime of it is loaded.
    fn parked(&self, id: &str, session: &Row) -> bool {
        self.registry.is_parked(id)
            && session.get("closed") != Some(&Value::Bool(true))
            && text(session, "status").is_none_or(|status| status == "idle")
            && self.directory.handle(&ThreadId::from(id)).is_none()
    }

    /// The record as the views read it; a parked agent's stage is `parked`.
    fn facts(&self, id: &str, session: &Row, result_text: String) -> WorkerFacts {
        let turn = self.directory.handle(&ThreadId::from(id)).and_then(|handle| handle.cell.running_pick());
        let mut facts = facts_of(id, session, turn.as_ref().map(Option::as_ref), self.awaiting_user(id), result_text);
        if self.parked(id, session) {
            facts.stage = Some("parked".to_owned());
        }
        facts
    }

    /// The members of a worker's record the views read ([`FACT_FIELDS`]). A worker's status and result are asked for
    /// on every status pass and wait, long after it finished: only these members are read of a stored session, not its
    /// whole header. A session with no listed record (unconverted, row-only, unknown) goes the opening way, whole.
    async fn record(&self, thread: &ThreadId) -> Option<Row> {
        match self.directory.listed_fields(thread, &FACT_FIELDS).await {
            Some(record) => Some(record),
            None => self.threads.header(thread).await.ok(),
        }
    }

    /// Whether the worker's turn waits on a user approval (`runtime.awaitingUser`).
    fn awaiting_user(&self, id: &str) -> bool {
        self.directory.handle(&ThreadId::from(id)).is_some_and(|handle| !handle.cell.approvals.load().is_empty())
    }
}

/// A clock of the record, as stored: epoch milliseconds stay a number, text stays text.
fn stamp(session: &Row, key: &str) -> Option<Stamp> {
    match session.get(key)? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)).map(Stamp::Ms),
        Value::String(s) => Some(Stamp::Text(s.clone())),
        _ => None,
    }
}

/// An assistant message with content: what `workerResultText` takes as the result.
fn is_result(message: &Value) -> bool {
    let content = message.get("content");
    message.get("role").and_then(Value::as_str) == Some("assistant")
        && match content {
            Some(Value::String(text)) => !mixdog_js::js_trim(text).is_empty(),
            other => truthy(other),
        }
}

/// The last turn's result the record keeps, when it has text.
fn kept_result(session: &Row) -> Option<&str> {
    session.get("lastHandoff").and_then(Value::as_str).filter(|handoff| !mixdog_js::js_trim(handoff).is_empty())
}

/// `workerResultText`: the last turn's result the record keeps, else the last non-empty
/// assistant message, else a placeholder.
fn worker_result_text(session: &Row, messages: &[Value]) -> String {
    if let Some(handoff) = kept_result(session) {
        return handoff.to_owned();
    }
    match messages.iter().rev().find(|m| is_result(m)) {
        Some(message) => match &message["content"] {
            Value::String(text) => text.clone(),
            other => mixdog_js::json_stringify(other),
        },
        None => NO_OUTPUT.to_owned(),
    }
}

/// What the views read of a session record; its route is the one it shows ([`shown_route`]), `turn` its running turn's
/// admitted pick.
fn facts_of(id: &str, session: &Row, turn: Option<Option<&Value>>, awaiting_user: bool, result_text: String) -> WorkerFacts {
    let route = shown_route(session, turn);
    WorkerFacts {
        id: id.to_owned(),
        agent: text(session, "agent"),
        tag: text(session, "tag"),
        provider: text(&route, "provider"),
        model: text(&route, "model"),
        preset: text(session, "presetName"),
        effort: text(&route, "effort"),
        fast: route.get("fast") == Some(&Value::Bool(true)),
        effort_auto: mixdog_ai::effort::EffortAuto::read_explicit(session),
        status: text(session, "status"),
        closed: session.get("closed") == Some(&Value::Bool(true)),
        stage: text(session, "stage"),
        awaiting_user,
        created_at: stamp(session, "createdAt"),
        updated_at: stamp(session, "updatedAt"),
        last_used_at: stamp(session, "lastUsedAt"),
        client_host_pid: session.get("clientHostPid").and_then(Value::as_u64).filter(|pid| *pid > 0),
        result_text,
    }
}

#[async_trait]
impl Workers for AgentWorkers {
    /// `mgr.getSession(id)`: the stored session (opened when not loaded) and its conversation.
    async fn session(&self, session_id: &str) -> Option<WorkerFacts> {
        let thread = ThreadId::from(session_id);
        let header = self.record(&thread).await?;
        // Without a kept result it is the newest assistant message: only the context's tail that holds it is read.
        let messages = match kept_result(&header) {
            Some(_) => Vec::new(),
            None => self.directory.model_context(&thread).read_tail_until(is_result).await.unwrap_or_default(),
        };
        let result = worker_result_text(&header, &messages);
        Some(self.facts(session_id, &header, result))
    }

    async fn session_status(&self, session_id: &str) -> Option<WorkerFacts> {
        let header = self.record(&ThreadId::from(session_id)).await?;
        Some(self.facts(session_id, &header, NO_OUTPUT.to_owned()))
    }

    /// `mgr.getSessionRuntime(id)`: a session with no runtime answers its own stage, which for a parked agent is
    /// `parked`.
    fn live(&self, session_id: &str) -> WorkerLive {
        let mut live = self.directory.worker_live(&ThreadId::from(session_id), self.clock.now_ms(), &*self.jobs);
        if live.runtime_stage.is_none() && self.registry.is_parked(session_id) && self.directory.handle(&ThreadId::from(session_id)).is_none() {
            live.runtime_stage = Some("parked".to_owned());
        }
        live
    }

    async fn left_commands(&self, session_ids: &[String]) -> Vec<Vec<String>> {
        let busy = |id: &String| self.directory.handle(&ThreadId::from(id.as_str())).is_some_and(|handle| handle.cell.run.load().is_some());
        let idle: Vec<String> = session_ids.iter().filter(|id| !busy(id)).cloned().collect();
        let found: std::collections::HashMap<String, Vec<String>> = idle.iter().cloned().zip(self.jobs.commands_of(&idle).await).collect();
        session_ids.iter().map(|id| found.get(id).cloned().unwrap_or_default()).collect()
    }

    /// `agentSessionEntries`: index rows and live sessions as the registry holds them; the list
    /// never reads a worker's result.
    async fn entries(&self, scan_sessions: bool, scope: &Scope) -> Vec<(String, WorkerFacts)> {
        self.registry
            .session_entries(scan_sessions, scope)
            .await
            .into_iter()
            .map(|(tag, session)| {
                let id = mixdog_js::js_trim(session.get("id").and_then(Value::as_str).unwrap_or_default()).to_owned();
                let facts = self.facts(&id, &session, NO_OUTPUT.to_owned());
                (tag, facts)
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn row(value: Value) -> Row {
        value.as_object().cloned().unwrap()
    }

    /// `workerResultText` and the record fields `job-lookup.mjs` / `agent-list.mjs` read.
    #[test]
    fn a_workers_record_reads_as_the_job_views_read_it() {
        let session = row(json!({
            "agent": "reviewer", "tag": "rev", "provider": "openai", "model": "gpt-a", "presetName": "p",
            "effort": "", "fast": true, "effortAuto": false, "status": "running", "createdAt": 1000,
            "updatedAt": "2026-01-01T00:00:00.000Z", "clientHostPid": 0, "lastHandoff": "handed",
        }));
        let messages = [
            json!({ "role": "assistant", "content": [{ "type": "text", "text": "parts" }] }),
            json!({ "role": "assistant", "content": "   " }),
            json!({ "role": "user", "content": "q" }),
        ];
        assert_eq!(worker_result_text(&session, &messages), "handed");
        assert_eq!(worker_result_text(&row(json!({ "lastHandoff": " " })), &messages), "[{\"type\":\"text\",\"text\":\"parts\"}]");
        assert_eq!(worker_result_text(&row(json!({ "lastHandoff": " " })), &[]), NO_OUTPUT);
        let facts = facts_of("sess_w", &session, None, true, "r".into());
        assert_eq!(
            (facts.preset.as_deref(), facts.effort.as_deref(), facts.fast, facts.effort_auto),
            (Some("p"), None, true, Some(mixdog_ai::effort::EffortAuto::Manual))
        );
        assert_eq!((facts.created_at.as_ref().and_then(Stamp::shown).as_deref(), facts.client_host_pid, facts.closed), (Some("1000"), None, false));
        assert_eq!((facts.status.as_deref(), facts.awaiting_user), (Some("running"), true));
    }
}
