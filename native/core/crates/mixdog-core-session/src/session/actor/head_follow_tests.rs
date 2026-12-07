// A HEAD written outside the session (`git switch`, a branch rename, a detach): the checkout's watch wakes every session of its
// repository, which reads its live workspace again, so the branch the island and the sidebar show is the new one.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_ports::ports::threads::Section;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;

use crate::eventually_on;
use crate::session::SessionDirectory;
use crate::session::testing::Rig;
use crate::session::worktree::LiveWorkspace;

/// The live workspace of a rig session: the branch the checkout's HEAD file names, as `getLiveWorkspace` reads it.
struct HeadFile(PathBuf);

#[async_trait]
impl LiveWorkspace for HeadFile {
    async fn live(&self, _session: &str) -> Option<Value> {
        let text = std::fs::read_to_string(self.0.join(".git/HEAD")).ok()?;
        let branch = text.trim().strip_prefix("ref: refs/heads/")?.to_owned();
        Some(json!({ "branch": branch }))
    }
}

/// A live workspace whose reads stay open until `answer` is cancelled, then name the Project folder's branch as a read that
/// began before the session entered its worktree saw it.
struct HeldRead {
    started: AtomicUsize,
    answered: AtomicUsize,
    answer: CancellationToken,
    /// Woken as a read starts and as it answers.
    moved: tokio::sync::Notify,
}

#[async_trait]
impl LiveWorkspace for HeldRead {
    async fn live(&self, _session: &str) -> Option<Value> {
        self.started.fetch_add(1, SeqCst);
        self.moved.notify_waiters();
        self.answer.cancelled().await;
        self.answered.fetch_add(1, SeqCst);
        self.moved.notify_waiters();
        Some(json!({ "branch": "main", "revision": 0, "transition": { "state": "provisioning" } }))
    }
}

#[tokio::test]
async fn a_workspace_read_held_across_a_producer_publish_does_not_replace_it() {
    let rig = Rig::new();
    let held =
        Arc::new(HeldRead { started: AtomicUsize::new(0), answered: AtomicUsize::new(0), answer: CancellationToken::new(), moved: tokio::sync::Notify::new() });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.live_workspace = held.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    // No `cwd`: the load's read is the only one, and no HEAD is followed.
    directory.create_with_id(ThreadId::from("sess_held_read"), Default::default(), json!({})).await.expect("create");
    let handle = directory.open_handle(&ThreadId::from("sess_held_read"), &mixdog_core_api::call::CallContext::internal("test")).await.expect("opened");
    eventually_on!(&[&held.moved], || (held.started.load(SeqCst) == 1).then_some(())).await;

    let settled = json!({ "branch": "topic", "worktreeId": "wt_1", "revision": 1 });
    handle.set_section(Section::Workspace(Some(settled.clone()))).await.expect("published");
    let shown = || serde_json::to_value(&handle.cell.view.load_full().state).unwrap()["workspace"].clone();
    eventually_on!(&[&handle.cell.stepped], || (shown() == settled).then_some(())).await;

    held.answer.cancel();
    // The read's answer has been taken by the actor once the read ended and the actor holds no job's answer untaken.
    let taken = || held.answered.load(SeqCst) == 1 && handle.cell.jobs_settled.load(SeqCst);
    eventually_on!(&[&held.moved, &handle.cell.stepped], || taken().then_some(())).await;
    assert_eq!(shown(), settled, "the read begun before the publish does not replace it");
    assert_eq!(held.started.load(SeqCst), 1, "nothing read the workspace again");
}

async fn open(directory: &SessionDirectory, id: &str, cwd: &Path) -> Arc<crate::session::SessionHandle> {
    let header = json!({ "cwd": cwd.to_string_lossy() }).as_object().cloned().expect("header");
    directory.create_with_id(ThreadId::from(id), header, json!({})).await.expect("create");
    directory.open_handle(&ThreadId::from(id), &mixdog_core_api::call::CallContext::internal("test")).await.expect("opened")
}

async fn branch_of(handle: &crate::session::SessionHandle, expected: &str) -> bool {
    mixdog_rt::time::timeout(Duration::from_secs(8), async {
        loop {
            let notified = handle.cell.stepped.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let state = serde_json::to_value(&handle.cell.view.load_full().state).unwrap();
            if state["workspace"]["branch"] == json!(expected) {
                return;
            }
            notified.await;
        }
    })
    .await
    .is_ok()
}

