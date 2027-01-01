//! The `project/*` methods against the Node recording (`fixtures/project-methods/golden.json`,
//! made by `benchmarks/rust-core/recorders/record-project-methods.mjs` from the real 1.4.5
//! functions over a fixture repository and data dir). Every recorded step is replayed through the
//! service's wire entry over real git and managed-worktree state (orphaned, dirty, unmerged,
//! retained, shared and live-owned worktrees; a session's own worktree), and must answer what Node
//! answered, with temp paths, commit ids, folder sizes and times masked the same way. Each
//! worktree/branch step also compares what it left behind: the managed folders that exist, the
//! local branches, the project folder's branch and tracked changes, and the files of `main`. The
//! test fails when a recorded step is never replayed.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests drive git and the disk directly")]

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::WindowRole;
use mixdog_core_api::call::WindowScope;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::service::DomainService;
use mixdog_core_base::support::testing;
use mixdog_mcp::permissions::PolicyIo;
use mixdog_protocol::Origin;
use mixdog_rt::CancellationToken;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::maintenance::SessionPlace;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::maintenance::ShellJob;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use mixdog_core_agents::agents::ConnectorCatalog;
use mixdog_core_session::project::connectors::ProjectConnectors;
use mixdog_core_session::project::service::ProjectService;
use mixdog_core_session::project::service::Registry;
use mixdog_core_session::session::worktree::LiveSessions;
use mixdog_core_session::session::worktree::worktree_tests::rig;

struct One(String);

#[async_trait]
impl Registry for One {
    async fn registered(&self, path: &str) -> Result<Option<String>, String> {
        Ok((path == self.0).then(|| self.0.clone()))
    }
}

struct Installed;

