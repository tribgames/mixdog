//! The Lead session's workspace transitions: entering the
//! retained or a new worktree, running in a branch's checkout, returning to the project
//! folder, merging and removing the worktree. Every transition is one serialized, revisioned
//! commit: admitted against turns and other workspace changes, checked for an idle Lead,
//! journaled so a failure puts back exactly what already moved, and awaited to a durable save
//! through the [`WorkspaceHost`]. Git and registry work is `mixdog-scm`'s [`Worktrees`].
//!
//! [`SessionWorkspaces`] implements the `git` tool's [`SessionWorktrees`] and the project-branch
//! [`FolderAdmission`].

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_protocol::DomainErrorDetail;
use mixdog_protocol::JsonValue;
use mixdog_rt::CancellationToken;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::worktree::branches::Admitted;
use mixdog_scm::worktree::branches::FolderAdmission;
use mixdog_scm::worktree::errors;
use mixdog_scm::worktree::errors::RefusalReason;
use mixdog_scm::worktree::maintenance::SessionSource;
use mixdog_scm::worktree::manager::RepoFacts;
use mixdog_scm::worktree::manager::Worktrees;
use mixdog_scm::worktree::names;
use mixdog_scm::worktree::registry::WorktreeRecord;
use mixdog_scm::worktree::settings::SettingsSource;
use mixdog_scm::worktree::texts::failure_text;
use mixdog_tools::git::SessionOp;
use mixdog_tools::git::SessionWorktrees;
use serde_json::json;

#[cfg(test)]
#[path = "worktree_cleanup_tests.rs"]
mod worktree_cleanup_tests;
#[path = "worktree_consumers.rs"]
pub mod worktree_consumers;
#[path = "worktree_gate.rs"]
mod worktree_gate;
#[cfg(test)]
#[path = "worktree_goldens.rs"]
mod worktree_goldens;
#[path = "worktree_host.rs"]
pub mod worktree_host;
#[path = "worktree_host_impl.rs"]
pub mod worktree_host_impl;
#[path = "worktree_intents.rs"]
mod worktree_intents;
#[path = "worktree_maintenance.rs"]
pub mod worktree_maintenance;
#[path = "worktree_menu.rs"]
mod worktree_menu;
#[path = "worktree_merge.rs"]
mod worktree_merge;
#[path = "worktree_ops.rs"]
mod worktree_ops;
#[path = "worktree_project.rs"]
mod worktree_project;
#[path = "worktree_reroot.rs"]
pub(crate) mod worktree_reroot;
#[path = "worktree_service.rs"]
pub mod worktree_service;
#[path = "worktree_session.rs"]
mod worktree_session;
#[path = "worktree_sessions.rs"]
pub mod worktree_sessions;
#[path = "worktree_setup.rs"]
pub mod worktree_setup;
#[path = "worktree_setup_note.rs"]
mod worktree_setup_note;
#[path = "worktree_setup_run.rs"]
pub(crate) mod worktree_setup_run;
#[path = "worktree_snapshots.rs"]
mod worktree_snapshots;
#[path = "worktree_state.rs"]
pub(crate) mod worktree_state;
#[path = "worktree_steps.rs"]
mod worktree_steps;
#[cfg(any(test, feature = "test-support"))]
#[path = "worktree_tests.rs"]
pub mod worktree_tests;
#[path = "worktree_texts.rs"]
mod worktree_texts;
#[path = "worktree_users.rs"]
mod worktree_users;