#[tokio::test]
async fn a_branch_switched_outside_the_app_reaches_every_session_of_the_repository() {
    let repo = tempfile::tempdir().unwrap();
    let git = repo.path().join(".git");
    std::fs::create_dir_all(git.join("refs/heads")).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let inner = repo.path().join("pkg");
    std::fs::create_dir_all(&inner).unwrap();

    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.live_workspace = Arc::new(HeadFile(repo.path().to_path_buf()));
    let directory = SessionDirectory::new(Arc::new(deps));
    let first = open(&directory, "sess_head_a", repo.path()).await;
    let second = open(&directory, "sess_head_b", &inner).await;
    assert!(branch_of(&first, "main").await && branch_of(&second, "main").await, "the load's own read");

    // What `git switch topic` leaves: the new HEAD written to HEAD.lock and renamed over HEAD.
    std::fs::write(git.join("HEAD.lock"), "ref: refs/heads/topic\n").unwrap();
    std::fs::rename(git.join("HEAD.lock"), git.join("HEAD")).unwrap();
    assert!(branch_of(&first, "topic").await, "the session in the repository root names the new branch");
    assert!(branch_of(&second, "topic").await, "the session in a folder of it names it too");
}

struct NoTracked;

#[async_trait]
impl mixdog_workspace::zip::TrackedFiles for NoTracked {
    async fn files(&self, _: &Path, _: &CancellationToken) -> Option<Vec<String>> {
        None
    }
    async fn ignored(&self, _: &Path, _: &CancellationToken) -> Option<u64> {
        None
    }
}

