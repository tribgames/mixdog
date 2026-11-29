//! The agent tool's request dispatch: a spawn on a live tag reuses it, and a spawn on a reaped tag resumes it, only when the request fits.
#![allow(clippy::disallowed_methods)]

use std::collections::HashSet;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_agent::agent_tool::AgentDeps;
use mixdog_agent::agent_tool::AgentRuntime;
use mixdog_agent::agent_tool::error_text::PlainErrorText;
use mixdog_agent::agent_tool::host::*;
use mixdog_agent::agent_tool::model_select::ListOptions as ModelListOptions;
use mixdog_agent::agent_tool::model_select::ModelCatalog;
use mixdog_agent::agent_tool::model_select::ModelRow;
use mixdog_agent::agent_tool::resume::resolve_prompt;
use mixdog_agent::agent_tool::scope::Caller;
use mixdog_agent::agent_tool::scope::Owner;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::agent_tool::scope::SessionFacts;
use mixdog_agent::agent_tool::scope::TagRecord;
use mixdog_agent::agent_tool::scope::resolve_path;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::JobRow;
use mixdog_tools::orch::agent::TaskResult;
use mixdog_tools::orch::agent::TaskView;
use mixdog_tools::orch::agent::WorkerRow;
use mixdog_tools::orch::agent::render;
use serde_json::Value;
use serde_json::json;

