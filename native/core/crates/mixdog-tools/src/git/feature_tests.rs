//! `worktree` tool behaviour against real repositories: the operations a Lead and a worker may run, the refusals that
//! name what does not belong together, and the session transitions a Lead sends to its runtime (scripted here).
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test builds real repositories with blocking filesystem and process calls")]

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::*;
use mixdog_protocol::DomainErrorDetail;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_scm::engine::Scm;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::maintenance::SessionPlace;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::maintenance::ShellJob;
use mixdog_scm::worktree::manager::Worktrees;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::SessionOp;
use super::SessionWorktrees;
use super::WorktreeServices;
use super::WorktreeTool;

#[path = "../../../mixdog-scm/src/testing.rs"]
mod processes;

fn pin_environment() {
    // Fixed identities and dates make commit ids reproducible; no user or system config leaks in.
    for (key, value) in [
        ("GIT_CONFIG_GLOBAL", if cfg!(windows) { "NUL" } else { "/dev/null" }),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_AUTHOR_NAME", "Golden"),
        ("GIT_AUTHOR_EMAIL", "golden@example.com"),
        ("GIT_COMMITTER_NAME", "Golden"),
        ("GIT_COMMITTER_EMAIL", "golden@example.com"),
        ("GIT_AUTHOR_DATE", "2026-01-02T03:04:05Z"),
        ("GIT_COMMITTER_DATE", "2026-01-02T03:04:05Z"),
    ] {
        // SAFETY: set once before any test thread reads the environment.
        unsafe { std::env::set_var(key, value) };
    }
}

fn git(ws: &Path, args: &[&str]) {
    let status = mixdog_scm::git_launch::std_command().args(args).current_dir(ws).output().unwrap();
    assert!(status.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&status.stderr));
}