/// Issue #518: deleting a project must close every directory handle we hold under it
/// (session HEAD watches, `fs/watch`, and search-index watches) before `project/delete` answers,
/// so Windows can immediately rename the folder while the session remains loaded.
#[tokio::test(flavor = "multi_thread")]
#[allow(clippy::disallowed_methods, reason = "test fixture setup and Windows directory rename assertion")]
async fn project_delete_releases_watches_so_folder_can_be_renamed() {
    use mixdog_core_api::call::{CallContext, CoreRequest, Reply};
    use mixdog_core_api::domain::mock::MockProcessManager;
    use mixdog_core_api::ids::{ConnectionId, Method};
    use mixdog_core_api::mock::{FeedTap, MockLimits, MockScopedFeeds};
    use mixdog_core_api::service::DomainService;
    use mixdog_workspace::lanes::Lanes;
    use mixdog_workspace::release::FolderReleases;
    use mixdog_workspace::service::{Deps, WorkspaceService};

    let tmp = tempfile::tempdir().unwrap();
    // The registry holds the real path: macOS hands out a temp folder behind a symlink.
    let project = mixdog_workspace::pathguard::canonical(tmp.path()).unwrap().join("proj");
    let git = project.join(".git");
    std::fs::create_dir_all(git.join("refs/heads")).unwrap();
    std::fs::write(git.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(project.join("readme.txt"), "hello").unwrap();

    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.live_workspace = Arc::new(HeadFile(project.clone()));
    let directory = SessionDirectory::new(Arc::new(deps));

    let releases = FolderReleases::new();
    releases.add(directory.head_release());
    let tokens = mixdog_rt::testing::tokens();
    let feeds = Arc::new(MockScopedFeeds::new(MockLimits::default()));
    let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &tmp.path().join("core.sqlite")).unwrap();
    let workspace = WorkspaceService::new(Deps {
        lanes: Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk },
        feeds: feeds.clone(),
        processes: Arc::new(MockProcessManager::default()),
        tracked: Arc::new(NoTracked),
        state,
        recovery_dir: tmp.path().join("recovery"),
        user_data_dir: tmp.path().join("userData"),
        sources: Vec::new(),
        code_graph: None,
        turn_review: None,
        releases: releases.clone(),
        upload_chunk_bytes: mixdog_app_protocol::limits::Limits::default().max_blob_put_chunk_bytes,
        secret_folders: Vec::new(),
    })
    .unwrap();

    let call = |method: &'static str, params: Value| {
        let workspace = workspace.clone();
        async move {
            let ctx = CallContext::connection(ConnectionId(7), mixdog_protocol::Origin::Local, CancellationToken::new());
            workspace.call(CoreRequest { method: Method(method), params, op: None, ctx }).await
        }
    };

    // 1. Register the project and open a loaded session that follows its HEAD.
    let project_str = project.to_string_lossy().into_owned();
    let Reply::Value(_) = call("project/create", json!({ "path": project_str })).await.unwrap() else {
        panic!("project/create answers with value");
    };
    let handle = open(&directory, "sess_issue_518", &project).await;
    assert!(branch_of(&handle, "main").await, "session loaded and read initial branch");
    // Prove the session's HEAD watch is actually armed before deleting the project.
    std::fs::write(git.join("HEAD.lock"), "ref: refs/heads/topic\n").unwrap();
    std::fs::rename(git.join("HEAD.lock"), git.join("HEAD")).unwrap();
    assert!(branch_of(&handle, "topic").await, "session HEAD watch is live before project/delete");

    // 2. Open an `fs/watch` subscription and a `search/start` index watch on the project folder.
    let Reply::Subscribe(watch_sub) = call("fs/watch", json!({ "watchId": "project-1", "path": project_str, "recursive": true })).await.unwrap() else {
        panic!("fs/watch answers with subscribe");
    };
    let watch_feed = feeds.find(&watch_sub.feed.feed_id()).expect("fs watch feed created");
    let tap = FeedTap::attach(&watch_feed);
    let Reply::Subscribe(_) = call("search/start", json!({ "sessionId": "search-1", "roots": [project_str] })).await.unwrap() else {
        panic!("search/start answers with subscribe");
    };
    assert!(workspace.open_os_watches() > 0, "workspace holds OS watches before project/delete");

    // A folder that is no project removes nothing: what the projects under it hold stays.
    let Reply::Value(parent) = call("project/delete", json!({ "path": tmp.path().to_string_lossy() })).await.unwrap() else {
        panic!("project/delete answers with value");
    };
    assert_eq!(parent["removed"], json!(false));
    assert!(workspace.open_os_watches() > 0, "the watches of the project under a folder that is no project stay");
    assert!(mixdog_scm::head_watch::HeadWatchers::shared().open_watches() > 0, "and so does its session's HEAD watch");

    // 3. Remove the project while the session stays loaded and watches are open.
    let Reply::Value(deleted) = call("project/delete", json!({ "path": project_str })).await.unwrap() else {
        panic!("project/delete answers with value");
    };
    assert_eq!(deleted["removed"], json!(true));
    assert!(deleted.get("releaseFailures").is_none(), "no release hook failed: {deleted}");

    // 4. Nothing of ours is open under the folder, on any platform; on Windows that is what lets it be renamed at once.
    assert_eq!(workspace.open_os_watches(), 0, "all workspace OS watches under the removed project are closed");
    assert_eq!(mixdog_scm::head_watch::HeadWatchers::shared().open_watches(), 0, "the loaded session's HEAD watch is closed");
    let renamed = tmp.path().join("proj-renamed");
    std::fs::rename(&project, &renamed).expect("folder must be renameable immediately after project/delete");

    // 5. The `fs/watch` client is told via `fs/changed` kind `lost`.
    let lost = |f: &Value| f["method"] == "fs/changed" && f["params"]["watchId"] == "project-1" && f["params"]["kind"] == "lost";
    let frames = mixdog_rt::time::timeout(Duration::from_secs(8), tap.notifications_until(|seen| seen.iter().any(lost)))
        .await
        .expect("the watch's client is told that it was lost");
    assert!(frames.iter().any(lost));

    // 6. The folder a project again, the session still loaded follows its HEAD again.
    assert!(directory.handle(&ThreadId::from("sess_issue_518")).is_some(), "session remains loaded");
    std::fs::rename(&renamed, &project).expect("rename back");
    let Reply::Value(_) = call("project/create", json!({ "path": project_str })).await.unwrap() else {
        panic!("re-adding project succeeds");
    };
    std::fs::write(git.join("HEAD.lock"), "ref: refs/heads/again\n").unwrap();
    std::fs::rename(git.join("HEAD.lock"), git.join("HEAD")).unwrap();
    assert!(branch_of(&handle, "again").await, "a branch switched after the folder was added again reaches the session");
    // The follow's own first read could have shown that one: a second switch is seen only through its watch.
    std::fs::write(git.join("HEAD.lock"), "ref: refs/heads/once-more\n").unwrap();
    std::fs::rename(git.join("HEAD.lock"), git.join("HEAD")).unwrap();
    assert!(branch_of(&handle, "once-more").await, "and so does the next one");
}