pub use self::worktree_consumers::StoredConsumers;
pub use self::worktree_gate::AdmissionGate;
pub use self::worktree_gate::Checkout;
pub use self::worktree_gate::Checkouts;
pub use self::worktree_gate::Cwd;
pub use self::worktree_gate::SpawnGuard;
pub use self::worktree_gate::TurnGuard;
pub use self::worktree_host::JobCwd;
pub use self::worktree_host::LeadActivity;
pub use self::worktree_host::LiveSession;
pub use self::worktree_host::Move;
pub use self::worktree_host::SessionView;
pub use self::worktree_host::TerminalFolder;
pub use self::worktree_host::Undo;
pub use self::worktree_host::WorkspaceChange;
pub use self::worktree_host::WorkspaceHost;
pub use self::worktree_host_impl::HostRuntime;
pub use self::worktree_host_impl::SessionWorkspaceHost;
pub use self::worktree_host_impl::WorkspaceContext;
pub use self::worktree_host_impl::staged_reroot;
pub use self::worktree_maintenance::CancelSnapshotCleanups;
pub use self::worktree_maintenance::LiveSessions;
pub use self::worktree_maintenance::WorktreeMaintenance;
pub use self::worktree_maintenance::cleanup_summary;
pub use self::worktree_maintenance::startup_summary;
pub use self::worktree_reroot::PendingReroot;
pub use self::worktree_reroot::PromptReroot;
pub use self::worktree_reroot::PromptRewrite;
pub use self::worktree_reroot::PromptView;
pub(crate) use self::worktree_reroot::heir_reroot;
pub use self::worktree_reroot::lacks_slices;
pub use self::worktree_reroot::pending_workspace_reroot;
pub use self::worktree_reroot::presented_workspace;
pub use self::worktree_reroot::rebuilt_reroot;
pub use self::worktree_reroot::route_prompt_refresh;
pub use self::worktree_service::ThreadScmService;
pub(crate) use self::worktree_service::scm_error;
pub use self::worktree_sessions::StoredWorktreeSessions;
pub use self::worktree_setup::SetupListener;
pub use self::worktree_setup::SetupNotice;
pub use self::worktree_setup::SetupRun;
pub use self::worktree_setup::SetupSubscription;
pub use self::worktree_setup::WorktreeSetup;
pub use self::worktree_setup_note::PreparationReport;
pub use self::worktree_setup_note::worktree_preparation_note;
pub use self::worktree_setup_run::RunOptions;
pub use self::worktree_setup_run::SetupEvent;
pub use self::worktree_setup_run::SetupReport;
pub use self::worktree_setup_run::SetupRunner;
pub use self::worktree_setup_run::SetupStatus;
pub use self::worktree_setup_run::SetupStep;
pub use self::worktree_snapshots::SnapshotCleanups;
pub use self::worktree_state::Resumed;
pub use self::worktree_state::TransitionState;
pub use self::worktree_state::Workspace;
pub use self::worktree_state::bound_workspace_cwd;
pub use self::worktree_state::read_session_workspace;
pub use self::worktree_state::replacement_session_cwd;
pub use self::worktree_state::restore_workspace_after_resume;
pub use self::worktree_state::workspace_for_project_selection;
pub use self::worktree_texts::RECOVERY_TURN_REFUSAL;
pub use self::worktree_texts::agent_folder_refusal;
pub use self::worktree_texts::thrown_message;
pub use mixdog_scm::worktree::errors::is_unsupported_repo_fallback;

use self::worktree_gate::folder_in_use;
use self::worktree_merge::Admission;
use self::worktree_ops::Ops;
use self::worktree_ops::TxScope;
use self::worktree_state::checkout_folder;
use self::worktree_state::is_bound;
use self::worktree_state::is_within;
use self::worktree_state::plain;
use self::worktree_state::project_subdir_of;
use self::worktree_state::same_path;

const CARRY_CHOICES: [&str; 2] = ["leave", "carry"];

/// `requestWorktree`: re-enter the retained worktree now, or arm the lazy creation for the
/// next message; `provision` creates and enters right away.
#[derive(Clone, Debug, Default)]
pub struct RequestWorktree {
    pub name: Option<String>,
    pub confirm_large: bool,
    pub provision: bool,
    /// `ask`, `leave` or `carry`.
    pub carry_changes: Option<String>,
    pub prompt: String,
    pub tx_id: String,
    pub expected_revision: Option<u64>,
    /// The branch the new worktree's own branch starts at and merges into, whoever has it checked out; without one the project
    /// folder's.
    pub base: Option<String>,
}

/// `selectBranch`: run in `branch`'s checkout.
#[derive(Clone, Debug, Default)]
pub struct SelectBranch {
    pub branch: String,
    pub create: bool,
    pub expected_revision: Option<u64>,
    pub confirm_large: bool,
    pub tx_id: String,
}

/// `mergeWorkspace`: merge the retained worktree into the project folder's checked-out branch.
#[derive(Clone, Debug, Default)]
pub struct MergeWorkspace {
    pub confirmed: bool,
    pub target: Option<String>,
    pub cleanup: bool,
    pub expected_revision: Option<u64>,
}

/// The first message of a turn: its submission id, text and large-repository confirmation.
#[derive(Clone, Debug, Default)]
pub struct TurnStart {
    pub submission_id: String,
    pub prompt: String,
    pub confirm_large: bool,
}

fn undo(step: impl Future<Output = Result<(), ScmFailure>> + Send + 'static) -> Undo {
    Box::new(move || Box::pin(step))
}

/// The undo of every step a transition took; run newest first, every step runs.
#[derive(Default)]
struct Journal(Vec<Undo>);

impl Journal {
    fn push(&mut self, step: Undo) {
        self.0.push(step);
    }

    fn clear(&mut self) {
        self.0.clear();
    }

