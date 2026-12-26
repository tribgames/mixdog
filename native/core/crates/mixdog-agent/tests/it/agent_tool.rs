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
        Some(SessionFacts { id: s(v, "id"), agent: s(v, "agent"), cwd: s(v, "cwd"), owner: owner_of(v), ..SessionFacts::default() })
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
            ..SessionFacts::default()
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
            session: SessionFacts { id: id.clone(), agent: s(ok, "agent"), cwd: s(ok, "cwd"), ..SessionFacts::default() },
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
        if self.0.json.get("dispatchTask") == Some(&Value::Bool(true)) {
            let view = mixdog_tools::orch::agent::TaskView { task_id: format!("task_{}", prepared.session_id), ..Default::default() };
            return Ok(AgentReply::Task { view, diagnostics: false });
        }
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
        self.0.log(json!([
            "startSpawn",
            args,
            caller_cwd,
            {
                "respawned": options.respawned,
                "isolatedWorkerId": options.isolated.as_ref().map(|i| i.worker_id.clone()),
            }
        ]));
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
    fn has_live_work(&self, session_id: &str) -> bool {
        self.0.names("inFlight", session_id) || self.0.names("liveWork", session_id)
    }
    async fn child_session_ids(&self, session_id: &str) -> Vec<String> {
        self.0
            .json
            .get("descendants")
            .and_then(|d| d.get(session_id))
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
            .unwrap_or_default()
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
    fn is_active(&self, task_id: &str) -> bool {
        self.0.names("activeTasks", task_id)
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
    async fn read_text(&self, _caller: &str, cwd: &str, path: &str) -> Result<String, String> {
        self.0
            .json
            .get("files")
            .and_then(|files| files.get(resolve_path(cwd, path).as_str()))
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| format!("no file {path}"))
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
    let prepare = json.get("prepare").and_then(Value::as_array).cloned().map(VecDeque::from).unwrap_or_default();
    Arc::new(World { json, tags: Mutex::new(tags), tag_agents: Mutex::new(tag_agents), prepare: Mutex::new(prepare), ..World::default() })
}

async fn spawn_on(world: &Arc<World>, args: Value) -> (String, Vec<Value>) {
    let caller = Caller { scope: Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };
    let reply = runtime(world).handle(&args, &caller).await;
    (render(&reply, ""), world.trace.lock().unwrap().clone())
}

fn names(trace: &[Value], op: &str) -> bool {
    trace.iter().any(|entry| entry[0] == op)
}

/// An idle worker reused by a spawn that names a model runs on it from this turn: the reply says so, as a fresh spawn's does.
#[tokio::test]
async fn a_spawn_naming_a_model_on_an_idle_live_tag_says_what_it_runs_on() {
    let live = json!({ "dispatchTask": true, "live": { "s1": { "id": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } } });
    let world = world_with(live, &[("w1", "s1")]);
    let (answer, trace) = spawn_on(&world, json!({ "prompt": "again", "tag": "w1", "provider": "xai", "model": "grok" })).await;
    assert!(names(&trace, "dispatch") && !names(&trace, "startSpawn"), "the live worker is reused");
    assert!(answer.contains("note: runs on xai/grok"), "{answer}");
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
    assert_eq!(resolve_prompt(&spawned[1], "lead1", "/work", &Fakes(Arc::clone(&world))).await, Ok("the brief".to_owned()), "{spawned}");
}

/// Closing an agent whose session was deleted cancels the jobs bound to it, as closing a live one does.
#[tokio::test]
async fn closing_an_agent_whose_session_is_gone_cancels_its_jobs() {
    let world = world_with(json!({ "gone": ["s1"], "tasks": [{ "task_id": "t1", "sessionId": "s1", "tag": "w1" }] }), &[("w1", "s1")]);
    let (answer, trace) = spawn_on(&world, json!({ "type": "close", "tag": "w1" })).await;
    assert!(trace.contains(&json!(["cancelTask", "t1"])), "{answer} {trace:?}");
}

/// An isolated spawn on a previously used tag never resumes or reuses a shared session (it creates
/// an isolated copy or refuses a live shared session), may resume a saved session only when it is
/// bound to an isolated copy, and refuses nested `isolation="worktree"` from inside an isolated worker.
#[tokio::test]
async fn isolated_spawn_never_resumes_or_reuses_shared_session_and_refuses_nested_isolation() {
    use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
    use mixdog_agent::agent_tool::isolation::IsolationFailure;
    use mixdog_agent::agent_tool::isolation::IsolationPort;
    use mixdog_tools::orch::agent::IntegrateView;
    use tokio_util::sync::CancellationToken;

    struct FakeIsolation {
        isolated_sessions: HashSet<String>,
        isolated_cwds: HashSet<String>,
        created: Mutex<Vec<(String, String)>>,
    }

    #[async_trait]
    impl IsolationPort for FakeIsolation {
        async fn create_worker(&self, lead_cwd: &str, _owner: &str, tag: &str, _cancel: &CancellationToken) -> Result<IsolatedWorkerInfo, IsolationFailure> {
            let mut created = self.created.lock().unwrap();
            let idx = created.len() + 1;
            created.push((lead_cwd.to_owned(), tag.to_owned()));
            Ok(IsolatedWorkerInfo {
                worker_id: format!("iso_{idx}"),
                worktree_root: format!("/iso/w-{idx}"),
                effective_cwd: format!("/iso/w-{idx}"),
                source_cwd: lead_cwd.to_owned(),
                build_dir: format!("/iso/build-{idx}"),
                worker_session_id: None,
                cleanup_on_failure: true,
                setup_failures: Vec::new(),
            })
        }
        async fn integrate(&self, worker_id: &str, _: &str, _: Option<&str>, _: &CancellationToken) -> Result<IntegrateView, IsolationFailure> {
            Ok(IntegrateView {
                worker_id: worker_id.to_owned(),
                tag: None,
                session_id: None,
                copy_removed: true,
                touched_paths: vec!["src/lib.rs".into()],
                note: None,
            })
        }
        async fn worker_for_cwd(&self, cwd: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            self.isolated_cwds.contains(cwd).then(|| IsolatedWorkerInfo {
                worker_id: "iso_existing".into(),
                worktree_root: cwd.to_owned(),
                effective_cwd: cwd.to_owned(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-existing".into(),
                worker_session_id: None,
                cleanup_on_failure: false,
                setup_failures: Vec::new(),
            })
        }
        async fn worker_for_session(&self, session_id: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            self.isolated_sessions.contains(session_id).then(|| IsolatedWorkerInfo {
                worker_id: "iso_saved".into(),
                worktree_root: "/iso/saved".into(),
                effective_cwd: "/iso/saved".into(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-saved".into(),
                worker_session_id: Some(session_id.to_owned()),
                cleanup_on_failure: false,
                setup_failures: Vec::new(),
            })
        }
        async fn remove_worker(&self, _: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            Ok(())
        }
    }

    let caller = Caller { scope: Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };

    // (a) Saved/reaped SHARED session on tag "w1": isolated spawn must NOT resume it into Lead's tree.
    let reaped_shared = json!({
        "lastSessions": { "w1": { "tag": "w1", "sessionId": "s_shared", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } },
        "resumable": { "w1|s_shared": { "session": { "id": "s_shared", "agent": "worker", "cwd": "/work" } } },
    });
    let iso_a = Arc::new(FakeIsolation { isolated_sessions: HashSet::new(), isolated_cwds: HashSet::new(), created: Mutex::new(Vec::new()) });
    let world_a = world_with(reaped_shared, &[]);
    let reply_a =
        runtime(&world_a).with_isolation(Some(iso_a.clone())).handle(&json!({ "prompt": "edit safely", "tag": "w1", "isolation": "worktree" }), &caller).await;
    let trace_a = world_a.trace.lock().unwrap().clone();
    assert!(!names(&trace_a, "dispatch"), "must NEVER resume a saved shared session for isolation=worktree: {reply_a:?} {trace_a:?}");
    let spawned_a = trace_a.iter().find(|e| e[0] == "startSpawn").expect("must create fresh isolated spawn");
    assert_eq!(spawned_a[3]["isolatedWorkerId"], "iso_1");
    assert_eq!(iso_a.created.lock().unwrap().as_slice(), &[("/work".to_owned(), "w1".to_owned())]);

    // (b) Tombstoned SHARED session on tag "w1": isolated spawn must NOT resume or inherit shared cwd.
    let tombstoned_shared = json!({
        "tombstones": [{ "tag": "w1", "sessionId": "s_tomb", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" }],
        "resumable": { "w1|s_tomb": { "session": { "id": "s_tomb", "agent": "worker", "cwd": "/work" } } },
    });
    let iso_b = Arc::new(FakeIsolation { isolated_sessions: HashSet::new(), isolated_cwds: HashSet::new(), created: Mutex::new(Vec::new()) });
    let world_b = world_with(tombstoned_shared, &[]);
    let reply_b =
        runtime(&world_b).with_isolation(Some(iso_b.clone())).handle(&json!({ "prompt": "edit safely", "tag": "w1", "isolation": "worktree" }), &caller).await;
    let trace_b = world_b.trace.lock().unwrap().clone();
    assert!(!names(&trace_b, "dispatch"), "must NEVER resume a tombstoned shared session for isolation=worktree: {reply_b:?} {trace_b:?}");
    let spawned_b = trace_b.iter().find(|e| e[0] == "startSpawn").expect("must create fresh isolated spawn");
    assert!(spawned_b[1].get("cwd").is_none(), "must drop inherited shared cwd on isolated respawn: {spawned_b:?}");
    assert_eq!(spawned_b[3]["isolatedWorkerId"], "iso_1");

    // (c) LIVE shared session on tag "w1": isolated spawn must be refused rather than returning Reused.
    let live_shared = json!({
        "live": { "s_live": { "id": "s_live", "agent": "worker", "cwd": "/work", "parentSessionId": "lead1" } }
    });
    let iso_c = Arc::new(FakeIsolation { isolated_sessions: HashSet::new(), isolated_cwds: HashSet::new(), created: Mutex::new(Vec::new()) });
    let world_c = world_with(live_shared, &[("w1", "s_live")]);
    let reply_c =
        runtime(&world_c).with_isolation(Some(iso_c.clone())).handle(&json!({ "prompt": "edit safely", "tag": "w1", "isolation": "worktree" }), &caller).await;
    let trace_c = world_c.trace.lock().unwrap().clone();
    assert!(matches!(reply_c, AgentReply::Text(_)), "expected refusal for live shared tag: {reply_c:?}");
    assert!(!names(&trace_c, "dispatch") && !names(&trace_c, "startSpawn"), "nothing reused or started: {trace_c:?}");
    assert!(iso_c.created.lock().unwrap().is_empty());

    // (d) Saved ISOLATED session on tag "w1": isolated spawn DOES resume it in its isolated copy.
    let reaped_iso = json!({
        "lastSessions": { "w1": { "tag": "w1", "sessionId": "s_iso", "agent": "worker", "cwd": "/iso/saved", "parentSessionId": "lead1" } },
        "resumable": { "w1|s_iso": { "session": { "id": "s_iso", "agent": "worker", "cwd": "/iso/saved" } } },
    });
    let iso_d = Arc::new(FakeIsolation {
        isolated_sessions: HashSet::from(["s_iso".to_owned()]),
        isolated_cwds: HashSet::from(["/iso/saved".to_owned()]),
        created: Mutex::new(Vec::new()),
    });
    let world_d = world_with(reaped_iso, &[]);
    let reply_d = runtime(&world_d)
        .with_isolation(Some(iso_d.clone()))
        .handle(&json!({ "prompt": "continue isolated", "tag": "w1", "isolation": "worktree" }), &caller)
        .await;
    let trace_d = world_d.trace.lock().unwrap().clone();
    assert!(names(&trace_d, "dispatch") && !names(&trace_d, "startSpawn"), "saved isolated session should resume: {reply_d:?} {trace_d:?}");
    assert!(iso_d.created.lock().unwrap().is_empty());

    // (e) Isolated worker caller trying to spawn a nested `isolation="worktree"` checkout is refused.
    let iso_caller = Caller { scope: Scope { caller_session_id: Some("s_iso".into()), host_pid: Some(4242) }, cwd: "/iso/saved".into(), ..Caller::default() };
    let world_e = world_with(json!({}), &[]);
    let reply_e = runtime(&world_e).with_isolation(Some(iso_d.clone())).handle(&json!({ "prompt": "nested", "isolation": "worktree" }), &iso_caller).await;
    let trace_e = world_e.trace.lock().unwrap().clone();
    assert!(matches!(reply_e, AgentReply::Text(_)), "nested isolation must be refused: {reply_e:?}");
    assert!(!names(&trace_e, "startSpawn"), "nested isolation must not start spawn: {trace_e:?}");
    assert!(iso_d.created.lock().unwrap().is_empty());
}

#[tokio::test]
async fn agent_integrate_resolves_worker_and_surfaces_apply_or_mismatch() {
    use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
    use mixdog_agent::agent_tool::isolation::IsolationFailure;
    use mixdog_agent::agent_tool::isolation::IsolationPort;
    use mixdog_tools::orch::agent::IntegrateView;
    use tokio_util::sync::CancellationToken;

    struct IntegrateFake {
        fail_mismatch: bool,
        integrated: Mutex<Vec<String>>,
        cleaned_builds: Mutex<Vec<String>>,
        entered: Option<Arc<tokio::sync::Notify>>,
        release: Option<Arc<tokio::sync::Notify>>,
        created: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl IsolationPort for IntegrateFake {
        async fn create_worker(&self, _: &str, _: &str, tag: &str, _: &CancellationToken) -> Result<IsolatedWorkerInfo, IsolationFailure> {
            self.created.lock().unwrap().push(tag.to_owned());
            Ok(IsolatedWorkerInfo {
                worker_id: "iso_new".into(),
                worktree_root: "/iso/new".into(),
                effective_cwd: "/iso/new".into(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-new".into(),
                worker_session_id: None,
                cleanup_on_failure: true,
                setup_failures: Vec::new(),
            })
        }
        async fn integrate(&self, worker_id: &str, _: &str, _: Option<&str>, _: &CancellationToken) -> Result<IntegrateView, IsolationFailure> {
            self.integrated.lock().unwrap().push(worker_id.to_owned());
            if let Some(entered) = &self.entered {
                entered.notify_one();
            }
            if let Some(release) = &self.release {
                release.notified().await;
            }
            if self.fail_mismatch {
                return Err(IsolationFailure {
                    code: "patch-mismatch".into(),
                    message: "patch does not apply cleanly (copy kept at /iso/w1)".into(),
                    paths: vec!["src/app.rs".into()],
                });
            }
            Ok(IntegrateView {
                worker_id: worker_id.to_owned(),
                tag: Some("w1".into()),
                session_id: Some("s_iso".into()),
                copy_removed: true,
                touched_paths: vec!["src/app.rs".into()],
                note: None,
            })
        }
        async fn worker_for_cwd(&self, cwd: &str, _: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            (cwd == "/iso/w1").then(|| IsolatedWorkerInfo {
                worker_id: "iso_w1".into(),
                worktree_root: "/iso/w1".into(),
                effective_cwd: "/iso/w1".into(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-w1".into(),
                worker_session_id: Some("s_iso".into()),
                cleanup_on_failure: false,
                setup_failures: Vec::new(),
            })
        }
        async fn worker_for_session(&self, session_id: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            (session_id == "s_iso").then(|| IsolatedWorkerInfo {
                worker_id: "iso_w1".into(),
                worktree_root: "/iso/w1".into(),
                effective_cwd: "/iso/w1".into(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-w1".into(),
                worker_session_id: Some("s_iso".into()),
                cleanup_on_failure: false,
                setup_failures: Vec::new(),
            })
        }
        async fn worker_for_tag(&self, _: &str, tag: &str, lead_cwd: &str, _: &CancellationToken) -> Option<IsolatedWorkerInfo> {
            (tag == "w1" && (lead_cwd.is_empty() || lead_cwd == "/work")).then(|| IsolatedWorkerInfo {
                worker_id: "iso_w1".into(),
                worktree_root: "/iso/w1".into(),
                effective_cwd: "/iso/w1".into(),
                source_cwd: "/work".into(),
                build_dir: "/iso/build-w1".into(),
                worker_session_id: Some("s_iso".into()),
                cleanup_on_failure: false,
                setup_failures: Vec::new(),
            })
        }
        async fn remove_build_for_session(&self, session_id: &str, _: &CancellationToken) -> Result<(), IsolationFailure> {
            self.cleaned_builds.lock().unwrap().push(session_id.to_owned());
            Ok(())
        }
    }

    let make_fake = |fail_mismatch| {
        Arc::new(IntegrateFake {
            fail_mismatch,
            integrated: Mutex::new(Vec::new()),
            cleaned_builds: Mutex::new(Vec::new()),
            entered: None,
            release: None,
            created: Mutex::new(Vec::new()),
        })
    };

    let lead = Caller { scope: Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }, cwd: "/work".into(), ..Caller::default() };

    // (a) Clean integrate by tag applies unstaged and removes copy.
    let iso_ok = make_fake(false);
    let world_ok = world_with(json!({}), &[]);
    let reply_ok = runtime(&world_ok).with_isolation(Some(iso_ok.clone())).handle(&json!({ "type": "integrate", "tag": "w1" }), &lead).await;
    assert!(
        matches!(reply_ok, AgentReply::Integrated(ref v) if v.copy_removed && v.worker_id == "iso_w1" && v.touched_paths == vec!["src/app.rs"]),
        "{reply_ok:?}"
    );
    assert_eq!(iso_ok.integrated.lock().unwrap().as_slice(), &["iso_w1"]);

    // (b) Mismatch surfaces typed reason and affected path.
    let iso_fail = make_fake(true);
    let world_fail = world_with(json!({}), &[]);
    let reply_fail = runtime(&world_fail).with_isolation(Some(iso_fail.clone())).handle(&json!({ "type": "integrate", "sessionId": "s_iso" }), &lead).await;
    let rendered_fail = render(&reply_fail, "");
    assert!(rendered_fail.contains("[patch-mismatch]") && rendered_fail.contains("src/app.rs"), "{rendered_fail}");

    // (c) Isolated worker cannot call integrate.
    let iso_non_lead = make_fake(false);
    let iso_caller = Caller { scope: Scope { caller_session_id: Some("s_iso".into()), host_pid: Some(4242) }, cwd: "/iso/w1".into(), ..Caller::default() };
    let reply_iso = runtime(&world_ok).with_isolation(Some(iso_non_lead.clone())).handle(&json!({ "type": "integrate", "tag": "w1" }), &iso_caller).await;
    assert!(matches!(reply_iso, AgentReply::Text(_)), "isolated worker integrate must be refused: {reply_iso:?}");
    assert!(iso_non_lead.integrated.lock().unwrap().is_empty(), "non-Lead caller must not invoke integrate");

    // (d) Closing a gone session calls remove_build_for_session (never deletes a copy holding work).
    let gone_world = world_with(json!({ "gone": ["s_iso"] }), &[("w1", "s_iso")]);
    let _ = runtime(&gone_world).with_isolation(Some(iso_ok.clone())).handle(&json!({ "type": "close", "tag": "w1" }), &lead).await;
    assert_eq!(iso_ok.cleaned_builds.lock().unwrap().as_slice(), &["s_iso"]);

    // (e) Stale task_id whose session copy is gone must REFUSE instead of falling back to latest copy for tag "w1".
    let iso_stale = make_fake(false);
    let stale_world = world_with(json!({ "tasks": [{ "task_id": "t_old", "sessionId": "s_old_gone", "tag": "w1" }] }), &[]);
    let reply_stale = runtime(&stale_world).with_isolation(Some(iso_stale.clone())).handle(&json!({ "type": "integrate", "task_id": "t_old" }), &lead).await;
    assert!(matches!(reply_stale, AgentReply::Text(_)), "stale task_id must refuse: {reply_stale:?}");
    assert!(iso_stale.integrated.lock().unwrap().is_empty(), "must never integrate a different worker's copy");

    // (f) Queued work on the worker or running work in a descendant refuses integrate.
    let iso_busy = make_fake(false);
    let queued_world = world_with(json!({ "liveWork": ["s_iso"] }), &[("w1", "s_iso")]);
    let reply_queued = runtime(&queued_world).with_isolation(Some(iso_busy.clone())).handle(&json!({ "type": "integrate", "tag": "w1" }), &lead).await;
    assert!(matches!(reply_queued, AgentReply::Text(_)), "queued work must refuse integrate: {reply_queued:?}");
    assert!(iso_busy.integrated.lock().unwrap().is_empty());

    let desc_world = world_with(json!({ "descendants": { "s_iso": ["s_child"] }, "inFlight": ["s_child"] }), &[("w1", "s_iso")]);
    let reply_desc = runtime(&desc_world).with_isolation(Some(iso_busy.clone())).handle(&json!({ "type": "integrate", "tag": "w1" }), &lead).await;
    assert!(matches!(reply_desc, AgentReply::Text(_)), "running descendant must refuse integrate: {reply_desc:?}");
    assert!(iso_busy.integrated.lock().unwrap().is_empty());

    // (g) While integrate holds the copy reservation, a concurrent send targeting that copy is refused.
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let iso_gated = Arc::new(IntegrateFake {
        fail_mismatch: false,
        integrated: Mutex::new(Vec::new()),
        cleaned_builds: Mutex::new(Vec::new()),
        entered: Some(entered.clone()),
        release: Some(release.clone()),
        created: Mutex::new(Vec::new()),
    });
    let gated_world = world_with(
        json!({
            "prepare": [
                { "ok": { "sessionId": "s_iso", "agent": "worker", "cwd": "/iso/w1" } },
                { "ok": { "sessionId": "s_child", "agent": "worker", "cwd": "/iso/w1" } },
            ]
        }),
        &[("w1", "s_iso")],
    );
    let rt = Arc::new(runtime(&gated_world).with_isolation(Some(iso_gated.clone())));
    let rt_int = Arc::clone(&rt);
    let lead_int = lead.clone();
    let int_task = tokio::spawn(async move { rt_int.handle(&json!({ "type": "integrate", "tag": "w1" }), &lead_int).await });
    entered.notified().await;
    let send_during = rt.handle(&json!({ "type": "send", "tag": "w1", "message": "race edit" }), &lead).await;
    assert!(matches!(send_during, AgentReply::Text(_)), "send during integrate must be refused: {send_during:?}");
    let send_child_during = rt.handle(&json!({ "type": "send", "sessionId": "s_child", "message": "child race edit" }), &lead).await;
    assert!(matches!(send_child_during, AgentReply::Text(_)), "send to another session in the same copy must be refused: {send_child_during:?}");
    let gated_trace = gated_world.trace.lock().unwrap().clone();
    assert!(!names(&gated_trace, "dispatch") && !names(&gated_trace, "startSend"), "send must not dispatch while reserved: {gated_trace:?}");
    release.notify_one();
    let int_reply = int_task.await.unwrap();
    assert!(matches!(int_reply, AgentReply::Integrated(ref v) if v.copy_removed && v.worker_id == "iso_w1"), "{int_reply:?}");

    // (h) Same-tag isolated spawn after un-integrated close continues in the kept copy without creating a second copy.
    let iso_respawn = make_fake(false);
    let closed_world = world_with(json!({}), &[]);
    let reply_respawn = runtime(&closed_world)
        .with_isolation(Some(iso_respawn.clone()))
        .handle(&json!({ "type": "spawn", "agent": "worker", "tag": "w1", "prompt": "continue", "isolation": "worktree" }), &lead)
        .await;
    let trace_respawn = closed_world.trace.lock().unwrap().clone();
    let spawned = trace_respawn.iter().find(|e| e[0] == "startSpawn").expect("spawn started");
    assert_eq!(spawned[3]["isolatedWorkerId"], "iso_w1", "must reuse kept copy iso_w1: {reply_respawn:?} {trace_respawn:?}");
    assert!(iso_respawn.created.lock().unwrap().is_empty(), "must NOT create a second copy when kept copy exists");

    // (i) Same-tag isolated spawn from another repository creates a fresh copy instead of reusing /work's copy.
    let iso_other = make_fake(false);
    let other_repo_lead =
        Caller { scope: Scope { caller_session_id: Some("lead1".into()), host_pid: Some(4242) }, cwd: "/other-repo".into(), ..Caller::default() };
    let other_world = world_with(json!({}), &[]);
    let reply_other = runtime(&other_world)
        .with_isolation(Some(iso_other.clone()))
        .handle(&json!({ "type": "spawn", "agent": "worker", "tag": "w1", "prompt": "other repo", "isolation": "worktree" }), &other_repo_lead)
        .await;
    let trace_other = other_world.trace.lock().unwrap().clone();
    let spawned_other = trace_other.iter().find(|e| e[0] == "startSpawn").expect("other-repo spawn started");
    assert_eq!(spawned_other[3]["isolatedWorkerId"], "iso_new", "must create a new copy for another repo: {reply_other:?} {trace_other:?}");
    assert_eq!(iso_other.created.lock().unwrap().as_slice(), &["w1"]);
}

/// The note on failed setups names each command and how it ended, and has no part in choosing the skills of the brief it follows.
#[test]
fn the_setup_reminder_selects_no_skill_and_hides_none_of_the_brief() {
    use mixdog_agent::agent_tool::isolation::IsolatedWorkerInfo;
    use mixdog_mcp::skill_select::Prompt;
    use mixdog_mcp::skill_select::selection_of;

    let failure = "pip ($lib): \"/opt/$alpha `x/pip\" install -r \"$beta.txt\" (exit code 1)";
    let info = IsolatedWorkerInfo {
        worker_id: "iso".into(),
        worktree_root: "/iso".into(),
        effective_cwd: "/iso".into(),
        source_cwd: "/work".into(),
        build_dir: "/build".into(),
        worker_session_id: None,
        cleanup_on_failure: true,
        setup_failures: vec![failure.into()],
    };
    let reminder = info.setup_reminder();
    assert!(reminder.contains("- pip (\\$lib): \"/opt/\\$alpha 'x/pip\" install -r \"\\$beta.txt\" (exit code 1)\n"), "{reminder}");
    for brief in ["fix it", "a stray ` then $gamma"] {
        let alone = selection_of(&Prompt::Text(brief.to_owned()));
        assert_eq!(selection_of(&Prompt::Text(format!("{brief}{reminder}"))), alone, "{brief}");
    }
}