/// `<work>/ws`: a repository with `f.txt` committed on `main`.
fn repository(work: &Path) -> PathBuf {
    let ws = work.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    git(&ws, &["init", "-q", "-b", "main"]);
    std::fs::write(ws.join("f.txt"), "a\n").unwrap();
    git(&ws, &["add", "."]);
    git(&ws, &["commit", "-q", "-m", "init"]);
    ws
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    match path.to_string_lossy().strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

/// The session runtime, scripted: the Lead is `session`, and every transition answers what its script says (an `error`
/// entry becomes a coded failure).
struct ScriptSessions {
    session: String,
    script: Value,
    requests: Mutex<Vec<Value>>,
}

/// The host request object of a transition, as the script records it.
fn node_request(op: &SessionOp) -> Value {
    let mut out = serde_json::Map::new();
    let mut put = |key: &str, value: Value| {
        out.insert(key.to_owned(), value);
    };
    match op {
        SessionOp::Enter { session_id, name, branch, create, carry, confirm_large, tx_id } => {
            put("op", json!("enter"));
            if let Some(id) = session_id {
                put("sessionId", json!(id));
            }
            if let Some(name) = name {
                put("name", json!(name));
            }
            put("branch", json!(branch));
            put("create", json!(create));
            if let Some(carry) = carry {
                put("carry", json!(carry));
            }
            put("confirmLarge", json!(confirm_large));
            put("txId", json!(tx_id));
        }
        SessionOp::Return { session_id, tx_id } | SessionOp::Merge { session_id, tx_id } => {
            put("op", json!(if matches!(op, SessionOp::Return { .. }) { "return" } else { "merge" }));
            if let Some(id) = session_id {
                put("sessionId", json!(id));
            }
            put("txId", json!(tx_id));
        }
        SessionOp::Remove { session_id, branch, force, tx_id } => {
            put("op", json!("remove"));
            if let Some(id) = session_id {
                put("sessionId", json!(id));
            }
            put("force", json!(force));
            if let Some(branch) = branch {
                put("branch", json!(branch));
            }
            put("txId", json!(tx_id));
        }
        SessionOp::RemovePath { path, force } => {
            put("op", json!("remove-path"));
            put("path", json!(path));
            put("force", json!(force));
        }
        SessionOp::Add { branch, create, start_point, confirm_large, tx_id, repo_common_dir } => {
            put("op", json!("add"));
            put("branch", json!(branch));
            put("create", json!(create));
            if let Some(start) = start_point {
                put("startPoint", json!(start));
            }
            put("confirmLarge", json!(confirm_large));
            put("txId", json!(tx_id));
            if let Some(dir) = repo_common_dir {
                put("repoCommonDir", json!(dir));
            }
        }
        SessionOp::Snapshot { commit, confirm_large, tx_id, repo_common_dir } => {
            put("op", json!("snapshot"));
            put("commit", json!(commit));
            put("confirmLarge", json!(confirm_large));
            put("txId", json!(tx_id));
            if let Some(dir) = repo_common_dir {
                put("repoCommonDir", json!(dir));
            }
        }
    }
    Value::Object(out)
}

fn scripted_failure(error: &Value) -> ScmFailure {
    let code = error["code"].as_str().unwrap();
    let mut details = error.get("details").cloned().unwrap_or_else(|| json!({}));
    let (code, tag): (&'static str, &str) = match code {
        "WORKTREE_LARGE_REPO_CONFIRM" => ("WORKTREE_LARGE_REPO_CONFIRM", "worktreeLargeRepoConfirm"),
        "MERGE_CONFLICT" => ("MERGE_CONFLICT", "mergeConflict"),
        "WORKTREE_DIRTY" => ("WORKTREE_DIRTY", "worktreeDirty"),
        "WORKTREE_BUSY_JOBS" => ("WORKTREE_BUSY_JOBS", "worktreeBusyJobs"),
        "WORKTREE_PROJECT_MISMATCH" => ("WORKTREE_PROJECT_MISMATCH", "worktreeProjectMismatch"),
        "WORKTREE_BRANCH_OCCUPIED" => ("WORKTREE_BRANCH_OCCUPIED", "worktreeBranchOccupied"),
        _ => return ScmFailure::git(error["message"].as_str().unwrap()),
    };
    details["type"] = json!(tag);
    ScmFailure::coded_with_message(code, serde_json::from_value::<DomainErrorDetail>(details).unwrap(), error["message"].as_str().unwrap())
}

#[async_trait]
impl SessionWorktrees for ScriptSessions {
    async fn is_lead(&self, session_id: &str) -> bool {
        session_id == self.session
    }

    async fn run(&self, op: SessionOp, _caller: &str, _cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        let request = node_request(&op);
        let reply = self.script[request["op"].as_str().unwrap()].clone();
        self.requests.lock().unwrap().push(request);
        match reply.get("error") {
            Some(error) => Err(scripted_failure(error)),
            None => Ok(reply),
        }
    }
}

/// Real-repository [`SessionWorktrees`]: `add`, `snapshot` and `remove-path` go to `Worktrees` for the Lead session's
/// project.
struct LocalSessions {
    session: String,
    project: PathBuf,
    worktrees: Arc<Worktrees>,
}

#[async_trait]
impl SessionWorktrees for LocalSessions {
    async fn is_lead(&self, session_id: &str) -> bool {
        session_id == self.session
    }

    async fn run(&self, op: SessionOp, caller: &str, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        match op {
            SessionOp::Add { branch, create, start_point, confirm_large, tx_id, .. } => {
                let record = self
                    .worktrees
                    .create(
                        mixdog_scm::worktree::manager::CreateRequest {
                            project_path: self.project.clone(),
                            session_id: caller.to_owned(),
                            tx_id,
                            name_hint: branch.clone(),
                            base_branch: None,
                            branch: Some(branch.clone()),
                            existing_branch: !create,
                            start_commit: start_point,
                            confirm_large,
                            carry: None,
                            runtime_token: String::new(),
                        },
                        cancel,
                    )
                    .await?;
                Ok(json!({
                    "path": record.path,
                    "branch": branch,
                    "worktreeId": record.id,
                    "created": true,
                    "baseCommit": record.base_commit,
                    "mergeTarget": record.merge_target,
                }))
            }
            SessionOp::Snapshot { commit, confirm_large, tx_id, .. } => {
                self.worktrees.create_worker_snapshot(caller, &self.project, &commit, &tx_id, confirm_large, cancel).await
            }
            SessionOp::RemovePath { path, force } => {
                self.worktrees.remove_by_path(Path::new(&path), force, Some(caller), cancel).await.map_err(|failure| match failure {
                    ScmFailure::Coded { code: "WORKTREE_PATH_UNSAFE", .. } => ScmFailure::git(format!(
                        "worktree remove: {path} is not a Mixdog-managed worktree; unmanaged worktrees are not removed through the worktree tool"
                    )),
                    other => other,
                })
            }
            other => Err(ScmFailure::git(format!("unexpected session op in LocalSessions: {other:?}"))),
        }
    }
}

/// The store keeps the case's session, so its worktrees are retained; nothing else is stored, a
/// favorite, archived or running a job.
struct Stores(String);

#[async_trait]
impl SessionSource for Stores {
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure> {
        Ok([self.0.clone()].into())
    }
    async fn favorites(&self) -> Option<HashSet<String>> {
        None
    }
    async fn archived(&self) -> Option<HashSet<String>> {
        None
    }
    async fn places(&self) -> Result<Vec<SessionPlace>, ScmFailure> {
        Ok(Vec::new())
    }
    async fn running_jobs(&self) -> Result<Vec<ShellJob>, ScmFailure> {
        Ok(Vec::new())
    }
}

/// `session` is the one the store keeps; no session is open in this process.
fn services(sessions: Arc<dyn SessionWorktrees>, session: &str, data_dir: PathBuf) -> Arc<WorktreeServices> {
    let tokens = mixdog_rt::testing::tokens();
    let scm = Scm::new(processes::TestProcesses::shared(), tokens.maintenance_io, data_dir.join("scratch"));
    Arc::new(WorktreeServices {
        worktrees: Arc::new(Worktrees::new(scm, data_dir)),
        stored: Arc::new(Stores(session.to_owned())),
        live: Arc::new(HashSet::new),
        sessions,
    })
}

fn context(cwd: &Path, session: &str, call: &str) -> ToolContext {
    let tokens = mixdog_rt::testing::tokens();
    ToolContext {
        call_id: ToolCallId::from(call),
        thread_id: ThreadId::from(session),
        turn_id: TurnId::from("r"),
        tool: "worktree".into(),
        cwd: AbsPath::new(cwd).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: processes::TestProcesses::shared(),
        options: Default::default(),
        review: None,
    }
}

fn text_of(outcome: ToolOutcome) -> String {
    match outcome.expect("the worktree tool answers in text").parts.first() {
        Some(ToolPart::Text(text)) => text.clone(),
        other => panic!("not text: {other:?}"),
    }
}

fn parsed(text: &str) -> Value {
    serde_json::from_str(text).unwrap_or_else(|e| panic!("not JSON ({e}): {text}"))
}

/// A real repository and a tool whose Lead is `lead`, over real worktree services.
struct Rig {
    _tmp: tempfile::TempDir,
    ws: PathBuf,
    tool: WorktreeTool,
    services: Arc<WorktreeServices>,
}

fn rig() -> Rig {
    pin_environment();
    let tmp = tempfile::tempdir().unwrap();
    let work = strip_verbatim(tmp.path().canonicalize().unwrap());
    let ws = repository(&work);
    let data_dir = work.join("data");
    let tokens = mixdog_rt::testing::tokens();
    let scm = Scm::new(processes::TestProcesses::shared(), tokens.maintenance_io, data_dir.join("scratch"));
    let worktrees = Arc::new(Worktrees::new(scm, data_dir));
    let sessions: Arc<dyn SessionWorktrees> = Arc::new(LocalSessions { session: "lead".into(), project: ws.clone(), worktrees: worktrees.clone() });
    let services = Arc::new(WorktreeServices { worktrees, stored: Arc::new(Stores("lead".into())), live: Arc::new(HashSet::new), sessions });
    Rig { tool: WorktreeTool::new().with_worktrees(services.clone()), services, ws, _tmp: tmp }
}

async fn run(rig: &Rig, session: &str, cwd: &Path, input: Value) -> String {
    text_of(rig.tool.call(&context(cwd, session, "call1"), input).await)
}

/// `add` makes a managed branch worktree without moving the session (what `git worktree add -b` reached before), `list`
/// shows it retained, a dry-run prune would remove nothing, and `remove` by path removes it, a leased snapshot too once
/// its lease is released.
#[tokio::test]
async fn a_lead_adds_lists_prunes_dry_and_removes_by_path_on_a_real_repository() {
    let rig = rig();
    let added = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "add", "branch": "feat", "create": true})).await);
    assert_eq!((&added["ok"], &added["action"], &added["branch"], &added["created"]), (&json!(true), &json!("add"), &json!("feat"), &json!(true)), "{added}");
    assert!(added["worktreeId"].as_str().is_some(), "{added}");
    let managed = PathBuf::from(added["path"].as_str().unwrap());
    assert!(managed.join(".git").exists());
    assert!(added["note"].as_str().unwrap().contains("action:\"enter\" with branch:\"feat\""));

    let listed = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "list"})).await);
    let rows = listed["worktrees"].as_array().unwrap();
    assert_eq!(rows[0]["main"], true);
    let row = rows.iter().find(|r| r["branch"] == "feat").expect("the managed row is listed");
    assert_eq!(row["ownerSessionId"], "lead");
    assert_eq!(row["removable"], false, "a retained worktree is not removable: {row}");

    let dry = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "prune", "dry_run": true})).await);
    assert_eq!((&dry["action"], &dry["dryRun"]), (&json!("prune"), &json!(true)));
    assert_eq!(dry["wouldRemove"].as_array().unwrap().len(), 0);

    let removed = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "remove", "path": managed.to_string_lossy()})).await);
    assert_eq!((&removed["ok"], &removed["removed"]), (&json!(true), &json!(true)), "{removed}");
    assert!(!managed.exists());

    // A snapshot is turn-scoped and leased: while a lease is held the ledger refuses its removal; once released it goes.
    let snapshot = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "snapshot"})).await);
    assert_eq!((&snapshot["action"], &snapshot["snapshot"]), (&json!("snapshot"), &json!(true)), "{snapshot}");
    let path = PathBuf::from(snapshot["path"].as_str().unwrap());
    assert!(path.join("f.txt").exists());
    let listed = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "list"})).await);
    assert!(listed["worktrees"].as_array().unwrap().iter().any(|r| r["snapshot"] == true));

    let lease = rig.services.worktrees.ledger().admit(&path).unwrap();
    let remove = json!({"action": "remove", "path": path.to_string_lossy(), "force": true});
    let refused = run(&rig, "lead", &rig.ws, remove.clone()).await;
    assert!(refused.contains("WORKTREE_BUSY_JOBS"), "{refused}");
    drop(lease);
    let removed = parsed(&run(&rig, "lead", &rig.ws, remove).await);
    assert_eq!(removed["removed"], true, "{removed}");
    assert!(!path.exists());
}