    async fn undo_all(&mut self) {
        while let Some(step) = self.0.pop() {
            // A rollback step that fails must not stop the others; the original failure is
            // the one reported.
            let _ = step().await;
        }
    }
}

enum Target {
    Worktree {
        name: Option<String>,
    },
    Branch {
        branch: String,
        create: bool,
    },
    Remove {
        force: bool,
        /// The user asked for it in the app ([`Inner::take_unused`]).
        by_user: bool,
    },
    /// Out of the managed worktree to the project folder, then to the Project folder `cwd`: the pending Project move
    /// `pending` carried out.
    Project {
        cwd: String,
        desktop_session: Option<JsonValue>,
        pending: JsonValue,
    },
}

/// Holds a new task's folder until its first turn runs there ([`AdmissionGate::expect_turn`]).
type FirstTurn = Arc<Mutex<Option<TurnGuard>>>;

#[derive(Default)]
struct Options {
    expected_revision: Option<u64>,
    confirm_large: bool,
    own_turn: bool,
    tx_id: String,
    name_hint: Option<String>,
    changes: Option<String>,
    base: Option<String>,
    /// No worktree is made: a branch no checkout holds is checked out in the project folder. What holds the folder for the first
    /// turn goes in here.
    in_place: Option<FirstTurn>,
}

struct Fields {
    project_path: String,
    repo_common_dir: Option<String>,
    cwd: String,
    worktree_id: Option<String>,
    branch: Option<String>,
    base_commit: Option<String>,
    merge_target: Option<String>,
}

#[derive(Clone)]
struct Intent {
    name: Option<String>,
    confirm_large: bool,
    explicit: bool,
    /// Armed for this very session (`requestWorktree`); otherwise a creation-time intent that
    /// belongs to a new task only.
    armed: bool,
    tx_id: Option<String>,
}

fn new_tx_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

/// The transaction id `given` names once trimmed, else a fresh one.
fn tx_or_new(given: &str) -> String {
    match mixdog_js::js_trim(given) {
        "" => new_tx_id(),
        given => given.to_owned(),
    }
}

fn valid_name(name: Option<&str>) -> Result<Option<String>, ScmFailure> {
    match name {
        None => Ok(None),
        Some(name) => match names::name_error(name) {
            Some(problem) => Err(plain(format!("worktree name is invalid: {problem}"))),
            None => Ok(Some(name.to_owned())),
        },
    }
}

/// `WORKTREE_REVISION_CONFLICT` when the caller expected another workspace revision.
fn assert_revision(revision: u64, expected: Option<u64>) -> Result<(), ScmFailure> {
    match expected {
        Some(expected) if expected != revision => Err(ScmFailure::coded(
            errors::WORKTREE_REVISION_CONFLICT,
            DomainErrorDetail::WorktreeRevisionConflict {
                entry_id: None,
                remaining: None,
                branch: None,
                tx_id: None,
                expected_revision: Some(expected),
                revision: Some(revision),
            },
        )),
        _ => Ok(()),
    }
}

fn busy(reason: &str, fill: impl FnOnce(&mut DomainErrorDetail)) -> ScmFailure {
    let mut detail = DomainErrorDetail::WorktreeBusyJobs {
        reason: reason.to_owned(),
        outcome: None,
        admission: None,
        sessions: None,
        entry_id: None,
        kept: None,
        workers: None,
        jobs: None,
        shell_jobs: None,
        starting: None,
        session_id: None,
    };
    fill(&mut detail);
    ScmFailure::coded(errors::WORKTREE_BUSY_JOBS, detail)
}

/// The text of a failure as the cleanup notice and the menu show it.
fn failure_message(failure: &ScmFailure) -> String {
    match failure {
        ScmFailure::Coded { code, detail, .. } => failure_text(code, detail.as_deref()),
        other => other.to_string(),
    }
}

fn with_fields(mut base: JsonValue, fields: Vec<(&str, JsonValue)>) -> JsonValue {
    if let Some(map) = base.as_object_mut() {
        for (key, value) in fields {
            map.insert(key.to_owned(), value);
        }
    }
    base
}

/// WORKTREE_PROJECT_MISMATCH unless the retained `entry` was created for the same repository
/// and the same Project folder inside it.
fn assert_retained_fits(entry: &WorktreeRecord, project: &RepoFacts, project_path: &str) -> Result<(), ScmFailure> {
    let top = project.top_level.to_string_lossy();
    let subdir = project_subdir_of(&top, &project.project_path.to_string_lossy());
    let entry_subdir = entry.extra.get("projectSubdir").and_then(JsonValue::as_str).unwrap_or("");
    if same_path(&entry.repo_common_dir, &project.common_dir.to_string_lossy()) && entry_subdir == subdir {
        return Ok(());
    }
    Err(errors::project_mismatch(entry.id.clone(), entry.project_path.clone(), project_path.to_owned()))
}