fn s(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn owner_of(v: &Value) -> Owner {
    Owner { parent_session_id: s(v, "parentSessionId"), owner_session_id: s(v, "ownerSessionId"), client_host_pid: None }
}

fn record(v: &Value) -> TagRecord {
    TagRecord {
        tag: s(v, "tag"),
        session_id: s(v, "sessionId"),
        agent: s(v, "agent"),
        cwd: s(v, "cwd"),
        owner: owner_of(v),
        status: s(v, "status"),
        stage: s(v, "stage"),
        failure_reason: s(v, "failureReason"),
        at_ms: 0.0,
    }
}

fn scope_json(scope: &Scope) -> Value {
    json!({ "s": scope.caller_session_id, "p": scope.host_pid })
}

/// One scenario's world: what the fakes answer from and the log they write.
#[derive(Default)]
pub(crate) struct World {
    pub(crate) json: Value,
    pub(crate) trace: Mutex<Vec<Value>>,
    /// Insertion-ordered `tag -> session id`.
    tags: Mutex<Vec<(String, String)>>,
    tag_agents: Mutex<HashSet<String>>,
    prepare: Mutex<VecDeque<Value>>,
    jobs: Mutex<u32>,
    cancelled: Mutex<HashSet<String>>,
    /// The sessions hidden: the world's, then the ones the run hid.
    hidden: Mutex<HashSet<String>>,
}

impl World {
    fn log(&self, entry: Value) {
        self.trace.lock().unwrap().push(entry);
    }

    fn list(&self, key: &str) -> Vec<Value> {
        self.json.get(key).and_then(Value::as_array).cloned().unwrap_or_default()
    }

    fn names(&self, key: &str, id: &str) -> bool {
        self.list(key).iter().any(|v| v.as_str() == Some(id))
    }

    fn live(&self, id: &str) -> Option<SessionFacts> {
        let v = self.json.get("live")?.get(id)?;
        Some(SessionFacts { id: s(v, "id"), agent: s(v, "agent"), cwd: s(v, "cwd"), owner: owner_of(v) })
    }
}

pub(crate) struct Fakes(pub(crate) Arc<World>);

#[async_trait]
impl Registry for Fakes {
    async fn resolve_tombstone_owners(&self) {
        self.0.log(json!(["resolveTombstoneOwners"]));
    }
    async fn refresh_tags_from_sessions(&self, scan: bool, scope: &Scope) -> Result<(), String> {
        self.0.log(json!(["refreshTags", scan, scope_json(scope)]));
        Ok(())
    }
    async fn resolve_tag(&self, tag: &str, scope: &Scope, options: ResolveOptions) -> Result<Option<String>, String> {
        self.0.log(json!(["resolveTag", tag, scope_json(scope), { "scan": options.scan_sessions, "traces": options.exclude_terminal_traces }]));
        let named = |key: &str| self.0.list(key).iter().any(|t| t.as_str() == Some(tag));
        if named("ambiguous") {
            return Err(format!("agent: tag \"{tag}\" is ambiguous across terminals"));
        }
        if named("unresolvable") {
            return Ok(None);
        }
        if let Some((_, id)) = self.0.tags.lock().unwrap().iter().find(|(t, _)| t == tag) {
            return Ok(Some(id.clone()));
        }
        Ok(self.0.live(tag).map(|_| tag.to_owned()))
    }
    async fn live_session(&self, id: &str) -> Option<SessionFacts> {
        self.0.live(id)
    }
    fn tag_session(&self, tag: &str) -> Option<String> {
        self.0.tags.lock().unwrap().iter().find(|(t, _)| t == tag).map(|(_, id)| id.clone())
    }
    fn has_tag_agent(&self, tag: &str) -> bool {
        self.0.tag_agents.lock().unwrap().contains(tag)
    }
    async fn tag_for_session(&self, session_id: &str) -> Option<String> {
        self.0.tags.lock().unwrap().iter().find(|(_, id)| id == session_id).map(|(t, _)| t.clone())
    }
    fn unbind_tag(&self, tag: &str) {
        self.0.log(json!(["unbindTag", tag]));
        self.0.tags.lock().unwrap().retain(|(t, _)| t != tag);
        self.0.tag_agents.lock().unwrap().remove(tag);
    }
    async fn bind_tag(&self, tag: &str, session: &SessionFacts, _turn_started_at: &str) {
        self.0.log(json!(["bindTag", tag, session.id]));
    }
    fn forget_terminal_session(&self, tag: Option<&str>, session_id: &str) {
        self.0.log(json!(["forgetTerminalSession", tag, session_id]));
    }
    fn remove_worker_row(&self, session_id: &str) {
        self.0.log(json!(["removeWorkerRow", session_id]));
    }
    /// This registry's writes are its store: what it released is there when the call returns.
    fn release_closed_at(
        &self,
        scope: &Scope,
        tag: Option<&str>,
        root: &str,
        descendants: &[String],
        at: Option<&std::collections::HashMap<String, Option<mixdog_agent::agent_tool::host::TurnMark>>>,
    ) -> mixdog_agent::agent_tool::host::Released {
        use mixdog_agent::agent_tool::host::{Release, ReleaseOutcome, Released};
        self.release_closed(scope, tag, root, descendants);
        let turn = |id: &str| at.and_then(|at| at.get(id)).cloned().flatten();
        let releases = std::iter::once(root.to_owned())
            .chain(descendants.iter().cloned())
            .map(|id| Release::answered(id.clone(), tag.filter(|_| id == root).map(str::to_owned), turn(&id), ReleaseOutcome::Stored))
            .collect();
        Released { releases, spared: Vec::new() }
    }
    fn mark_released(&self, session_ids: &[String]) {
        self.0.log(json!(["markReleased", session_ids]));
    }
    fn read_worker_rows(&self, scope: &Scope) -> Result<Vec<TagRecord>, String> {
        Ok(self.0.list("rows").iter().map(record).filter(|r| scope.owns(&r.owner)).collect())
    }
    fn bound_sessions(&self) -> Vec<String> {
        self.0.tags.lock().unwrap().iter().map(|(_, id)| id.clone()).collect()
    }
    fn read_all_tag_tombstones(&self) -> Vec<TagRecord> {
        self.0.list("tombstones").iter().chain(self.0.list("foreignTombstones").iter()).map(record).collect()
    }
    fn tag_tombstone_for_tag(&self, tag: &str, scope: &Scope) -> Option<TagRecord> {
        self.0.list("tombstones").iter().map(record).find(|r| r.tag == tag && scope.owns(&r.owner))
    }
    fn consume_tag_tombstone(&self, tombstone: &TagRecord) {
        self.0.log(json!(["consumeTagTombstone", tombstone.tag, tombstone.session_id]));
    }
    async fn last_tag_session(&self, tag: &str, scope: &Scope) -> Option<TagRecord> {
        let row = record(self.0.json.get("lastSessions")?.get(tag)?);
        scope.owns(&row.owner).then_some(row)
    }
    async fn resumable_tag_session(&self, tag: &str, session_id: &str, scope: &Scope) -> Result<Option<Resumable>, String> {
        self.0.log(json!(["resumableTagSession", tag, session_id, scope_json(scope)]));
        let Some(found) = self.0.json.get("resumable").and_then(|all| all.get(format!("{tag}|{session_id}"))).filter(|found| !found.is_null()) else {
            return Ok(None);
        };
        // `{ "unreadable": "<why>" }`: the session's record could not be read.
        if let Some(why) = found.get("unreadable").and_then(Value::as_str) {
            return Err(why.to_owned());
        }
        let session = found.get("session").filter(|v| !v.is_null()).map(|v| SessionFacts {
            id: s(v, "id"),
            agent: s(v, "agent"),
            cwd: s(v, "cwd"),
            owner: Owner { parent_session_id: "lead1".into(), ..Owner::default() },
        });
        Ok(Some(Resumable { session, missing_cwd: found.get("missingCwd").and_then(Value::as_str).map(str::to_owned) }))
    }
}

#[async_trait]
impl SendFlow for Fakes {
    async fn prepare_send(&self, args: &Value, scope: &Scope) -> Result<Prepared, String> {
        let step =
            self.0.prepare.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "ok": { "sessionId": "sess_default", "agent": "worker", "cwd": "/work" } }));
        self.0.log(json!(["prepareSend", args, scope_json(scope)]));
        if let Some(message) = step.get("err").and_then(Value::as_str) {
            return Err(message.to_owned());
        }
        let ok = &step["ok"];
        let id = s(ok, "sessionId");
        Ok(Prepared {
            args: args.clone(),
            session: SessionFacts { id: id.clone(), agent: s(ok, "agent"), cwd: s(ok, "cwd"), owner: Owner::default() },
            session_id: id,
            prompt: None,
            route: None,
        })
    }
    async fn adopt_caller(&self, prepared: &Prepared, _notify: &Caller) -> Result<(), String> {
        self.0.log(json!(["adoptCaller", prepared.session_id]));
        Ok(())
    }
    async fn dispatch_to_existing_session(&self, prepared: &Prepared, _notify: &Caller, options: DispatchOptions) -> Result<AgentReply, String> {
        self.0.log(json!([
            "dispatch",
            { "args": prepared.args, "sessionId": prepared.session_id, "prompt": prepared.prompt, "route": prepared.route },
            { "reused": options.reused, "resumed": options.resumed },
        ]));
        Ok(AgentReply::Text(format!("dispatched {}", prepared.session_id)))
    }
}