/// Several worktrees removed in one call: each is judged alone, and one that is refused neither stops nor undoes the others.
#[tokio::test]
async fn several_worktrees_are_removed_in_one_call_each_with_its_own_outcome() {
    let rig = rig();
    let mut paths = Vec::new();
    for branch in ["one", "busy", "two"] {
        let add = json!({"action": "add", "branch": branch, "create": true});
        let added = parsed(&text_of(rig.tool.call(&context(&rig.ws, "lead", branch), add).await));
        paths.push(PathBuf::from(added["path"].as_str().unwrap()));
    }
    std::fs::write(paths[1].join("draft.txt"), "mine").unwrap();
    let asked = json!([paths[0], paths[1], "../nowhere", paths[2], paths[0]]);
    let told = parsed(&run(&rig, "lead", &rig.ws, json!({"action": "remove", "paths": asked})).await);
    let results = told["results"].as_array().unwrap();
    let outcomes: Vec<_> = results.iter().map(|row| (row["ok"].as_bool().unwrap(), row["code"].as_str())).collect();
    assert_eq!(outcomes, [(true, None), (false, Some("WORKTREE_DIRTY")), (false, None), (true, None)], "{told}");
    assert_eq!((&told["ok"], &results[0]["removed"], &results[1]["path"]), (&json!(false), &json!(true), &json!(paths[1])));
    assert!(results[2]["error"].as_str().unwrap().contains("is not a Mixdog-managed worktree"), "{told}");
    assert_eq!(paths.iter().map(|path| path.exists()).collect::<Vec<_>>(), [false, true, false]);
}