fn text(path: &std::path::Path) -> String {
    path.to_string_lossy().into_owned()
}

/// A project-folder session's view with the folder's repository and branch; a detached checkout shows branch null with the
/// commit in `baseCommit`.
fn show_checkout(view: &mut Workspace, project: RepoFacts) {
    view.repo_common_dir = Some(text(&project.common_dir));
    if project.current_branch.is_none() {
        view.base_commit = Some(project.head.clone());
    }
    view.branch = project.current_branch;
}

struct Inner {
    ops: Ops,
    /// Who keeps a worktree, read again for every list (`maintenanceScope`): the stored
    /// sessions, and the sessions of this process as live owners.
    sessions: Arc<dyn SessionSource>,
    live: LiveSessions,
    host: Arc<dyn WorkspaceHost>,
    gate: Arc<AdmissionGate>,
    intents: Mutex<HashMap<String, Intent>>,
    settled_moves: Mutex<Option<std::sync::Weak<dyn SettledMoves>>>,
    closing: std::sync::OnceLock<CancellationToken>,
    /// Test seam at the step boundary just before the worktree is removed.
    #[cfg(any(test, feature = "test-support"))]
    before_remove: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Test seam: the failure the next Project move meets once it left the worktree, before its switch.
    #[cfg(any(test, feature = "test-support"))]
    fail_project_switch: Mutex<Option<ScmFailure>>,
}

/// The session workspaces of this runtime. Build one with [`SessionWorkspaces::new`], share the
/// returned [`AdmissionGate`] with turn admission and worker spawning, and hand the value to
/// the `git` tool as its [`SessionWorktrees`].
#[derive(Clone)]
pub struct SessionWorkspaces {
    inner: Arc<Inner>,
}

impl SessionWorkspaces {
    pub fn new(
        worktrees: Arc<Worktrees>,
        sessions: Arc<dyn SessionSource>,
        live: LiveSessions,
        settings: Arc<dyn SettingsSource>,
        host: Arc<dyn WorkspaceHost>,
        gate: Arc<AdmissionGate>,
    ) -> Self {
        let inner = Arc::new(Inner {
            ops: Ops { wt: worktrees.clone(), settings, runtime_token: new_tx_id() },
            sessions,
            live,
            host,
            gate,
            intents: Mutex::new(HashMap::new()),
            settled_moves: Mutex::new(None),
            closing: std::sync::OnceLock::new(),
            #[cfg(any(test, feature = "test-support"))]
            before_remove: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            fail_project_switch: Mutex::new(None),
        });
        worktrees.set_folder_users(Arc::new(self::worktree_users::CheckoutUsers(Arc::downgrade(&inner))));
        Self { inner }
    }

    pub fn gate(&self) -> &Arc<AdmissionGate> {
        &self.inner.gate
    }

    /// Runs `future` as a request a caller waits for, on the SCM engine's request lane ([`mixdog_scm::engine::Scm::serving`]).
    pub async fn serving<F: std::future::Future>(&self, future: F) -> F::Output {
        self.inner.ops.wt.scm().serving(future).await
    }

    /// Admit one turn of `session` (see [`AdmissionGate::admit_turn`]).
    pub async fn admit_turn(&self, session: &str, cwd: Cwd, cancel: &CancellationToken) -> Result<TurnGuard, ScmFailure> {
        self.inner.gate.admit_turn(session, cwd, &*self.inner, cancel).await
    }

    /// The next Project move out of a worktree fails with `failure` once it left the worktree.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_next_project_switch(&self, failure: ScmFailure) {
        *self.inner.fail_project_switch.lock().unwrap() = Some(failure);
    }

    /// What nobody waits for, the restore of an opened conversation's worktree, ends with `closing`, the stop of the core.
    pub fn end_with(&self, closing: CancellationToken) {
        let _ = self.inner.closing.set(closing);
    }

    /// Who carries out the Project moves sessions settle with ([`TurnAdmission::settled_move`]).
    pub fn set_settled_moves(&self, moves: std::sync::Weak<dyn SettledMoves>) {
        *self.inner.settled_moves.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(moves);
    }
}

/// Who carries out a session's Project move once its actor began it.
pub trait SettledMoves: Send + Sync {
    /// The pending Project move `pending` of `thread` (`{ projectPath, requestedAt }`, a null path for the task workspace)
    /// carried out: the folder's own header write takes that record with it.
    fn settled_move(&self, thread: &str, pending: JsonValue) -> futures::future::BoxFuture<'static, Result<(), mixdog_core_api::CoreError>>;
}

