use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::feed::ScopedFeed;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::mock::FeedTap;
use mixdog_core_api::mock::MockFeed;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::mock::MockScopedFeeds;
use mixdog_core_api::mock::epoch;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_core_base::state::StateRuntime;
use mixdog_core_base::state::empty_view;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_scm::service::FeatureGate;
use mixdog_scm::service::ScmService;
use mixdog_scm::service::ThreadWorktrees;
use mixdog_scm::worktree::review_bases::CapturedBases;
use mixdog_tools::fs::EditTool;
use mixdog_tools::fs::ReadState;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::disk::LaneDisk;
use super::ports::ReviewDisk;
use super::ports::ReviewGit;
use super::scm_ports::ScmGit;
use super::scm_ports::ScmWorktrees;
use super::seams::follow_read_state;
use super::service::Config;
use super::service::TurnReview;
use super::shadow::ShadowRepos;

struct Open;

#[async_trait]
impl FeatureGate for Open {
    async fn github_enabled(&self) -> bool {
        true
    }
}

struct NoHeaders;

#[async_trait]
impl ThreadWorktrees for NoHeaders {
    async fn cwd(&self, _: &ThreadId) -> Result<Option<String>, CoreError> {
        Ok(None)
    }
}

/// The real turn review over real Git and real tools, and the scm service that publishes its signal through the core's own
/// publisher (`StateRuntime`: the feed state that numbers and encodes each section notification on the app feed).
struct World {
    review: TurnReview,
    shadow: Arc<ShadowRepos>,
    app: Arc<MockFeed>,
    state: Arc<ReadState>,
    processes: Arc<mixdog_spawn::LocalProcessManager>,
    // The scm service (and so its listener on the review).
    _service: Arc<ScmService>,
}

fn world(data: &Path) -> World {
    let tokens = mixdog_rt::testing::tokens();
    let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let scm = mixdog_scm::engine::Scm::new(processes.clone(), tokens.maintenance_io, data.join("scm-scratch"));
    let disk: Arc<dyn ReviewDisk> = Arc::new(LaneDisk::new(tokens));
    let git: Arc<dyn ReviewGit> = Arc::new(ScmGit::new(scm.clone()));
    let shadow = Arc::new(ShadowRepos::new(data.join("turn-worktree-snapshots-v1"), git.clone(), disk.clone()));
    let review = TurnReview::new(
        Config::default(),
        tokens.cpu_interactive,
        data,
        disk,
        git,
        Arc::new(ScmWorktrees::new(shadow.clone())),
        Arc::new(CapturedBases::new()),
    );
    // The composition root's wiring of the tools' read state to the review.
    let state = Arc::new(ReadState::new(None));
    follow_read_state(Arc::new(review.clone()), &state);
    let (id, at) = (FeedId::from("app"), epoch(1));
    let app = Arc::new(MockFeed::new(id.clone(), at.clone(), empty_view(&id, &at), MockLimits::default()));
    let runtime = StateRuntime::new(app.clone());
    let service = ScmService::new(
        scm,
        Arc::new(MockScopedFeeds::new(MockLimits::default())),
        runtime.publisher.clone(),
        Arc::new(Open),
        Arc::new(review.clone()),
        Arc::new(NoHeaders),
    );
    World { review, shadow, app, state, processes, _service: service }
}