/// A delegated worker lists and makes its own read-only snapshot (held by its session); it creates no branch worktree,
/// removes nothing, and an unmanaged path is never removed for anyone. Without worktree services (no Lead session at
/// all) worktrees are only listed.
#[tokio::test]
async fn a_worker_lists_and_snapshots_but_changes_nothing_else() {
    let rig = rig();
    let without = WorktreeTool::new();
    let go = |input: Value| text_of_session(&without, &rig.ws, "worker", input);
    let listed = parsed(&go(json!({"action": "list"})).await);
    assert_eq!(listed["worktrees"].as_array().unwrap().len(), 1);
    assert_eq!((&listed["worktrees"][0]["branch"], &listed["worktrees"][0]["main"]), (&json!("main"), &json!(true)));
    assert_eq!(
        go(json!({"action": "add", "branch": "wt"})).await,
        "error: worktree add belongs to the Lead session; a delegated worker may only make a read-only snapshot (action:\"snapshot\")"
    );
    assert_eq!(
        go(json!({"action": "prune"})).await,
        "error: worktree prune belongs to the Lead session; delegated workers cannot create, change or remove worktrees"
    );
    assert_eq!(
        go(json!({"action": "enter", "branch": "feat"})).await,
        "error: worktree enter belongs to the Lead session; delegated workers cannot create, change or remove worktrees"
    );
    assert_eq!(go(json!({"action": "snapshot"})).await, "error: worktree snapshot: managed worktrees are unavailable in this runtime");

    let refused = run(&rig, "worker", &rig.ws, json!({"action": "add", "branch": "feat", "create": true})).await;
    assert_eq!(refused, "error: worktree add belongs to the Lead session; a delegated worker may only make a read-only snapshot (action:\"snapshot\")");
    let snap = parsed(&run(&rig, "worker", &rig.ws, json!({"action": "snapshot", "commit": "main"})).await);
    assert_eq!(snap["snapshot"], true, "{snap}");
    let listed = parsed(&run(&rig, "worker", &rig.ws, json!({"action": "list"})).await);
    let row = listed["worktrees"].as_array().unwrap().iter().find(|r| r["snapshot"] == true).cloned().expect("the snapshot is listed");
    assert_eq!(row["holderSessionId"], "worker");
    assert!(row.get("removable").is_none(), "a worker is not told what it may remove: {row}");
    let remove = run(&rig, "worker", &rig.ws, json!({"action": "remove", "path": snap["path"]})).await;
    assert_eq!(remove, "error: worktree remove belongs to the Lead session; delegated workers cannot create, change or remove worktrees");
    let unmanaged = run(&rig, "lead", &rig.ws, json!({"action": "remove", "path": "../nowhere"})).await;
    assert!(unmanaged.contains("is not a Mixdog-managed worktree"), "{unmanaged}");
}