/// `admitTurnWorkspace({ signal })` (`turn-prepare.mjs:100`): a turn waits while its session's
/// workspace changes or another session holds the checkout its cwd lies in; the turn is then
/// registered until the returned guard drops, when the turn settles (`releaseWorkspace`).
#[async_trait]
pub trait TurnAdmission: Send + Sync {
    async fn admit(&self, thread: &str, cwd: Cwd, cancel: &CancellationToken) -> Result<Box<dyn Send>, ScmFailure>;

    /// `prepareTurnWorkspace` (`turn-prepare.mjs:110`), once the turn is admitted and before its loop: a session in
    /// recovery refuses the turn, a pending worktree intent is provisioned, and a new worktree's setup runs. A host
    /// without session workspaces has nothing to prepare.
    async fn prepare(&self, _thread: &str, _start: TurnStart, _cancel: &CancellationToken) -> Result<(), ScmFailure> {
        Ok(())
    }

    /// Somebody opened the conversation: a worktree the cleanup saved and took from it comes back. What prevents that is told to its
    /// next turn.
    async fn opened(&self, _thread: &str) {}

    /// The pending Project move `pending` the settled session's actor began ([`SettledMoves::settled_move`]), the session held
    /// until it ends; `None` when this host moves no session.
    fn settled_move(&self, _thread: &str, _pending: JsonValue) -> Option<futures::future::BoxFuture<'static, Result<(), mixdog_core_api::CoreError>>> {
        None
    }
}

/// The workspace a session's status pass publishes (`baseRouteState().workspace`).
#[async_trait]
pub trait LiveWorkspace: Send + Sync {
    async fn live(&self, session: &str) -> Option<JsonValue>;
}

#[async_trait]
impl LiveWorkspace for SessionWorkspaces {
    async fn live(&self, session: &str) -> Option<JsonValue> {
        self.live_workspace(session).await
    }
}

/// No workspace (a rig without worktrees).
pub struct NoLiveWorkspace;

#[async_trait]
impl LiveWorkspace for NoLiveWorkspace {
    async fn live(&self, _: &str) -> Option<JsonValue> {
        None
    }
}

#[async_trait]
impl TurnAdmission for SessionWorkspaces {
    async fn admit(&self, thread: &str, cwd: Cwd, cancel: &CancellationToken) -> Result<Box<dyn Send>, ScmFailure> {
        Ok(Box::new(self.admit_turn(thread, cwd, cancel).await?))
    }

    async fn prepare(&self, thread: &str, start: TurnStart, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        self.prepare_turn_workspace(thread, start, cancel).await?;
        Ok(())
    }

    async fn opened(&self, thread: &str) {
        let closing = self.inner.closing.get().cloned().unwrap_or_default();
        if let Err(failure) = self.inner.restore_archived(thread, &closing).await {
            tracing::warn!(thread, "the worktree of an opened conversation was not made again: {failure}");
        }
    }

    fn settled_move(&self, thread: &str, pending: JsonValue) -> Option<futures::future::BoxFuture<'static, Result<(), mixdog_core_api::CoreError>>> {
        let moves = self.inner.settled_moves.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref()?.upgrade()?;
        Some(moves.settled_move(thread, pending))
    }
}

impl SessionWorkspaces {
    /// The admission of the project-branch merges and folder removals the user asks for in the app; `actor` is the session
    /// acting on its own checkout, whose own turn and workers its caller already checked.
    pub fn folder_admission(&self, actor: Option<&str>) -> Arc<dyn FolderAdmission> {
        Arc::new(Admission { inner: self.inner.clone(), actor: actor.map(str::to_owned), hold_external: false, by_user: true })
    }

    /// Admits and holds `folder` (including external linked checkouts) while per-project cleanup
    /// runs, blocking overlapping turns and readers until dropped.
    pub async fn admit_project_cleanup(&self, folder: &str) -> Result<mixdog_scm::worktree::branches::Admitted, ScmFailure> {
        Admission { inner: self.inner.clone(), actor: None, hold_external: true, by_user: false }.admit(&[PathBuf::from(folder)], false).await
    }

    /// Read-only check matching [`Self::folder_admission`] without installing a mutating hold.
    pub async fn is_folder_busy(&self, folder: &str) -> Result<bool, ScmFailure> {
        self.inner.is_folder_busy(folder).await
    }