#[async_trait]
impl ConnectorCatalog for Installed {
    async fn installed(&self) -> Result<Vec<String>, String> {
        Ok(vec!["gmail".into(), "github".into(), "notion".into()])
    }
    async fn tool_names(&self, _: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn connector_of(&self, _: &str) -> Option<String> {
        None
    }
}

/// The sessions the store keeps (each retains its worktree); none is a favorite, archived or runs
/// a background job.
#[derive(Default)]
struct Sessions {
    stored: Mutex<HashSet<String>>,
}

#[async_trait]
impl SessionSource for Sessions {
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure> {
        Ok(self.stored.lock().unwrap().clone())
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

/// `{ ok }` or `{ error: { code, message, details } }`, as the recorder's `step` stored a throw.
/// Node's `details` are the refusal's own fields: the typed detail without its `type` tag.
fn answer(result: Result<Value, CoreError>) -> Value {
    match result {
        Ok(value) => json!({ "ok": value }),
        Err(CoreError::DomainError { code, message, detail, .. }) => {
            let details = match detail.map(|detail| serde_json::to_value(&*detail)) {
                Some(Ok(Value::Object(fields))) => {
                    let own: Map<String, Value> = fields.into_iter().filter(|(key, _)| key != "type").collect();
                    if own.is_empty() { Value::Null } else { Value::Object(own) }
                }
                _ => Value::Null,
            };
            json!({ "error": { "code": code.as_deref(), "message": message.as_deref(), "details": details } })
        }
        Err(other) => panic!("a failure Node has no counterpart for: {other:?}"),
    }
}

async fn service_over(rig: &mixdog_core_session::session::worktree::worktree_tests::Rig, repo: &str, dir: &std::path::Path) -> ProjectService {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let registry = Arc::new(One(repo.to_owned()));
    let connector_data = dir.join("connector-data");
    std::fs::create_dir_all(&connector_data).unwrap();
    let connectors = ProjectConnectors::new(registry.clone(), Arc::new(Installed), &connector_data, io);
    let review: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi> = Arc::new(mixdog_core_review::turn_review::testing::review_at(&rig.data));
    let ops = testing::scopes(dir, "project").await;
    let live: LiveSessions = Arc::new(HashSet::new);
    ProjectService::new(registry, rig.worktrees.clone(), rig.ws.clone(), Arc::new(Sessions::default()), live, connectors, review, ops)
}

async fn select_branch(service: &ProjectService, ops: &mut u64, input: Value) -> Value {
    *ops += 1;
    let params = testing::with_op(json!({ "input": input }), *ops);
    let mut request = testing::request("project/selectProjectBranch", params, Some(*ops));
    request.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    switched(service, request).await
}

/// `project/selectProjectBranch` refuses the input combinations that exclude each other with the guard's own text, creates a
/// branch in the Project folder, and answers `changed: false` when the branch asked for is already checked out.
#[tokio::test(flavor = "multi_thread")]
async fn selecting_a_project_branch_guards_its_input_and_creates_the_branch() {
    let rig = rig();
    let repo = rig.repo.to_string_lossy().into_owned();
    let dir = tempfile::tempdir().unwrap();
    let service = service_over(&rig, &repo, dir.path()).await;
    let mut n = 0;
    for (input, message) in [
        (json!({ "projectPath": repo, "detach": "abc1234", "branch": "topic" }), "detach excludes branch, create, remote and startPoint."),
        (json!({ "projectPath": repo, "branch": "topic", "create": true, "remote": true }), "create and remote are exclusive."),
        (json!({ "projectPath": repo, "branch": "topic", "startPoint": "main" }), "startPoint needs create."),
    ] {
        let refused = select_branch(&service, &mut n, input).await;
        assert_eq!(refused["error"]["message"], message, "{refused}");
    }
    let created = select_branch(&service, &mut n, json!({ "projectPath": repo, "branch": "topic", "create": true })).await;
    assert!(created.get("ok").is_some(), "{created}");
    let again = select_branch(&service, &mut n, json!({ "projectPath": repo, "branch": "topic" })).await;
    assert_eq!(again, json!({ "ok": { "branch": "topic", "changed": false } }));
}

/// A connector switch as `origin` (and, for a window, its scope) sends it: the same call `testing::request` builds, with the context of that connection.
fn switch_as(ops: &mut u64, origin: Origin, window: Option<WindowScope>, repo: &str, connector: &str, enabled: bool) -> CoreRequest {
    *ops += 1;
    let params = testing::with_op(json!({ "projectPath": repo, "connectorId": connector, "enabled": enabled }), *ops);
    let mut request = testing::request("project/setProjectConnectorEnabled", params, Some(*ops));
    request.ctx = CallContext::connection(ConnectionId(1), origin, CancellationToken::new()).with_window(window);
    request
}

async fn switched(service: &ProjectService, request: CoreRequest) -> Value {
    answer(match service.call(request).await {
        Ok(Reply::Value(value)) => Ok(value),
        Ok(_) => panic!("never subscribes"),
        Err(error) => Err(error),
    })
}

/// Widening what the bot may do (switching a connector on that is off) answers a desktop window as it answers a connection with no
/// window: Node's main process made the call without `noWiden`, and the window took its place. Only a relay origin is refused.
#[tokio::test(flavor = "multi_thread")]
async fn a_window_widens_a_project_connector_as_main_does() {
    let rig = rig();
    let repo = rig.repo.to_string_lossy().into_owned();
    let dir = tempfile::tempdir().unwrap();
    let service = service_over(&rig, &repo, dir.path()).await;
    let window = || Some(WindowScope { id: Arc::from("w-1"), role: WindowRole::Main });
    let mut n = 0;

    // Each connection kind widens from the same state: the connector off, then switched on.
    let mut answers = Vec::new();
    for (origin, scope) in [(Origin::Local, None), (Origin::Local, window())] {
        let off = switched(&service, switch_as(&mut n, Origin::Local, None, &repo, "gmail", false)).await;
        assert!(off.get("ok").is_some(), "switching off: {off}");
        let on = switched(&service, switch_as(&mut n, origin, scope, &repo, "gmail", true)).await;
        assert!(on.get("ok").is_some(), "a local connection widens: {on}");
        answers.push(on);
    }
    assert_eq!(answers[1], answers[0], "the window's answer is the answer of a connection with no window");

    let off = switched(&service, switch_as(&mut n, Origin::Local, None, &repo, "gmail", false)).await;
    assert!(off.get("ok").is_some(), "{off}");
    let relayed = switched(&service, switch_as(&mut n, Origin::Relay, None, &repo, "gmail", true)).await;
    assert!(relayed.get("error").is_some(), "a relay origin cannot widen: {relayed}");
}

/// Settings → Worktrees over a worktree the cleanup took: listed as `retired`, kept, made again at once, and given up with its branch
/// left alone.
#[tokio::test(flavor = "multi_thread")]
async fn a_retired_worktree_is_listed_kept_made_again_and_given_up() {
    use mixdog_core_session::session::worktree::worktree_tests::enter;
    use mixdog_core_session::session::worktree::worktree_tests::git;
    use mixdog_core_session::session::worktree::worktree_tests::run;
    use mixdog_scm::worktree::registry::Retired;
    let rig = rig();
    let repo = rig.repo.to_string_lossy().into_owned();
    let dir = tempfile::tempdir().unwrap();
    let service = service_over(&rig, &repo, dir.path()).await;
    let entered = run(&rig, enter("feat", "c1")).await.unwrap();
    let menu = call_project(&service, testing::request("project/getProjectBranchMenu", json!({ "input": { "projectPath": repo } }), None)).await.unwrap();
    assert_eq!(menu["acceptsNewWorktree"], true);
    let held = menu["occupancy"].as_array().unwrap().iter().find(|row| row["branch"] == "feat").unwrap();
    assert_eq!((&held["kind"], &held["inUse"]), (&json!("session"), &json!(false)));
    let id = entered["workspace"]["worktreeId"].as_str().unwrap().to_owned();
    let cancel = CancellationToken::new();
    let take = async || {
        let record = rig.worktrees.record(&cancel, &id).await.unwrap().unwrap();
        git(&rig.repo, &["worktree", "remove", "--force", "--force", &record.path]);
        let head = git(&rig.repo, &["rev-parse", "feat"]);
        let entry = Retired { record, branch: "feat".into(), head, retired_at: 1, installed: Vec::new(), links: Vec::new(), attempt: None, saved: None };
        rig.worktrees.registry().retire(entry).unwrap();
    };
    take().await;
    let mut op = 0;
    let mut call = async |method: &'static str, input: Value| {
        op += 1;
        let request = testing::request(method, testing::with_op(json!({ "input": input }), op), Some(op));
        call_project(&service, request).await
    };
    let kept = call("project/keepWorktree", json!({ "entryId": id, "kept": true })).await.unwrap();
    assert_eq!(kept, json!({ "entryId": id, "kept": true }));
    let rows = call_project(&service, testing::request("project/listWorktrees", json!({}), None)).await.unwrap();
    assert_eq!((&rows[0]["id"], &rows[0]["state"], &rows[0]["pinned"], &rows[0]["retiredAt"]), (&json!(id), &json!("retired"), &json!(true), &json!(1)));
    let made = call("project/restoreWorktree", json!({ "entryId": id })).await.unwrap();
    assert_eq!((&made["restored"], &made["entryId"]), (&json!(true), &json!(id)));
    assert!(std::path::Path::new(made["path"].as_str().unwrap()).join("f.txt").exists());
    assert!(call("project/restoreWorktree", json!({ "entryId": id })).await.is_err(), "it stands");

    take().await;
    // As a restore that runs holds it.
    let held = rig.ws.hold_project_folder(made["path"].as_str().unwrap()).unwrap();
    assert!(call("project/deleteWorktree", json!({ "entryId": id })).await.is_err(), "not reported done while it is made again");
    drop(held);
    let gone = call("project/deleteWorktree", json!({ "entryId": id })).await.unwrap();
    assert_eq!(gone["removed"]["removed"], true);
    assert!(rig.worktrees.retired_entry_of(&id, &cancel).await.unwrap().is_none());
    git(&rig.repo, &["rev-parse", "--verify", "refs/heads/feat"]);
}

struct Registered(Vec<String>);

#[async_trait]
impl Registry for Registered {
    async fn registered(&self, path: &str) -> Result<Option<String>, String> {
        Ok(self.0.iter().find(|entry| entry.as_str() == path).cloned())
    }
}

async fn service_over_projects(
    rig: &mixdog_core_session::session::worktree::worktree_tests::Rig,
    repos: Vec<String>,
    review: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>,
    dir: &std::path::Path,
) -> ProjectService {
    let tokens = mixdog_rt::testing::tokens();
    let io = PolicyIo { maintenance: tokens.maintenance_io, interactive: tokens.interactive_io, durability: tokens.durability_io };
    let registry: Arc<dyn Registry> = Arc::new(Registered(repos));
    let connector_data = dir.join("connector-data");
    std::fs::create_dir_all(&connector_data).unwrap();
    let connectors = ProjectConnectors::new(registry.clone(), Arc::new(Installed), &connector_data, io);
    let ops = testing::scopes(dir, "project").await;
    let live: LiveSessions = Arc::new(HashSet::new);
    ProjectService::new(registry, rig.worktrees.clone(), rig.ws.clone(), Arc::new(Sessions::default()), live, connectors, review, ops)
}

async fn call_project(service: &ProjectService, request: CoreRequest) -> Result<Value, CoreError> {
    match service.call(request).await? {
        Reply::Value(value) => Ok(value),
        Reply::Subscribe(_) => panic!("never subscribes"),
    }
}

fn clear_undo_request(usage: &Value, op: u64) -> CoreRequest {
    let params = json!({
        "projectPath": usage["projectPath"],
        "expectedRepositoryRoot": usage["repositoryRoot"],
        "expectedBytes": usage["bytes"],
    });
    let mut req = testing::request("project/clearProjectUndoSnapshots", testing::with_op(params, op), Some(op));
    req.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    req
}

fn shadow_dirs(data: &std::path::Path) -> Vec<std::path::PathBuf> {
    let root = data.join("turn-worktree-snapshots-v1");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return Vec::new();
    };
    let mut dirs: Vec<std::path::PathBuf> = entries.flatten().map(|entry| entry.path()).filter(|path| path.is_dir()).collect();
    dirs.sort();
    dirs
}

async fn seed_project_shadow(review: &mixdog_core_review::turn_review::TurnReview, repo: &std::path::Path, session: &str, checkpoint: &str) {
    use mixdog_core_api::turn_review::TurnOpen;
    use mixdog_core_api::turn_review::TurnReviewApi;

    let repo_text = repo.to_string_lossy().into_owned();
    std::fs::write(repo.join("snapshot-seed.txt"), vec![b's'; 4096]).unwrap();
    let token = review.begin_turn(&repo_text, session, TurnOpen { checkpoint_id: checkpoint.to_owned() }).await.expect("turn opens");
    assert!(review.complete_turn(session, Some(&token)).await, "turn seals");
    mixdog_core_review::turn_review::testing::start_capture_done(review, session).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn project_undo_snapshot_usage_and_explicit_cleanup_only_clears_target_project() {
    use mixdog_core_review::turn_review::testing::review_at;
    use mixdog_core_session::session::worktree::worktree_tests::repo_with_one_commit;

    let rig = rig();
    let repo = rig.repo.to_string_lossy().into_owned();
    let sibling_parent = rig._dir.path().join("sibling-parent");
    std::fs::create_dir_all(&sibling_parent).unwrap();
    let sibling = repo_with_one_commit(&sibling_parent);
    let sibling_text = sibling.to_string_lossy().into_owned();
    let plain_dir = rig._dir.path().join("plain-registered");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let plain_text = plain_dir.to_string_lossy().into_owned();
    let unregistered = rig._dir.path().join("unregistered").to_string_lossy().into_owned();

    let review = Arc::new(review_at(&rig.data));
    seed_project_shadow(&review, &rig.repo, "s-target", "cp-target").await;
    seed_project_shadow(&review, &sibling, "s-sibling", "cp-sibling").await;
    assert_eq!(shadow_dirs(&rig.data).len(), 2, "both temporary projects produced shadow repos");

    let head_before = std::fs::read(rig.repo.join(".git").join("HEAD")).unwrap();
    let file_before = std::fs::read(rig.repo.join("f.txt")).unwrap();

    let dir = tempfile::tempdir().unwrap();
    let service = service_over_projects(&rig, vec![repo.clone(), sibling_text.clone(), plain_text.clone()], review.clone(), dir.path()).await;

    let mut read_target = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": repo }), None);
    read_target.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let usage = call_project(&service, read_target).await.expect("getProjectUndoSnapshots succeeds");
    assert_eq!(usage["projectPath"], repo);
    assert!(usage["repositoryRoot"].as_str().is_some_and(|root| !root.is_empty()), "{usage}");
    assert_eq!(usage["exists"], true);
    assert!(usage["bytes"].as_u64().expect("bytes is u64") > 0, "{usage}");
    assert_eq!(usage["busy"], false);
    assert_eq!(usage["canClear"], true);

    let mut read_unregistered = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": unregistered }), None);
    read_unregistered.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let err = call_project(&service, read_unregistered).await.expect_err("unregistered project is refused");
    assert!(
        matches!(&err, CoreError::DomainError { code, .. } if code.as_deref() == Some("WORKTREE_PROJECT_UNKNOWN")),
        "expected WORKTREE_PROJECT_UNKNOWN, got {err:?}"
    );

    let mut stale = usage.clone();
    stale["bytes"] = json!(usage["bytes"].as_u64().unwrap() + 1);
    call_project(&service, clear_undo_request(&stale, 1)).await.expect_err("changed size needs a new confirmation");
    assert_eq!(shadow_dirs(&rig.data).len(), 2);
    let cleared = call_project(&service, clear_undo_request(&usage, 2)).await.expect("clearProjectUndoSnapshots succeeds");
    assert_eq!(cleared["cleared"], true);
    assert!(cleared["freedBytes"].as_u64().expect("freedBytes is u64") > 0, "{cleared}");
    assert_eq!(cleared["remainingBytes"], 0);

    assert_eq!(shadow_dirs(&rig.data).len(), 1, "only target project shadow repo is removed; sibling stays");
    assert_eq!(std::fs::read(rig.repo.join(".git").join("HEAD")).unwrap(), head_before, "user .git untouched");
    assert_eq!(std::fs::read(rig.repo.join("f.txt")).unwrap(), file_before, "user files untouched");

    let mut read_after = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": repo }), None);
    read_after.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let after = call_project(&service, read_after).await.expect("getProjectUndoSnapshots after clear");
    assert_eq!(after["projectPath"], repo);
    assert!(after["repositoryRoot"].as_str().is_some_and(|root| !root.is_empty()), "{after}");
    assert_eq!(after["exists"], false);
    assert_eq!(after["bytes"], 0);
    assert_eq!(after["busy"], false);
    assert_eq!(after["canClear"], false);

    let mut read_sibling = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": sibling_text }), None);
    read_sibling.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let sibling_usage = call_project(&service, read_sibling).await.expect("sibling getProjectUndoSnapshots");
    assert_eq!(sibling_usage["projectPath"], sibling_text);
    assert_eq!(sibling_usage["exists"], true);
    assert!(sibling_usage["bytes"].as_u64().unwrap_or(0) > 0, "{sibling_usage}");

    let noop = call_project(&service, clear_undo_request(&usage, 3)).await.expect("second clear is an idempotent no-op");
    assert_eq!(noop["cleared"], false);
    assert_eq!(noop["freedBytes"], 0);
    assert_eq!(noop["remainingBytes"], 0);

    let plain = json!({ "projectPath": plain_text, "repositoryRoot": plain_text, "bytes": 0 });
    let non_git_err = call_project(&service, clear_undo_request(&plain, 4)).await.expect_err("non-git project clear must refuse as unavailable");
    assert!(
        matches!(&non_git_err, CoreError::DomainError { code, .. } if code.as_deref() == Some("WORKTREE_UNSUPPORTED_REPO")),
        "expected WORKTREE_UNSUPPORTED_REPO, got {non_git_err:?}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn project_undo_snapshot_clear_never_follows_a_disappeared_checkout_to_its_parent() {
    use mixdog_core_review::turn_review::testing::review_at;
    use mixdog_core_session::session::worktree::worktree_tests::repo_with_one_commit;

    let rig = rig();
    let review = Arc::new(review_at(&rig.data));
    seed_project_shadow(&review, &rig.repo, "s-parent", "cp-parent").await;
    let nested = repo_with_one_commit(&rig.repo);
    let path = nested.to_string_lossy().into_owned();
    seed_project_shadow(&review, &nested, "s-nested", "cp-nested").await;
    let dirs = shadow_dirs(&rig.data);
    assert_eq!(dirs.len(), 2);
    let dir = tempfile::tempdir().unwrap();
    let service = service_over_projects(&rig, vec![path.clone()], review, dir.path()).await;
    let read = || {
        let mut req = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": path }), None);
        req.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
        call_project(&service, req)
    };
    let mut confirmed = read().await.unwrap();
    assert_eq!(confirmed["canClear"], true);
    std::fs::rename(nested.join(".git"), rig._dir.path().join("detached-git")).unwrap();
    let parent = read().await.unwrap();
    assert_eq!(parent["canClear"], true);
    assert_ne!(confirmed["repositoryRoot"], parent["repositoryRoot"]);
    // A matching byte count must not substitute for the confirmed checkout.
    confirmed["bytes"] = parent["bytes"].clone();
    call_project(&service, clear_undo_request(&confirmed, 1)).await.expect_err("the parent was not confirmed");
    assert_eq!(shadow_dirs(&rig.data), dirs);
    assert_eq!(read().await.unwrap(), parent);
}

#[tokio::test(flavor = "multi_thread")]
async fn project_undo_snapshot_cleanup_refuses_while_work_is_active_in_project() {
    use mixdog_core_api::turn_review::TurnOpen;
    use mixdog_core_api::turn_review::TurnReviewApi;
    use mixdog_core_review::turn_review::testing::review_at;
    use mixdog_core_session::session::worktree::LiveSession;

    let rig = rig();
    let repo = rig.repo.to_string_lossy().into_owned();
    let review = Arc::new(review_at(&rig.data));
    seed_project_shadow(&review, &rig.repo, "lead", "cp-1").await;
    let before_dirs = shadow_dirs(&rig.data);
    assert_eq!(before_dirs.len(), 1, "temporary project has one shadow repo");

    rig.state.lock().unwrap().live.push(LiveSession { id: "lead".into(), cwd: Some(repo.clone()), active: true, closed: false, ..LiveSession::default() });
    let active_token = review.begin_turn(&repo, "lead", TurnOpen { checkpoint_id: "cp-active".into() }).await.expect("active turn opens");

    let dir = tempfile::tempdir().unwrap();
    let service = service_over_projects(&rig, vec![repo.clone()], review.clone(), dir.path()).await;

    let mut read_busy = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": repo }), None);
    read_busy.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let usage = call_project(&service, read_busy).await.expect("getProjectUndoSnapshots succeeds while busy");
    assert!(usage["repositoryRoot"].as_str().is_some_and(|root| !root.is_empty()), "{usage}");
    assert_eq!(usage["exists"], true);
    assert!(usage["bytes"].as_u64().expect("bytes is u64") > 0, "{usage}");
    assert_eq!(usage["busy"], true);
    assert_eq!(usage["canClear"], false);

    let refused = call_project(&service, clear_undo_request(&usage, 1)).await.expect_err("cleanup must refuse while work is active");
    assert!(
        matches!(&refused, CoreError::DomainError { code, .. } if code.as_deref() == Some("WORKTREE_BUSY_JOBS")),
        "expected WORKTREE_BUSY_JOBS, got {refused:?}"
    );
    assert_eq!(shadow_dirs(&rig.data), before_dirs, "shadow repo remains intact after busy refusal");

    // Even when workspace session activity clears, an unsealed turn in TurnReview still blocks cleanup.
    rig.state.lock().unwrap().live.clear();
    let refused_unsealed = call_project(&service, clear_undo_request(&usage, 2)).await.expect_err("cleanup must refuse while turn is unsealed");
    assert!(
        matches!(&refused_unsealed, CoreError::DomainError { code, .. } if code.as_deref() == Some("WORKTREE_BUSY_JOBS")),
        "expected WORKTREE_BUSY_JOBS, got {refused_unsealed:?}"
    );
    assert_eq!(shadow_dirs(&rig.data), before_dirs, "shadow repo remains intact while turn is unsealed");

    assert!(review.complete_turn("lead", Some(&active_token)).await, "active turn seals cleanly");
    mixdog_core_review::turn_review::testing::start_capture_done(&review, "lead").await;
    let mut read_idle = testing::request("project/getProjectUndoSnapshots", json!({ "projectPath": repo }), None);
    read_idle.ctx = CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new());
    let idle = call_project(&service, read_idle).await.expect("getProjectUndoSnapshots after seal");
    assert_eq!(idle["busy"], false);
    assert_eq!(idle["canClear"], true);
}