#[async_trait]
impl SpawnFlow for Fakes {
    async fn start_deferred_spawn_job(&self, args: &Value, caller_cwd: &str, _caller: &Caller, _notify: &Caller, options: SpawnOptions) -> Result<Job, String> {
        let n = {
            let mut jobs = self.0.jobs.lock().unwrap();
            *jobs += 1;
            *jobs
        };
        self.0.log(json!(["startSpawn", args, caller_cwd, { "respawned": options.respawned }]));
        let id = format!("job-{n}");
        Ok(Job {
            task_id: Some(id.clone()),
            session_id: None,
            view: TaskView { task_id: id, status: Some("running".into()), kind: Some("spawn".into()), respawned: options.respawned, ..TaskView::default() },
        })
    }
}

#[async_trait]
impl TerminalTrace for Fakes {
    async fn has_terminal_trace(&self, tag: &str, _scope: &Scope) -> Result<bool, String> {
        Ok(self.0.list("traces").iter().any(|t| t.as_str() == Some(tag)))
    }
    async fn reap_terminal_trace_for_tag(&self, tag: &str, _scope: &Scope) {
        self.0.log(json!(["reapTrace", tag]));
    }
}

#[async_trait]
impl Sessions for Fakes {
    async fn rehydrate_agent_sessions(&self) -> bool {
        self.0.log(json!(["rehydrate"]));
        true
    }
    async fn read_session_handoff(&self, _session_id: &str) -> Option<String> {
        self.0.json.get("handoff").and_then(Value::as_str).map(str::to_owned)
    }
    async fn close_session(&self, session_id: &str, reason: &str, options: CloseOptions) -> bool {
        let mut opts = json!({ "tombstone": options.tombstone });
        if options.owner_close {
            opts["ownerClose"] = json!(true);
        }
        self.0.log(json!(["closeSession", session_id, reason, opts]));
        self.0.json.get("closeOk") == Some(&Value::Bool(true))
    }
    async fn try_close_session(&self, session_id: &str, reason: &str, options: CloseOptions) -> Result<bool, String> {
        if self.0.names("closeFails", session_id) {
            return Err(format!("agent session {session_id} could not be durably closed"));
        }
        Ok(self.close_session(session_id, reason, options).await)
    }
    // The recorder runs no turn: it has none to close.
    async fn close_turn(&self, session_id: &str, turn_id: &str, reason: &str) -> bool {
        self.0.log(json!(["closeTurn", session_id, turn_id, reason]));
        false
    }
    async fn descendant_session_ids(&self, session_id: &str) -> Result<Vec<String>, String> {
        Ok(self
            .0
            .json
            .get("descendants")
            .and_then(|d| d.get(session_id))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default())
    }
    fn clear_statusline_route(&self, _session_id: &str) {}
    // The recorder's manager answers these from the world and logs none of them; the hidden set is the daemon's own.
    async fn hide_sessions(&self, hides: &[mixdog_agent::agent_tool::host::Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
        self.0.hidden.lock().unwrap().extend(hides.iter().map(|hide| hide.session_id.clone()));
        Vec::new()
    }
    async fn reveal_session(&self, session_id: &str) {
        self.0.hidden.lock().unwrap().remove(session_id);
    }
    async fn is_hidden(&self, session_id: &str) -> bool {
        self.0.hidden.lock().unwrap().contains(session_id)
    }
    async fn session_gone(&self, session_id: &str) -> bool {
        self.0.names("gone", session_id)
    }
    fn turn_in_flight(&self, session_id: &str) -> bool {
        self.0.names("inFlight", session_id)
    }
    async fn open_sessions(&self) -> Vec<OpenSession> {
        self.0
            .list("sessions")
            .iter()
            .map(|v| OpenSession { id: s(v, "id"), tag: s(v, "agentTag"), agent: s(v, "agent"), owner: owner_of(v), status: s(v, "status") })
            .collect()
    }
}

fn task_facts(v: &Value) -> TaskFacts {
    TaskFacts {
        task_id: s(v, "task_id"),
        session_id: v.get("sessionId").and_then(Value::as_str).map(str::to_owned),
        tag: v.get("tag").and_then(Value::as_str).map(str::to_owned),
    }
}

impl Tasks for Fakes {
    fn list(&self, _scope: &Scope) -> Vec<TaskFacts> {
        self.0.list("tasks").iter().map(task_facts).collect()
    }
    fn get(&self, task_id: &str, _scope: &Scope) -> Option<TaskFacts> {
        self.0.list("tasks").iter().map(task_facts).find(|t| t.task_id == task_id)
    }
    fn cancel(&self, task_id: &str, _reason: &str) {
        if self.get(task_id, &Scope::default()).is_some() && self.0.cancelled.lock().unwrap().insert(task_id.to_owned()) {
            self.0.log(json!(["cancelTask", task_id]));
        }
    }
    fn cancel_owned(&self, _session_id: &str, _reason: &str) {}
    fn cleanup(&self, _scope: &Scope, _force: bool) -> Cleaned {
        Cleaned { removed: 0 }
    }
    // The recorder's table is the real one and every job of a world is running until it is cancelled: the newest job
    // of the session or the tag decides, and none left reads as delivered.
    fn result_delivered(&self, session_id: &str, tag: &str, _owner: &str, _scope: &Scope) -> bool {
        let newest = self.0.list("tasks").iter().map(task_facts).rfind(|t| t.session_id.as_deref() == Some(session_id) || t.tag.as_deref() == Some(tag));
        newest.is_none_or(|task| self.0.cancelled.lock().unwrap().contains(&task.task_id))
    }
}

fn view_of(v: &Value) -> TaskView {
    TaskView {
        task_id: s(v, "task_id"),
        status: v.get("status").and_then(Value::as_str).map(str::to_owned),
        kind: v.get("type").and_then(Value::as_str).map(str::to_owned),
        tag: v.get("tag").and_then(Value::as_str).map(str::to_owned),
        session_id: v.get("sessionId").and_then(Value::as_str).map(str::to_owned),
        result: v.get("result").and_then(Value::as_str).map(|r| TaskResult::Content(r.to_owned())),
        ..TaskView::default()
    }
}

#[async_trait]
impl Views for Fakes {
    async fn get_job_or_worker(&self, _args: &Value, _scope: &Scope, _include_result: bool) -> Result<Job, String> {
        let job = self.0.json.get("job").ok_or("no job in the world")?;
        Ok(Job {
            task_id: job.get("taskId").and_then(Value::as_str).map(str::to_owned),
            session_id: job.get("sessionId").and_then(Value::as_str).map(str::to_owned),
            view: view_of(&job["view"]),
        })
    }
    async fn list(&self, _scope: &Scope, _options: ListOptions) -> Result<Vec<WorkerRow>, String> {
        Ok(self
            .0
            .list("workers")
            .iter()
            .map(|w| WorkerRow {
                tag: s(w, "tag"),
                status: w.get("status").and_then(Value::as_str).map(str::to_owned),
                stage: w.get("stage").and_then(Value::as_str).map(str::to_owned),
                active: w.get("active") == Some(&Value::Bool(true)),
                ..WorkerRow::default()
            })
            .collect())
    }
    async fn list_jobs(&self, _scope: &Scope) -> Vec<JobRow> {
        self.0
            .list("jobs")
            .iter()
            .map(|j| JobRow {
                task_id: s(j, "task_id"),
                kind: s(j, "type"),
                status: s(j, "status"),
                tag: j.get("tag").and_then(Value::as_str).map(str::to_owned),
                finished: j.get("finished") == Some(&Value::Bool(true)),
                ..JobRow::default()
            })
            .collect()
    }
}

#[async_trait]
impl ModelCatalog for Fakes {
    async fn list(&self, options: ModelListOptions) -> Result<Vec<ModelRow>, String> {
        self.0.log(json!(["listModels", { "quick": options.quick, "force": options.force, "provider": options.provider }]));
        Ok(self
            .0
            .list("catalog")
            .iter()
            .map(|r| ModelRow {
                provider: s(r, "provider"),
                id: s(r, "id"),
                display: s(r, "display"),
                catalog_complete: r.get("catalogComplete") == Some(&Value::Bool(true)),
                row: r.clone(),
            })
            .collect())
    }
}

#[async_trait]
impl Environment for Fakes {
    async fn is_directory(&self, _path: &str) -> bool {
        false
    }
    async fn read_text(&self, path: &str) -> Result<String, String> {
        self.0.json.get("files").and_then(|files| files.get(path)).and_then(Value::as_str).map(str::to_owned).ok_or_else(|| format!("no file {path}"))
    }
    fn current_dir(&self) -> String {
        "/work".into()
    }
    fn now_iso(&self) -> String {
        String::new()
    }
}

pub(crate) struct Caller1;
impl CallerScopes for Caller1 {
    fn scope_of(&self, _thread: &mixdog_protocol::ThreadId) -> Scope {
        Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }
    }
}