    /// Holds the shared checkout `folder` for a session-less change (a New Task draft, the
    /// source-control dock) until the guard drops: another session working there refuses it
    /// (`folder-in-use`) and new turns there wait.
    pub fn hold_project_folder(&self, folder: &str) -> Result<Box<dyn Send>, ScmFailure> {
        Ok(Box::new(self.inner.hold_project_folder(None, folder, true)?))
    }

    /// Whether this runtime hosts `session`.
    pub fn hosts(&self, session: &str) -> bool {
        self.inner.host.session(session).is_some()
    }

    /// The workspace `session` has now: the stored record, or the project folder (revision 0).
    pub fn workspace(&self, session: &str) -> Result<Workspace, ScmFailure> {
        self.inner.workspace(session)
    }

    /// `getLiveWorkspace()` (session-view.mjs:84-105): a worktree-bound record with its checkout's branch; else the stored record or
    /// the project folder (revision 0) with the folder's `repoCommonDir`, branch and, detached, its commit as `baseCommit`; the stored
    /// record (or null) outside a git repository.
    pub async fn live_workspace(&self, session: &str) -> Option<JsonValue> {
        self.inner.live_workspace(session).await
    }

    /// Arm the creation-time intent of a new task (`mode` `worktree`, `default` or `branch`).
    pub async fn register_creation_intent(&self, session: &str, mode: Option<&str>, name: Option<String>) {
        let intent = match mode {
            Some("worktree") => Some(Intent { name, confirm_large: false, explicit: true, armed: false, tx_id: None }),
            Some("default") if self.inner.ops.settings.worktree_settings().await.new_task_default == "worktree" => {
                Some(Intent { name: None, confirm_large: false, explicit: false, armed: false, tx_id: None })
            }
            _ => None,
        };
        if let Some(intent) = intent {
            self.inner.set_intent(session, Some(intent));
        }
    }

    /// What the branch menu shows of the armed intent.
    pub fn pending_worktree(&self, session: &str) -> Option<JsonValue> {
        self.inner.intent(session).map(|i| json!({ "name": i.name }))
    }

    /// Turn-start gate, once the turn is admitted and before the provider and any worker spawn:
    /// a session in recovery refuses; a pending worktree intent is provisioned now.
    pub async fn prepare_turn_workspace(&self, session: &str, start: TurnStart, cancel: &CancellationToken) -> Result<Option<JsonValue>, ScmFailure> {
        self.inner.prepare_turn_workspace(session, start, cancel).await
    }

    /// `getBranchMenu`: the session's workspace, the project's branches and who holds each.
    pub async fn branch_menu(&self, session: &str, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.inner.branch_menu(session, cancel).await
    }

    /// Whether each worktree of a branch menu's `occupancy` is in use.
    pub async fn mark_in_use(&self, occupancy: &mut JsonValue, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        self.inner.mark_in_use(occupancy, cancel).await
    }

    /// `getSessionWorktreeWork`: of `session_ids`, the ones owning a managed worktree whose
    /// removal would be refused without `force`.
    pub async fn session_worktree_work(&self, session_ids: &[String], cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.inner.session_worktree_work(session_ids, cancel).await
    }

    pub async fn request_worktree(&self, session: &str, input: RequestWorktree, own_turn: bool, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.inner.request_worktree(session, input, own_turn, cancel).await
    }

    pub async fn select_branch(&self, session: &str, input: SelectBranch, own_turn: bool, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.inner.select_branch(session, input, own_turn, None, cancel).await
    }

    /// [`Self::select_branch`] of a new task that wants no worktree: a branch no checkout holds is checked out in the project folder.
    /// Until the guard drops the folder stays on it.
    pub(crate) async fn select_branch_in_place(
        &self,
        session: &str,
        input: SelectBranch,
        cancel: &CancellationToken,
    ) -> Result<(JsonValue, Option<TurnGuard>), ScmFailure> {
        let first_turn = FirstTurn::default();
        let entered = self.inner.select_branch(session, input, false, Some(first_turn.clone()), cancel).await?;
        let held = first_turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
        Ok((entered, held))
    }

    /// The user's own merge in the app, with the cleanup it may ask for.
    pub async fn merge_workspace(&self, session: &str, input: MergeWorkspace, own_turn: bool, cancel: &CancellationToken) -> Result<JsonValue, ScmFailure> {
        self.inner.merge_workspace(session, input, own_turn, true, cancel).await
    }

    /// The user's own removal in the app.
    pub async fn remove_worktree(
        &self,
        session: &str,
        force: bool,
        expected_revision: Option<u64>,
        own_turn: bool,
        cancel: &CancellationToken,
    ) -> Result<JsonValue, ScmFailure> {
        self.inner.remove_worktree(session, force, expected_revision, own_turn, true, cancel).await
    }