#[tokio::test]
async fn arguments_that_do_not_belong_together_are_refused_naming_them() {
    let rig = rig();
    for (input, want) in [
        (json!({}), "error: worktree requires action: enter, return, merge, remove, add, snapshot, list, prune"),
        (json!({"action": "worktree", "worktree_action": "list"}), "error: worktree requires action: enter, return, merge, remove, add, snapshot, list, prune"),
        (json!({"action": "list", "command": "git worktree list"}), "error: worktree does not take command"),
        (json!({"action": "merge", "force": true}), "error: force applies to action remove, not merge"),
        (json!({"action": "merge", "branch": "x"}), "error: branch applies to action enter, remove, add, not merge"),
        (json!({"action": "enter", "create": true}), "error: create needs branch"),
        (
            json!({"action": "enter", "branch": "b", "name": "n"}),
            "error: branch excludes name and carry (the branch names the worktree; changes stay in the project folder)",
        ),
        (json!({"action": "enter", "carry": "maybe"}), "error: carry must be leave or carry"),
        (json!({"action": "remove", "branch": "b", "session_id": "s"}), "error: branch names one of this session's own worktrees; it excludes session_id"),
        (json!({"action": "remove", "path": "../w", "session_id": "s"}), "error: path names the worktree; it excludes branch and session_id"),
        (json!({"action": "snapshot", "dry_run": true}), "error: dry_run applies to action prune, not snapshot"),
        (json!({"action": "list", "confirm_large": true}), "error: confirm_large applies to action enter, add, snapshot, not list"),
    ] {
        assert_eq!(run(&rig, "lead", &rig.ws, input.clone()).await, want, "{input}");
    }
    assert_eq!(text_of(rig.tool.call(&context(&rig.ws, "lead", "c"), json!("list")).await), "error: worktree requires an arguments object");
}