fn runtime(world: &Arc<World>) -> AgentRuntime {
    runtime_with(world, Arc::new(Fakes(Arc::clone(world))))
}

/// The agent tool over `world`, its jobs on `tasks`.
pub(crate) fn runtime_with(world: &Arc<World>, tasks: Arc<dyn Tasks>) -> AgentRuntime {
    let fakes = Arc::new(Fakes(Arc::clone(world)));
    AgentRuntime::new(AgentDeps {
        registry: fakes.clone(),
        send_flow: fakes.clone(),
        spawn_flow: fakes.clone(),
        terminal_trace: fakes.clone(),
        sessions: fakes.clone(),
        tasks,
        views: fakes.clone(),
        env: fakes.clone(),
        catalog: world.json.get("catalog").map(|_| fakes.clone() as Arc<dyn ModelCatalog>),
        default_cwd: "/work".into(),
        scopes: Arc::new(Caller1),
        errors: Arc::new(PlainErrorText),
    })
}

/// A world over `json`, its `tags` bound in order; the tags of `json.tagAgents` name an agent.
pub(crate) fn world_with(json: Value, tags: &[(&str, &str)]) -> Arc<World> {
    let tag_agents = json.get("tagAgents").and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
    let tags = tags.iter().map(|(t, id)| ((*t).to_owned(), (*id).to_owned())).collect();
    Arc::new(World { json, tags: Mutex::new(tags), tag_agents: Mutex::new(tag_agents), ..World::default() })
}

