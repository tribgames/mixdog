//! The automatic cleanup against the sessions of this process: what keeps a folder, and what a
//! conversation finds when it goes on after its worktree was taken.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "tests drive git and the disk directly")]

use std::collections::HashSet;
use std::path::Path;

use mixdog_scm::worktree::maintenance::CleanupOptions;
use mixdog_scm::worktree::maintenance::SessionPlace;
use mixdog_scm::worktree::maintenance::ShellJob;
use mixdog_scm::worktree::settings::WorktreeSettings;

use super::worktree_tests::Rig;
use super::worktree_tests::enter;
use super::worktree_tests::entered_rig;
use super::worktree_tests::git;
use super::worktree_tests::run;
use super::*;

const HOUR: i64 = 60 * 60_000;

/// The store keeps the Lead; nothing is a favorite.
struct Stored;

#[async_trait]
impl SessionSource for Stored {
    async fn stored_session_ids(&self) -> Result<HashSet<String>, ScmFailure> {
        Ok(["lead".to_owned()].into())
    }
    async fn favorites(&self) -> Option<HashSet<String>> {
        Some(HashSet::new())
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

/// The hourly cleanup as it finds the worktrees after a day, the Lead's conversation still open: the ids it removed.
async fn a_day_later(rig: &Rig) -> JsonValue {
    // The notice before the first removal was given long ago.
    std::fs::write(rig.data.join("worktrees-v1/first-cleanup.json"), r#"{"toldAt":0,"rule":2}"#).unwrap();
    let sessions: Arc<dyn SessionSource> = Arc::new(Stored);
    let options = CleanupOptions {
        live: ["lead".to_owned()].into(),
        current_live: Arc::new(|| ["lead".to_owned()].into()),
        now: mixdog_rt::time::now_ms() + 25 * HOUR,
        settings: Some(WorktreeSettings { unused_days: 1, ..WorktreeSettings::default() }),
        final_check_timeout: Some(std::time::Duration::from_secs(3600)),
        ..CleanupOptions::default()
    };
    rig.worktrees.run_worktree_cleanup(&sessions, &options, &CancellationToken::new()).await.unwrap()["removed"].clone()
}

async fn entered() -> (Rig, String, PathBuf) {
    let (rig, entered) = entered_rig(false).await;
    let workspace = &entered["workspace"];
    (rig, workspace["worktreeId"].as_str().unwrap().to_owned(), PathBuf::from(workspace["cwd"].as_str().unwrap()))
}

/// The worktree the session entered and left again, taken by the cleanup a day later.
async fn left_and_taken() -> (Rig, String, PathBuf) {
    let (rig, id, cwd) = entered().await;
    run(&rig, SessionOp::Return { session_id: None, tx_id: "c2:return".into() }).await.unwrap();
    assert_eq!(a_day_later(&rig).await, json!([id]));
    (rig, id, cwd)
}

async fn next_turn(rig: &Rig) -> Result<Option<JsonValue>, ScmFailure> {
    rig.ws.prepare_turn_workspace("lead", TurnStart::default(), &CancellationToken::new()).await
}

/// What `hold` puts into the folder keeps it from the cleanup, and once `release` has taken it out again the cleanup takes the folder.
async fn keeps_the_folder_while_there<T>(hold: impl AsyncFnOnce(&Rig, &Path) -> T, release: impl FnOnce(&Rig, T)) {
    let (rig, id, cwd) = entered().await;
    let held = hold(&rig, &cwd).await;
    assert_eq!(a_day_later(&rig).await, json!([]), "in use");
    assert!(cwd.join("f.txt").exists());
    release(&rig, held);
    assert_eq!(a_day_later(&rig).await, json!([id]), "released");
    assert!(!cwd.exists());
}

fn session_in(folder: &Path, id: &str, active: bool) -> LiveSession {
    LiveSession { id: id.into(), cwd: Some(folder.to_string_lossy().into_owned()), active, ..LiveSession::default() }
}

#[tokio::test]
async fn a_turn_keeps_its_folder_until_it_ends() {
    let hold = async |rig: &Rig, folder: &Path| {
        let folder = folder.to_string_lossy().into_owned();
        rig.ws.admit_turn("lead", Arc::new(move || folder.clone()), &CancellationToken::new()).await.unwrap()
    };
    keeps_the_folder_while_there(hold, |_, turn| drop(turn)).await;
}

/// The worker is still there after it, idle.
#[tokio::test]
async fn a_worker_keeps_its_folder_while_it_works() {
    let hold = async |rig: &Rig, folder: &Path| rig.state.lock().unwrap().live = vec![session_in(folder, "lead", false), session_in(folder, "worker", true)];
    keeps_the_folder_while_there(hold, |rig, ()| rig.state.lock().unwrap().live[1].active = false).await;
}

/// Nothing of it runs yet: a turn waits in its queue, or a wake is on its way.
#[tokio::test]
async fn an_agent_with_a_turn_to_come_keeps_its_folder() {
    let hold = async |rig: &Rig, folder: &Path| {
        let mut state = rig.state.lock().unwrap();
        state.live = vec![session_in(folder, "worker", false)];
        state.unfinished = vec!["worker".into()];
    };
    keeps_the_folder_while_there(hold, |rig, ()| rig.state.lock().unwrap().unfinished.clear()).await;
}

#[tokio::test]
async fn a_background_command_of_a_session_there_keeps_the_folder_until_it_ends() {
    let hold = async |rig: &Rig, folder: &Path| {
        let mut state = rig.state.lock().unwrap();
        state.live = vec![session_in(folder, "lead", false)];
        state.sharing_shell_jobs = 1;
    };
    keeps_the_folder_while_there(hold, |rig, ()| rig.state.lock().unwrap().sharing_shell_jobs = 0).await;
}

#[tokio::test]
async fn a_terminal_keeps_its_folder_until_it_is_closed() {
    let hold = async |rig: &Rig, folder: &Path| rig.state.lock().unwrap().terminals = vec![folder.join("sub").to_string_lossy().into_owned()];
    keeps_the_folder_while_there(hold, |rig, ()| rig.state.lock().unwrap().terminals.clear()).await;
}

#[tokio::test]
async fn a_worker_being_started_keeps_the_folder_until_the_start_ends() {
    let hold = async |rig: &Rig, _: &Path| rig.ws.gate().enter_worker_spawn(&["lead"], "/elsewhere").unwrap();
    keeps_the_folder_while_there(hold, |_, spawn| drop(spawn)).await;
    let there = async |rig: &Rig, folder: &Path| rig.ws.gate().enter_worker_spawn(&["another lead"], &folder.to_string_lossy()).unwrap();
    keeps_the_folder_while_there(there, |_, spawn| drop(spawn)).await;
}

#[tokio::test]
async fn an_open_conversation_keeps_nothing_and_its_next_turn_finds_the_folder_again() {
    let (rig, id, cwd) = entered().await;
    let folder = cwd.to_string_lossy().into_owned();
    assert_eq!(a_day_later(&rig).await, json!([id]), "the conversation being open keeps nothing");
    assert!(!cwd.exists());
    next_turn(&rig).await.unwrap();
    assert_eq!(git(&cwd, &["symbolic-ref", "--short", "HEAD"]), "feat");
    assert!(cwd.join("f.txt").exists());
    assert_eq!(rig.state.lock().unwrap().cwd, folder, "the conversation stays where it was");
}

#[tokio::test]
async fn a_worktree_that_cannot_come_back_refuses_the_turn_and_never_moves_it() {
    let (rig, id, cwd) = entered().await;
    assert_eq!(a_day_later(&rig).await, json!([id]));
    git(&rig.repo, &["branch", "-D", "feat"]);
    let refused = next_turn(&rig).await.unwrap_err();
    assert_eq!((refused.code(), refused.message()), (Some("WORKTREE_MISSING"), Some(RECOVERY_TURN_REFUSAL)));
    assert!(!cwd.exists());
    assert_eq!(rig.state.lock().unwrap().cwd, cwd.to_string_lossy());
    // The way out the refusal names.
    let removed = run(&rig, SessionOp::Remove { session_id: None, branch: None, force: false, tx_id: "c2:remove".into() }).await.unwrap();
    assert_eq!(removed["removed"]["removed"], true, "{removed}");
    assert_eq!(rig.state.lock().unwrap().cwd, rig.repo.to_string_lossy());
    next_turn(&rig).await.unwrap();
}

#[tokio::test]
async fn a_worktree_left_and_taken_is_entered_again() {
    let (rig, id, cwd) = left_and_taken().await;
    let again = run(&rig, enter("other", "c4")).await.unwrap();
    assert_eq!((&again["workspace"]["worktreeId"], &again["workspace"]["branch"]), (&json!(id), &json!("feat")));
    assert!(cwd.join("f.txt").exists());
}

#[tokio::test]
async fn a_worktree_left_and_taken_whose_branch_is_lost_is_replaced() {
    let (rig, ..) = left_and_taken().await;
    git(&rig.repo, &["branch", "-D", "feat"]);
    let new = run(&rig, enter("other", "c6")).await.unwrap();
    assert_eq!(new["workspace"]["branch"], "other");
    assert!(Path::new(new["workspace"]["cwd"].as_str().unwrap()).join("f.txt").exists());
}

/// Its branch is all a merge needs, and a merge gives the worktree up as it always did.
#[tokio::test]
async fn a_worktree_left_and_taken_is_merged_and_given_up() {
    let (rig, ..) = left_and_taken().await;
    let merged = run(&rig, SessionOp::Merge { session_id: None, tx_id: "c8:merge".into() }).await.unwrap();
    assert_eq!((&merged["merged"], &merged["cleanup"]["removed"]), (&json!(true), &json!(true)), "{merged}");
    assert!(rig.worktrees.retired_of_session("lead", &CancellationToken::new()).await.unwrap().is_none());
}

/// A removal somebody asks for goes by the same rule: an agent that is done and a conversation that is idle do not block it, what
/// works there or is to go on does.
#[tokio::test]
async fn a_requested_removal_is_kept_out_by_work_and_not_by_a_finished_agent() {
    let (rig, _, cwd) = entered().await;
    run(&rig, SessionOp::Return { session_id: None, tx_id: "c2:return".into() }).await.unwrap();
    let agent = LiveSession { owner: Some("agent".into()), ..session_in(&cwd, "agent", false) };
    rig.state.lock().unwrap().stored = vec![agent.clone(), session_in(&cwd, "stored", true)];
    let refused = async |change: fn(&mut worktree_tests::HostState, &Path)| {
        {
            let mut state = rig.state.lock().unwrap();
            (state.live, state.unfinished, state.sharing_shell_jobs) = (vec![agent.clone()], Vec::new(), 0);
            state.terminals.clear();
            change(&mut state, &cwd);
        }
        let op = SessionOp::RemovePath { path: cwd.to_string_lossy().into_owned(), force: true };
        run(&rig, op).await.err().and_then(|refused| refused.code())
    };
    let busy = Some("WORKTREE_BUSY_JOBS");
    assert_eq!(refused(|state, _| state.live[0].active = true).await, busy);
    assert_eq!(refused(|state, _| state.unfinished = vec!["agent".into()]).await, busy);
    assert_eq!(refused(|state, _| state.sharing_shell_jobs = 1).await, busy);
    assert_eq!(refused(|state, cwd| state.terminals = vec![cwd.to_string_lossy().into_owned()]).await, busy);
    assert!(cwd.exists());
    assert_eq!(refused(|_, _| {}).await, None);
    assert!(!cwd.exists());
}

/// An agent that is sent on after its worktree went is refused and told how to go on; it makes no worktree again.
#[tokio::test]
async fn an_agent_sent_on_after_its_worktree_went_is_refused() {
    let (rig, id, cwd) = entered().await;
    rig.state.lock().unwrap().agent_since = Some(mixdog_rt::time::now_ms());
    next_turn(&rig).await.unwrap();
    assert_eq!(a_day_later(&rig).await, json!([id]));
    let refused = next_turn(&rig).await.unwrap_err();
    let told = agent_folder_refusal(&cwd.to_string_lossy());
    assert_eq!((refused.code(), refused.message()), (Some("WORKTREE_MISSING"), Some(told.as_str())));
    assert!(!cwd.exists());
}