    /// Makes the worktree the cleanup took again now, as the next turn of its conversation would.
    pub async fn restore_worktree(&self, entry_id: &str, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        self.inner.restore_entry(entry_id, cancel).await
    }
}

impl Inner {
    async fn restore_entry(&self, entry_id: &str, cancel: &CancellationToken) -> Result<WorktreeRecord, ScmFailure> {
        let record = self.ops.wt.restore_worktree(entry_id, cancel).await?;
        let subdir = record.extra.get("projectSubdir").and_then(JsonValue::as_str).unwrap_or_default();
        let folder = subdir.split('/').filter(|part| !part.is_empty()).fold(PathBuf::from(&record.path), |path, part| path.join(part));
        self.identify_restored(&record, &folder.to_string_lossy()).await;
        Ok(record)
    }

    /// Brings back the worktree archived on `branch`, which whoever asks for the branch finds then as one that stands.
    pub(super) async fn restore_branch(&self, project_path: &str, branch: &str, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        let repo = self.ops.inspect(project_path, cancel).await?;
        if let Some(archived) = self.ops.wt.archived_on(&repo.common_dir, branch, cancel).await? {
            self.restore_entry(&archived.record.id, cancel).await?;
        }
        Ok(())
    }
}

#[async_trait]
impl Checkouts for Inner {
    async fn of(&self, folder: &str, cancel: &CancellationToken) -> Result<Option<Checkout>, ScmFailure> {
        let registry = self.ops.wt.registry().clone();
        let folder = PathBuf::from(folder);
        self.ops
            .on_disk(cancel, move || {
                // The turn, its commands and its workers name their folder as the session does; a removal names the real one.
                mixdog_scm::worktree::paths::learn(&folder);
                let Ok(identity) = mixdog_scm::repo::discover(&folder) else { return Ok(None) };
                let Some(top) = identity.work_tree else { return Ok(None) };
                if same_path(&text(&identity.git_dir), &text(&identity.common_dir)) {
                    return Ok(Some(Checkout { top_level: text(&top), external: false }));
                }
                let entries = registry.read().map_err(|_| errors::busy(RefusalReason::WorkspaceAdmissionUnreadable))?;
                let managed = entries.values().any(|r| same_path(&r.path, &text(&top)));
                Ok(Some(Checkout { top_level: text(&top), external: !managed }))
            })
            .await?
    }

    async fn real(&self, folders: Vec<String>) -> Result<Vec<String>, ScmFailure> {
        let named: Vec<PathBuf> = folders.iter().filter(|folder| !folder.is_empty()).map(PathBuf::from).collect();
        let mut real = self.ops.wt.canonical_paths(named, &CancellationToken::new()).await?.into_iter();
        Ok(folders.into_iter().map(|folder| if folder.is_empty() { folder } else { text(&real.next().expect("one path in, one out")) }).collect())
    }
}

impl Inner {
    fn intent(&self, session: &str) -> Option<Intent> {
        self.intents.lock().unwrap_or_else(|p| p.into_inner()).get(session).cloned()
    }

    fn set_intent(&self, session: &str, intent: Option<Intent>) {
        let mut intents = self.intents.lock().unwrap_or_else(|p| p.into_inner());
        match intent {
            Some(intent) => intents.insert(session.to_owned(), intent),
            None => intents.remove(session),
        };
    }

    fn hosted(&self, session: &str) -> Result<SessionView, ScmFailure> {
        self.host.session(session).ok_or_else(|| {
            let shown = if mixdog_js::js_trim(session).is_empty() { "(none)" } else { session };
            plain(format!("workspace: session {shown} is not hosted by this runtime."))
        })
    }

    fn workspace(&self, session: &str) -> Result<Workspace, ScmFailure> {
        let view = self.hosted(session)?;
        if let Some(stored) = read_session_workspace(view.workspace.as_ref()) {
            return Ok(stored);
        }
        let project = view.desktop_project.clone().or(view.cwd.clone()).unwrap_or_else(|| view.runtime_cwd.clone());
        let cwd = if view.runtime_cwd.is_empty() { project.clone() } else { view.runtime_cwd.clone() };
        Workspace::from_value(&Workspace::project(&project, &cwd).to_value())
    }

    /// `WORKTREE_BUSY_JOBS` while this Lead has a turn, workers or background shells running.
    async fn assert_lead_idle(&self, session: &str, own_turn: bool) -> Result<(), ScmFailure> {
        self.assert_lead_idle_with(session, own_turn, true).await
    }