async fn spawn_on(world: &Arc<World>, args: Value) -> (String, Vec<Value>) {
    let caller = Caller { scope: Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };
    let reply = runtime(world).handle(&args, &caller).await;
    (render(&reply, ""), world.trace.lock().unwrap().clone())
}

fn names(trace: &[Value], op: &str) -> bool {
    trace.iter().any(|entry| entry[0] == op)
}

/// A spawn reuses an existing session only if the request fits it (same agent, same cwd where given): the live path
/// and the resume path ask the same question (`TagResume::request_fits`). A decided departure from Node, whose live
/// path never asked.
#[tokio::test]
async fn a_spawn_on_a_live_tag_reuses_it_only_when_the_request_fits() {
    let live = json!({ "live": { "s1": { "id": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } } });
    for args in [json!({ "prompt": "again", "tag": "w1" }), json!({ "prompt": "again", "tag": "w1", "agent": "worker", "cwd": "/work" })] {
        let world = world_with(live.clone(), &[("w1", "s1")]);
        let (answer, trace) = spawn_on(&world, args).await;
        assert_eq!(answer, "dispatched sess_default");
        assert!(names(&trace, "dispatch") && !names(&trace, "startSpawn"));
    }
    for args in [json!({ "prompt": "again", "tag": "w1", "cwd": "/elsewhere" }), json!({ "prompt": "again", "tag": "w1", "agent": "reviewer" })] {
        let world = world_with(live.clone(), &[("w1", "s1")]);
        let (answer, trace) = spawn_on(&world, args).await;
        assert!(answer.starts_with("Error: agent spawn: tag \"w1\" is in use by agent \"worker\" in \"/work\""), "{answer}");
        assert!(!names(&trace, "dispatch") && !names(&trace, "startSpawn"), "nothing is reused or started");
    }
}