fn context(world: &World, cwd: &Path, session: &str, call: usize) -> ToolContext {
    let tokens = mixdog_rt::testing::tokens();
    ToolContext {
        call_id: ToolCallId::from(format!("call-{call}")),
        thread_id: ThreadId::from(session),
        turn_id: TurnId::from("r"),
        tool: "fs".into(),
        cwd: AbsPath::new(cwd.to_owned()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        processes: world.processes.clone(),
        options: Default::default(),
        review: Some(Arc::new(world.review.clone())),
    }
}

/// A file edited through the real edit tool inside a turn of a Git workspace tells clients to read the review again: the core's own
/// listeners are called, and one `reviewDiff` section frame reaches an attached app feed. Once the turn is completed, its change is
/// listed, undone and applied again, file contents and all, each answering the revision the next must name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a real directory and a real git")]
async fn an_edit_inside_a_turn_of_a_git_workspace_is_signalled_then_listed_undone_and_applied_again() {
    let dir = tempfile::tempdir().unwrap();
    // The path a person names: the canonical one without Windows' verbatim prefix, which the write guard reads as a share.
    let workspace = std::path::PathBuf::from(dir.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\")).join("ws");
    super::tests::copy_tree(&super::tests::plain_empty_git_repo_template().join("repo"), &workspace);
    std::fs::write(workspace.join("a.txt"), "one\ntwo\n").unwrap();
    let world = world(&dir.path().join("data"));
    let feed: Arc<dyn ScopedFeed> = world.app.clone();
    let tap = FeedTap::attach(&feed);
    let called = Arc::new(AtomicUsize::new(0));
    let counted = called.clone();
    let _stop = world.review.on_review_changed(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    let cwd = workspace.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    let token = world.review.begin_turn(&cwd, "s1", mixdog_core_api::turn_review::TurnOpen { checkpoint_id: "c1".into() }).await.expect("a turn");
    let ctx = context(&world, &workspace, "s1", 1);
    let outcome = EditTool::new()
        .with_state(world.state.clone())
        .call(&ctx, serde_json::json!({ "file_path": workspace.join("a.txt"), "old_string": "one", "new_string": "uno" }))
        .await;
    assert!(outcome.is_ok(), "{outcome:?}");
    world.review.review_signal_settled().await;
    assert_eq!(std::fs::read_to_string(workspace.join("a.txt")).unwrap(), "uno\ntwo\n");
    assert!(called.load(Ordering::SeqCst) >= 1, "the edit raised no review signal");
    let frames = tap.notifications_until(|seen| seen.iter().any(|frame| frame.to_string().contains("reviewDiff"))).await;
    assert!(frames.iter().any(|frame| frame.to_string().contains("reviewDiff")), "{frames:?}");

    let file = workspace.join("a.txt");
    assert!(world.review.complete_turn("s1", Some(&token)).await);

    let read = mixdog_core_api::turn_review::ChangesRead { checkpoint_id: "c1".into(), patch: false, file: None };
    let listed = world.review.turn_changes("s1", read).await.unwrap();
    assert!(serde_json::Value::Object(listed.clone()).to_string().contains("a.txt"), "{listed:?}");
    let revision = listed["revision"].as_f64().expect("a revision");

    let undone = world.review.revert_turn_changes("s1", "c1", None, revision).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "one\ntwo\n", "the turn's edit is undone");
    let revision = undone["revision"].as_f64().expect("the undo answers the next revision");
    world.review.reapply_turn_changes("s1", "c1", None, revision).await.unwrap();
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "uno\ntwo\n", "the turn's edit is applied again");
}

/// Undoing a turn's `edit` delete and move puts the deleted file back byte for byte and the moved file back at its source.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup: a real directory and a real git")]
async fn undoing_an_edit_delete_and_move_restores_both_files_exactly() {
    let dir = tempfile::tempdir().unwrap();
    // The path a person names: the canonical one without Windows' verbatim prefix, which the write guard reads as a share.
    let workspace = std::path::PathBuf::from(dir.path().canonicalize().unwrap().to_string_lossy().trim_start_matches(r"\\?\")).join("ws");
    super::tests::copy_tree(&super::tests::plain_empty_git_repo_template().join("repo"), &workspace);
    let (deleted, moved, dest) = (workspace.join("gone.txt"), workspace.join("a.txt"), workspace.join("sub").join("b.txt"));
    let gone_bytes = b"\xEF\xBB\xBFone\r\ntwo\r\n";
    std::fs::write(&deleted, gone_bytes).unwrap();
    std::fs::write(&moved, "moved\n").unwrap();
    let world = world(&dir.path().join("data"));
    let cwd = workspace.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    let token = world.review.begin_turn(&cwd, "s1", mixdog_core_api::turn_review::TurnOpen { checkpoint_id: "c1".into() }).await.expect("a turn");
    let edit = EditTool::new().with_state(world.state.clone());
    let outcome = edit.call(&context(&world, &workspace, "s1", 1), serde_json::json!({ "file_path": deleted, "op": "delete" })).await;
    assert!(outcome.is_ok(), "{outcome:?}");
    let outcome = edit.call(&context(&world, &workspace, "s1", 2), serde_json::json!({ "file_path": moved, "op": "move", "to": dest })).await;
    assert!(outcome.is_ok(), "{outcome:?}");
    assert!(!deleted.exists() && !moved.exists() && std::fs::read_to_string(&dest).unwrap() == "moved\n");
    assert!(world.review.complete_turn("s1", Some(&token)).await);

    let read = mixdog_core_api::turn_review::ChangesRead { checkpoint_id: "c1".into(), patch: false, file: None };
    let revision = world.review.turn_changes("s1", read).await.unwrap()["revision"].as_f64().expect("a revision");
    world.review.revert_turn_changes("s1", "c1", None, revision).await.unwrap();
    assert_eq!(std::fs::read(&deleted).unwrap(), gone_bytes, "the delete is undone byte for byte");
    assert_eq!(std::fs::read_to_string(&moved).unwrap(), "moved\n", "the move is undone at its source");
    assert!(!dest.exists(), "the move's destination is gone again");
}