#[tokio::test]
async fn a_lead_add_or_snapshot_that_cannot_be_managed_is_refused_naming_why() {
    let rig = rig();
    for (input, want) in [
        (json!({"action": "add", "branch": "main", "create": true}), "error: worktree add: a branch named 'main' already exists (omit create to check it out)"),
        (json!({"action": "add", "branch": "absent"}), "error: worktree add: there is no local branch 'absent' (create:true makes it)"),
        (json!({"action": "add", "branch": "x", "create": true, "start_point": "nonsense-ref"}), "error: worktree add: nonsense-ref is not a commit"),
        (json!({"action": "snapshot", "commit": "nonsense-ref"}), "error: worktree snapshot: nonsense-ref is not a commit"),
    ] {
        assert_eq!(run(&rig, "lead", &rig.ws, input.clone()).await, want, "{input}");
    }
    let outside = tempfile::tempdir().unwrap();
    let text = text_of(rig.tool.call(&context(outside.path(), "lead", "call1"), json!({"action": "add", "branch": "b"})).await);
    assert!(text.starts_with("error: worktree add: ") && text.ends_with(" is not a git repository"), "{text}");
}

#[tokio::test]
async fn a_lead_session_transition_is_sent_to_the_runtime_with_what_was_asked_and_its_answer_is_relayed() {
    let tmp = tempfile::tempdir().unwrap();
    let work = strip_verbatim(tmp.path().canonicalize().unwrap());
    let ws = work.join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    let sessions = Arc::new(ScriptSessions {
        session: "lead".into(),
        script: json!({
            "enter": {"extra": 1, "workspace": {"cwd": "/wt", "branch": "feat"}},
            "return": {"unchanged": false},
            "merge": {"error": {"code": "MERGE_CONFLICT", "message": "Nothing was merged.", "details": {"files": ["a", "b"]}}},
            "remove": {"error": {"code": "OTHER", "message": "git merge failed (exit 1): nope"}},
        }),
        requests: Mutex::new(Vec::new()),
    });
    let tool = WorktreeTool::new().with_worktrees(services(sessions.clone(), "lead", work.join("data")));
    let go = |input: Value| text_of_future(&tool, &ws, input);
    let entered = parsed(&go(json!({"action": "enter", "branch": "feat", "create": true})).await);
    assert_eq!(
        (&entered["ok"], &entered["action"], &entered["extra"], &entered["workspace"]["branch"]),
        (&json!(true), &json!("enter"), &json!(1), &json!("feat"))
    );
    let returned = parsed(&go(json!({"action": "return", "session_id": "other"})).await);
    assert_eq!((&returned["ok"], &returned["sessionId"], &returned["unchanged"]), (&json!(true), &json!("other"), &json!(false)));
    let conflict = parsed(&go(json!({"action": "merge"})).await);
    assert_eq!((&conflict["ok"], &conflict["code"]), (&json!(false), &json!("MERGE_CONFLICT")));
    assert_eq!(conflict["details"]["files"], json!(["a", "b"]));
    assert!(conflict["next"].as_str().unwrap().contains("Resolve the conflict"), "{conflict}");
    let plain = go(json!({"action": "remove", "force": true})).await;
    assert_eq!(plain, "error: git merge failed (exit 1): nope");

    let seen = sessions.requests.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|r| r["op"].as_str().unwrap()).collect::<Vec<_>>(), ["enter", "return", "merge", "remove"]);
    assert_eq!((&seen[0]["branch"], &seen[0]["create"], &seen[0]["txId"]), (&json!("feat"), &json!(true), &json!("call1:enter")));
    assert_eq!(seen[1]["sessionId"], "other");
    assert_eq!(seen[3]["force"], true);
}