/// A tag whose last turn ended in `AgentError::CompactFailed` is not continued: a same-tag spawn closes the old
/// session and starts a fresh one with the full brief (`respawned: true`), and a send treats it as closed.
#[tokio::test]
async fn a_spawn_on_a_tag_whose_last_turn_failed_compaction_closes_it_and_starts_fresh() {
    let broken = json!({
        "closeOk": true,
        "live": { "s1": { "id": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
        "rows": [{ "tag": "w1", "sessionId": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1", "status": "error", "failureReason": "compact-failed" }],
    });
    let world = world_with(broken.clone(), &[("w1", "s1")]);
    let (answer, trace) = spawn_on(&world, json!({ "prompt": "full brief for fresh worker", "tag": "w1" })).await;
    assert!(answer.contains("respawned: true"), "{answer}");
    assert!(trace.iter().any(|entry| entry[0] == "closeSession" && entry[1] == "s1"), "old session closed: {trace:?}");
    let spawned = trace.iter().find(|entry| entry[0] == "startSpawn").unwrap_or_else(|| panic!("fresh spawn started: {answer} {trace:?}"));
    assert_eq!(spawned[1]["prompt"], "full brief for fresh worker");
    assert_eq!(spawned[1]["agent"], "worker");
    assert_eq!(spawned[1]["cwd"], "/work");
    assert_eq!(spawned[3]["respawned"], true);
    assert!(!names(&trace, "dispatch"), "old session must not be reused: {trace:?}");

    // A send by sessionId is answered as closed; a send by tag closes the old session and respawns without resuming it.
    let prepared_s1 = json!({ "ok": { "sessionId": "s1", "agent": "worker", "cwd": "/work" } });
    let by_id = Arc::new(World { json: broken.clone(), prepare: Mutex::new(VecDeque::from([prepared_s1.clone()])), ..World::default() });
    let (answer, trace) = spawn_on(&by_id, json!({ "type": "send", "sessionId": "s1", "message": "continue" })).await;
    assert_eq!(answer, "Error: agent send: session \"s1\" is closed");
    assert!(!names(&trace, "dispatch") && !names(&trace, "startSpawn"), "{trace:?}");

    let by_tag = Arc::new(World {
        json: broken,
        tags: Mutex::new(vec![("w1".into(), "s1".into())]),
        prepare: Mutex::new(VecDeque::from([prepared_s1.clone(), prepared_s1])),
        ..World::default()
    });
    let (answer, trace) = spawn_on(&by_tag, json!({ "type": "send", "tag": "w1", "message": "fresh follow-up brief" })).await;
    assert!(answer.contains("respawned: true"), "{answer}");
    assert!(trace.iter().any(|entry| entry[0] == "closeSession" && entry[1] == "s1"), "old session closed: {trace:?}");
    assert!(!names(&trace, "resumableTagSession") && !names(&trace, "dispatch"), "old session neither resumed nor reused: {trace:?}");
    let spawned = trace.iter().find(|entry| entry[0] == "startSpawn").unwrap_or_else(|| panic!("send respawned: {answer} {trace:?}"));
    assert_eq!(spawned[1]["prompt"], "fresh follow-up brief");
    assert_eq!(spawned[3]["respawned"], true);
}

/// Control: a tag whose last turn failed with a provider error (not compaction failure) is still reused.
#[tokio::test]
async fn a_spawn_on_a_tag_whose_last_turn_failed_with_a_provider_error_still_reuses_it() {
    let provider_failed = json!({
        "closeOk": true,
        "live": { "s1": { "id": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
        "rows": [{ "tag": "w1", "sessionId": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1", "status": "error" }],
    });
    let world = world_with(provider_failed, &[("w1", "s1")]);
    let (answer, trace) = spawn_on(&world, json!({ "prompt": "try again", "tag": "w1" })).await;
    assert_eq!(answer, "dispatched sess_default");
    assert!(names(&trace, "dispatch") && !names(&trace, "startSpawn") && !names(&trace, "closeSession"), "{trace:?}");
}

#[tokio::test]
async fn a_spawn_on_a_reaped_tag_resumes_it_only_when_the_request_fits() {
    let reaped = json!({
        "lastSessions": { "w1": { "tag": "w1", "sessionId": "sx", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
        "resumable": { "w1|sx": { "session": { "id": "sx", "agent": "worker", "cwd": "/work" } } },
    });
    let world = world_with(reaped.clone(), &[]);
    let (_, trace) = spawn_on(&world, json!({ "prompt": "go", "tag": "w1", "cwd": "/work" })).await;
    assert!(names(&trace, "dispatch") && !names(&trace, "startSpawn"), "a fitting request resumes");
    for args in [json!({ "prompt": "go", "tag": "w1", "cwd": "/elsewhere" }), json!({ "prompt": "go", "tag": "w1", "agent": "reviewer" })] {
        let world = world_with(reaped.clone(), &[]);
        let (_, trace) = spawn_on(&world, args).await;
        assert!(names(&trace, "startSpawn") && !names(&trace, "dispatch"), "a request that does not fit starts fresh");
    }
}

/// A spawn on a reaped tag whose session's record cannot be read is answered with that failure: the session is not taken
/// as gone, so nothing is resumed and no fresh session starts under its tag.
#[tokio::test]
async fn a_spawn_on_a_reaped_tag_whose_record_cannot_be_read_starts_nothing() {
    let reaped = json!({
        "lastSessions": { "w1": { "tag": "w1", "sessionId": "sx", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
        "resumable": { "w1|sx": { "unreadable": "the header of session sx could not be read" } },
    });
    let world = world_with(reaped, &[]);
    let (answer, trace) = spawn_on(&world, json!({ "prompt": "go", "tag": "w1", "cwd": "/work" })).await;
    assert!(answer.contains("the header of session sx could not be read"), "{answer}");
    assert!(names(&trace, "resumableTagSession"), "the reaped session was asked for: {trace:?}");
    assert!(!names(&trace, "dispatch") && !names(&trace, "startSpawn"), "nothing is resumed or started: {trace:?}");
}

/// A send whose prompt is a file, to a tag whose session is gone, respawns the tag with the text it read: the spawn is
/// handed that prompt alone, so reading its prompt does not also find the file.
#[tokio::test]
async fn a_send_from_a_file_to_a_dead_tag_respawns_with_the_text_it_read() {
    let mut json = json!({
        "lastSessions": { "w1": { "tag": "w1", "sessionId": "sx", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
    });
    json["files"][resolve_path("/work", "brief.md").as_str()] = json!("the brief");
    let dead = json!({ "err": "agent send: tag \"w1\" not found" });
    let world = Arc::new(World { json, prepare: Mutex::new(VecDeque::from([dead.clone(), dead])), ..World::default() });
    let (answer, trace) = spawn_on(&world, json!({ "type": "send", "tag": "w1", "file": "brief.md" })).await;
    let spawned = trace.iter().find(|entry| entry[0] == "startSpawn").unwrap_or_else(|| panic!("the tag is respawned: {answer} {trace:?}"));
    assert_eq!(resolve_prompt(&spawned[1], "/work", &Fakes(Arc::clone(&world))).await, Ok("the brief".to_owned()), "{spawned}");
}

/// Closing an agent whose session was deleted cancels the jobs bound to it, as closing a live one does.
#[tokio::test]
async fn closing_an_agent_whose_session_is_gone_cancels_its_jobs() {
    let world = world_with(json!({ "gone": ["s1"], "tasks": [{ "task_id": "t1", "sessionId": "s1", "tag": "w1" }] }), &[("w1", "s1")]);
    let (answer, trace) = spawn_on(&world, json!({ "type": "close", "tag": "w1" })).await;
    assert!(trace.contains(&json!(["cancelTask", "t1"])), "{answer} {trace:?}");
}