    /// `assertLeadIdle(session, { ownTurn, shellJobs })`: `check_shells` false tolerates
    /// background shells.
    async fn assert_lead_idle_with(&self, session: &str, own_turn: bool, check_shells: bool) -> Result<(), ScmFailure> {
        let activity = self.host.activity(session).await;
        if !own_turn && activity.turn_running {
            return Err(busy("turn", |_| {}));
        }
        if activity.busy_workers > 0 || activity.busy_jobs > 0 {
            return Err(busy("workers", |d| {
                if let DomainErrorDetail::WorktreeBusyJobs { workers, jobs, .. } = d {
                    *workers = Some(activity.busy_workers);
                    *jobs = Some(activity.busy_jobs);
                }
            }));
        }
        if check_shells && activity.shell_jobs > 0 {
            return Err(busy("shell-jobs", |d| {
                if let DomainErrorDetail::WorktreeBusyJobs { shell_jobs, .. } = d {
                    *shell_jobs = Some(activity.shell_jobs);
                }
            }));
        }
        Ok(())
    }

    /// A worktree-bound record with the branch its checkout has now (a `git branch -m` or switch
    /// inside it); a detached HEAD keeps the recorded branch.
    async fn follow_checkout_branch(&self, view: &mut Workspace, cancel: &CancellationToken) -> Result<(), ScmFailure> {
        // Node reads the checkout's HEAD file (`readGitHead`), which a vanished folder has none of.
        if !self.ops.exists(&view.cwd, cancel).await? {
            return Ok(());
        }
        let head = self
            .ops
            .wt
            .scm()
            .git
            .outcome(cancel, std::path::Path::new(&view.cwd), &["symbolic-ref", "--quiet", "--short", "HEAD"], &Default::default())
            .await?;
        let branch = head.stdout_text().lines().next().unwrap_or("").trim().to_owned();
        if head.success() && !branch.is_empty() {
            view.branch = Some(branch);
        }
        Ok(())
    }

    /// `getLiveWorkspace()` (session-view.mjs:84-105): a worktree-bound record with its checkout's branch; else the stored record or
    /// the project folder (revision 0) with the folder's `repoCommonDir`, branch and, detached, its commit as `baseCommit`; the stored
    /// record (or null) outside a git repository.
    pub(super) async fn live_workspace(&self, session: &str) -> Option<JsonValue> {
        let stored = self.host.session(session)?.workspace;
        let cancel = CancellationToken::new();
        let mut view = self.workspace(session).ok()?;
        if view.is_bound() {
            self.follow_checkout_branch(&mut view, &cancel).await.ok()?;
            return Some(view.to_value());
        }
        match self.ops.inspect(&view.cwd, &cancel).await {
            Ok(project) => {
                show_checkout(&mut view, project);
                Some(view.to_value())
            }
            Err(_) => stored.filter(|stored| !stored.is_null()),
        }
    }

    /// The workspace the branch menu shows: a bound record with its checkout's branch, a
    /// project-folder session with the folder's checked-out branch.
    async fn workspace_view(&self, session: &str, cancel: &CancellationToken) -> Result<Workspace, ScmFailure> {
        let mut view = self.workspace(session)?;
        if view.is_bound() {
            self.follow_checkout_branch(&mut view, cancel).await?;
            return Ok(view);
        }
        match self.ops.inspect(&view.cwd, cancel).await {
            Ok(project) => show_checkout(&mut view, project),
            Err(failure) if failure.code() == Some(errors::WORKTREE_UNSUPPORTED_REPO) => {
                view.repo_common_dir = None;
                view.branch = None;
            }
            Err(other) => return Err(other),
        }
        Ok(view)
    }
}

/// The agent tool's spawn admission over this runtime's gate (`spawn-prep.mjs:127`
/// `enterWorkerSpawn`, `spawn-plan.mjs` `workspaceCwdLock`).
#[async_trait]
impl mixdog_agent::agent_tool::flow::world::SpawnAdmission for SessionWorkspaces {
    fn workspace_cwd_lock(&self, owner_ids: &[String]) -> Option<String> {
        let ids: Vec<&str> = owner_ids.iter().map(String::as_str).collect();
        self.inner.gate.workspace_cwd_lock(&ids)
    }

    async fn enter_worker_spawn(&self, owner_ids: &[String], cwd: &str) -> Result<Box<dyn Send>, String> {
        let ids: Vec<&str> = owner_ids.iter().map(String::as_str).collect();
        match self.inner.gate.enter_worker_spawn(&ids, cwd, &*self.inner).await {
            Ok(guard) => Ok(Box::new(guard)),
            Err(failure) => Err(thrown_message(&failure)),
        }
    }
}