async fn text_of_future(tool: &WorktreeTool, cwd: &Path, input: Value) -> String {
    text_of_session(tool, cwd, "lead", input).await
}

async fn text_of_session(tool: &WorktreeTool, cwd: &Path, session: &str, input: Value) -> String {
    text_of(tool.call(&context(cwd, session, "call1"), input).await)
}

/// `add`, the Lead's `snapshot` and `remove` by path reach the session runtime with the repository they were asked in;
/// its coded refusals come back as JSON with the next step, a large repository's naming `confirm_large`.
#[tokio::test]
async fn add_snapshot_and_remove_by_path_route_through_session_worktrees() {
    pin_environment();
    let tmp = tempfile::tempdir().unwrap();
    let work = strip_verbatim(tmp.path().canonicalize().unwrap());
    let ws = repository(&work);
    let sessions = Arc::new(ScriptSessions {
        session: "lead".into(),
        script: json!({
            "add": {"error": {"code": "WORKTREE_PROJECT_MISMATCH", "message": "Managed worktrees belong to this session's Project repository; run the command there.", "details": {"projectPath": "/other", "repoCommonDir": "/ws/.git"}}},
            "snapshot": {"error": {"code": "WORKTREE_LARGE_REPO_CONFIRM", "message": "The repository is large; confirm before creating a worktree.", "details": {"estimateBytes": 5368709120u64, "thresholdBytes": 2147483648u64}}},
            "remove-path": {"error": {"code": "WORKTREE_BUSY_JOBS", "message": "This snapshot belongs to another session's turn; it is removed when that turn ends, or by a prune.", "details": {"reason": "snapshot-held", "sessionId": "other", "entryId": "snapshot-1"}}},
        }),
        requests: Mutex::new(Vec::new()),
    });
    let tool = WorktreeTool::new().with_worktrees(services(sessions.clone(), "lead", work.join("data")));
    let mismatch = parsed(&text_of_future(&tool, &ws, json!({"action": "add", "branch": "feat", "create": true})).await);
    assert_eq!((&mismatch["ok"], &mismatch["code"]), (&json!(false), &json!("WORKTREE_PROJECT_MISMATCH")));
    let large = parsed(&text_of_future(&tool, &ws, json!({"action": "snapshot", "confirm_large": true})).await);
    assert_eq!((&large["ok"], &large["code"]), (&json!(false), &json!("WORKTREE_LARGE_REPO_CONFIRM")));
    assert!(large["next"].as_str().unwrap().contains("confirm_large:true"), "{large}");
    let refused = parsed(&text_of_future(&tool, &ws, json!({"action": "remove", "path": "../s", "force": true})).await);
    assert_eq!((&refused["ok"], &refused["code"]), (&json!(false), &json!("WORKTREE_BUSY_JOBS")));
    assert_eq!(refused["error"], "This snapshot belongs to another session's turn; it is removed when that turn ends, or by a prune.");

    let seen = sessions.requests.lock().unwrap().clone();
    assert_eq!(seen.iter().map(|r| r["op"].as_str().unwrap()).collect::<Vec<_>>(), ["add", "snapshot", "remove-path"]);
    assert_eq!((&seen[0]["branch"], &seen[0]["create"]), (&json!("feat"), &json!(true)));
    assert!(seen[0]["startPoint"].as_str().is_some_and(|commit| commit.len() == 40), "{}", seen[0]);
    assert!(seen[0]["repoCommonDir"].as_str().is_some());
    assert_eq!((&seen[1]["confirmLarge"], &seen[1]["commit"]), (&json!(true), &seen[0]["startPoint"]));
    assert!(seen[1]["repoCommonDir"].as_str().is_some());
    assert_eq!(seen[2]["path"], json!(work.join("s").to_string_lossy()));
    assert_eq!(seen[2]["force"], true);
}

#[test]
fn the_lead_and_worker_definitions_differ_as_their_permissions_do() {
    let tool = WorktreeTool::new();
    let lead = tool.spec();
    let agent = tool.agent_spec().expect("agent spec");
    for spec in [lead, agent] {
        assert_eq!(spec.name, "worktree");
        assert_eq!(spec.input_schema["additionalProperties"], json!(false));
        assert_eq!(spec.input_schema["required"], json!(["action"]));
        assert!(spec.public, "a deferred tool is public");
    }
    assert_eq!(lead.input_schema["properties"]["action"]["enum"], json!(["enter", "return", "merge", "remove", "add", "snapshot", "list", "prune"]));
    assert_eq!(agent.input_schema["properties"]["action"]["enum"], json!(["list", "snapshot"]));
    let keys = |spec: &ToolSpec| -> Vec<String> { spec.input_schema["properties"].as_object().unwrap().keys().cloned().collect() };
    assert_eq!(keys(agent), ["action", "commit", "confirm_large", "repository"]);
    for key in ["session_id", "name", "branch", "create", "start_point", "carry", "commit", "path", "paths", "force", "dry_run", "confirm_large", "repository"]
    {
        assert!(keys(lead).contains(&key.to_owned()), "the Lead definition offers {key}");
    }
}

/// A session whose folder holds a repository reaches it with `repository` (what `git -C <dir> worktree …` reached before):
/// a worker snapshots the nested repository and the Lead lists and prunes that one; a prune outside any repository is
/// refused instead of running over every repository the store knows.
#[tokio::test]
async fn repository_scopes_an_operation_to_a_nested_repository_and_prune_never_widens() {
    let rig = rig();
    let parent = rig.ws.parent().unwrap().to_path_buf();
    let nested = rig.ws.file_name().unwrap().to_string_lossy().into_owned();
    let snap = parsed(&run(&rig, "worker", &parent, json!({"action": "snapshot", "repository": nested})).await);
    assert_eq!(snap["snapshot"], true, "{snap}");
    assert!(PathBuf::from(snap["path"].as_str().unwrap()).join("f.txt").exists());
    let listed = parsed(&run(&rig, "lead", &parent, json!({"action": "list", "repository": nested})).await);
    let rows = listed["worktrees"].as_array().unwrap();
    assert_eq!((&rows[0]["main"], &rows[0]["branch"]), (&json!(true), &json!("main")), "{listed}");
    assert!(rows.iter().any(|row| row["snapshot"] == true), "{listed}");
    for input in [json!({"action": "prune"}), json!({"action": "prune", "dry_run": true})] {
        let refused = run(&rig, "lead", &parent, input.clone()).await;
        assert!(refused.starts_with("error: worktree prune: ") && refused.ends_with(" is not a git repository"), "{input}: {refused}");
    }
    let dry = parsed(&run(&rig, "lead", &parent, json!({"action": "prune", "dry_run": true, "repository": nested})).await);
    assert_eq!((&dry["ok"], &dry["dryRun"]), (&json!(true), &json!(true)), "{dry}");
    let pruned = parsed(&run(&rig, "lead", &parent, json!({"action": "prune", "repository": nested})).await);
    assert_eq!(pruned["ok"], true, "{pruned}");
    assert_eq!(run(&rig, "lead", &rig.ws, json!({"action": "list", "repository": " "})).await, "error: repository must be a folder");
    assert_eq!(
        run(&rig, "lead", &rig.ws, json!({"action": "enter", "repository": nested})).await,
        "error: repository applies to action add, snapshot, list, prune, not enter"
    );
}
