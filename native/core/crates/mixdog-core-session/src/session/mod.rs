//! Sessions: one `SessionActor` per loaded thread, its `DurabilityTask`, the C0 control plane
//! and the thread directory (RL §5–§7, P §5, §7.2, §8, SM §6–§8, SPEC R9–R12, R26–R28).
//!
//! ```text
//!  RT-C   SessionHandle ── RunControl ──▶ ControlCell (ArcSwap: active run, queued ids,
//!           │                                          pending approval ids)
//!           │ ctl lane (32) ───────────────┐
//!           │ inbox (256) ───────────┐     │
//!  RT-W     ▼                        ▼     ▼
//!         SessionActor   select!{biased; ctl, acks, encodes, approval deadline, producers, inbox}
//!           ├─ projected state (validates new work) and acked state (the view and the feed)
//!           ├─ Outbox: accept order; record encodes on cpu-interactive, handed to durability in
//!           │          order (reorder buffer), released (applied + published) in order at ack
//!           ├─ Run task (≤ 1) ── RunPort ──▶ producer lane
//!           └─ DurabilityTask ── sole owner of the SessionLog (I1) ── one io-durability job in flight
//! ```
//!
//! Every thread runs on its own actor, durability task, channels and feed; nothing global
//! serializes turns. The only shared resources are the lanes (bounded, typed) and the
//! directory's sharded map, whose shard locks guard O(1) work only.

mod actor;
pub use actor::STOP_NOT_SAVED;
pub mod agent_activity;
#[cfg(test)]
mod agent_activity_tests;
pub mod agent_evidence;
mod agent_host;
pub mod agent_registry;
pub mod approval_surfaces;
pub mod archive_trees;
mod archived_read;
pub mod attachments;
pub mod auto_effort_mode;
pub mod auto_retention;
mod cards;
#[cfg(test)]
mod channel_notification_tests;
pub mod close;
#[cfg(test)]
mod completion_card_tests;
pub mod completion_holders;
mod completions;
mod control;
#[cfg(test)]
mod core_stop_tests;
pub mod delegation;
pub mod delete;
pub mod delivered;
mod directory;
pub mod dispatch_sessions;
mod durability;
#[cfg(test)]
mod durability_settled_tests;
pub mod failed_prompt;
pub mod failure_record;
#[cfg(any(test, feature = "test-support"))]
pub mod fixture_fs;
mod frames;
pub mod gateway_routes;
pub mod goal_lane;
pub mod goal_reminder;
#[cfg(test)]
mod handed_question_tests;
mod handle;
pub mod heartbeat_catalog;
pub mod heartbeat_host;
pub mod home_threads;
pub mod idle_auto_clear;
pub mod import_sessions;
pub mod isolated_workers;
mod job_wait;
pub mod lifecycle_hooks;
#[cfg(test)]
mod lifecycle_hooks_tests;
mod live_call;
mod live_end;
mod live_rows;
#[cfg(test)]
mod mcp_failure_tests;
mod message_reactions;
mod model_switch;
mod ops;
mod outbox;
mod owner_opens;
mod pending;
pub mod pending_read;
pub use mixdog_core_session_input::pending_resume;
mod phone_frame;
pub mod prewarm_signals;
#[cfg(test)]
mod prewarm_signals_tests;
pub mod prompt_notice;
pub mod purge;
pub mod reminders;
#[cfg(test)]
mod remote_control_tests;
#[cfg(feature = "replay-settled")]
mod replay_settled;
pub mod residency;
mod restore_hydrate;
#[cfg(test)]
mod resumed_tools_tests;
pub mod room_log;
#[cfg(test)]
mod room_questions_tests;
#[cfg(test)]
mod room_view_tests;
#[cfg(test)]
mod route_config_tests;
mod route_exclusions;
pub mod route_session;
pub mod route_setup;
pub mod run_stamps;
pub mod runtime_facts;
pub mod search_backfill;
pub mod secret_input;
pub mod setup_facts;
pub mod setup_ui;
pub mod shell_jobs;
pub mod shell_prompts;
pub mod skill_grants;
mod spinner;
#[cfg(test)]
mod start_hold_tests;
mod stats;
pub use mixdog_core_files::statusline_agents;
pub use mixdog_core_files::statusline_claude;
pub use mixdog_core_files::statusline_limits;
pub use mixdog_core_files::statusline_status;
mod stop;
pub mod sub_agent_retention;
pub mod thread_context;
pub mod thread_edges;
pub mod thread_list;
#[cfg(test)]
mod thread_list_overlay_tests;
pub mod thread_ops;
pub mod thread_settings;
pub mod thread_switches;
#[cfg(test)]
mod toast_tests;
mod tool_args_preview;
pub mod tool_events;
pub(crate) mod undo;
#[cfg(test)]
mod undo_read_tests;
#[cfg(test)]
mod undo_tests;
pub mod undo_work;
#[cfg(test)]
mod undo_work_tests;
pub mod workspace_sight;
pub use self::live_end::BuiltinSkills;
pub use self::live_end::done_verb;
pub mod read_trace;
mod reads;
mod routine_turn;
pub mod turn_warm;
pub use routine_turn::SendSettle;
pub mod agent_route;
pub mod approval_notification;
pub use mixdog_core_session_input::composer_image;
mod context_lens;
pub mod delegated_host;
#[cfg(test)]
mod durability_invariant_tests;
pub mod gateway_usage;
pub mod goal_recovery_host;
pub mod handoff_questions;
pub use mixdog_core_session_input::image_gate;
pub mod image_overlay_store;
pub mod image_recovery;
pub mod image_recovery_service;
pub mod inheritance;
mod mark_journal;
pub mod new_route;
pub mod new_task;
pub mod node_hidden;
pub mod notices;
pub mod prompt_history;
pub use mixdog_core_session_input::prompt_submission;
pub mod quota_lane;
pub mod quota_resume_host;
pub mod quota_resume_scheduler;
#[cfg(test)]
mod quota_resume_scheduler_rules_tests;
#[cfg(test)]
mod receipt_shed_tests;
pub mod report_runtime;
pub mod room_approval;
pub mod room_member;
pub mod route_cell;
pub mod run;
pub mod runtime_hooks;
mod seams;
pub mod session_options;
pub mod session_title;
pub use mixdog_core_session_input::staged_originals;
mod state;
pub mod store;
mod surface;
pub mod terminal_host;
pub mod transcript;
pub mod transcript_export;
pub mod transcript_writer;
pub mod tui_client_methods;
#[cfg(test)]
mod tui_client_methods_tests;
pub mod turn_actions;
#[cfg(test)]
mod turn_actions_tests;
pub mod turn_draft;
#[cfg(test)]
mod turn_durability_tests;
mod turn_gate;
mod turn_loop;
#[cfg(test)]
mod turn_loop_tests;
pub mod turn_ops;
#[cfg(test)]
mod turn_ops_tests;
pub mod turn_snapshot;
pub mod turn_snapshots;
#[cfg(test)]
mod turn_snapshots_tests;
mod usage_books;
mod usage_metadata;
pub mod user_cwd;
pub use mixdog_core_session_input::user_facts;
pub use mixdog_core_session_input::user_text;
mod view;
mod window;
pub mod worktree;

#[cfg(test)]
mod assembly_tests;
#[cfg(test)]
mod delete_idle_tests;
#[cfg(test)]
mod goal_lane_tests;
#[cfg(test)]
mod items_tail_tests;
#[cfg(test)]
mod new_task_tests;
#[cfg(test)]
mod phone_chat_tests;
#[cfg(test)]
mod recovery_kill_tests;
#[cfg(test)]
mod sensitive_carry_tests;
#[cfg(test)]
mod sensitive_record_tests;
#[cfg(test)]
mod session_grants_tests;
#[cfg(test)]
mod session_title_tests;
#[cfg(test)]
mod stop_race_tests;
#[cfg(test)]
mod store_burst_tests;
#[cfg(any(test, feature = "test-support"))]
#[path = "testing/mod.rs"]
pub mod testing;
#[cfg(any(test, feature = "test-support"))]
pub mod tests;
#[cfg(test)]
mod thread_fence_tests;
#[cfg(any(test, feature = "test-support"))]
pub mod thread_settings_rig;
#[cfg(test)]
mod turn_admission_tests;
#[cfg(test)]
mod view_pace_tests;

use std::sync::Arc;

use mixdog_core_api::ServerRequestSink;
use mixdog_rt::CpuInteractive;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;

pub use self::directory::ArrivingThreads;
#[cfg(any(test, feature = "test-support"))]
pub use self::directory::DurabilitySettling;
pub use self::directory::RowWrites;
pub use self::directory::SessionDirectory;
pub use self::directory::is_process_exit_reason;
pub use self::directory::turn_ended_at;
pub use self::handle::SessionHandle;
pub use self::model_switch::record_model_switch;
pub use self::prompt_history::Appended;
pub use self::prompt_history::FilePromptHistory;
pub use self::prompt_history::PromptHistoryStore;
pub use self::reads::transcript_row;
pub use self::reads::user_text_for_model;
pub use self::residency::SessionResidencySnapshot;
pub use self::run::CompactUsageReport;
pub use self::run::ItemCommit;
pub use self::run::RunError;
pub use self::run::RunPort;
pub use self::run::SteerInput;
pub use self::run::UsageReport;
pub use self::seams::AgentTurn;
pub use self::seams::AppendPosition;
pub use self::seams::BarrierError;
pub use self::seams::CloseIngest;
pub use self::seams::CommitRecord;
pub use self::seams::CrashedRows;
pub use self::seams::CrashedRun;
pub use self::seams::DraftSettings;
pub use self::seams::EmptyToolSurface;
pub use self::seams::EncodedRecord;
pub use self::seams::FeedFactory;
pub use self::seams::HeadRead;
pub use self::seams::NewThreadPlace;
pub use self::seams::NewThreadRoute;
pub use self::seams::NewThreadTools;
pub use self::seams::OpenedLog;
pub use self::seams::PrefixGuardSlot;
pub use self::seams::RecordCodec;
pub use self::seams::ResumedTools;
pub use self::seams::RoomMemberEvents;
pub use self::seams::RunFactory;
pub use self::seams::RunOutcome;
pub use self::seams::RunStart;
pub use self::seams::SensitiveMarks;
pub use self::seams::SessionLog;
pub use self::seams::SessionMeta;
pub use self::seams::TaskWorkspace;
pub use self::seams::ThreadStore;
pub use self::seams::ToolSurfaceSource;
pub use self::seams::Transcript;
pub use self::seams::TurnIngest;
pub use self::seams::WindowDivider;
pub use self::seams::WindowRead;
pub use self::store::MemoryCloseIngest;
pub use self::store::SessionSearchTurns;
pub use self::transcript::live_end;
pub use self::user_cwd::UserCwd;
pub mod runtime_release;
pub mod thread_state;
pub use self::route_exclusions::ExcludedTool;
pub use self::route_exclusions::SessionToolExclusions;
pub use self::route_exclusions::route_schema_family;
pub use self::store::CoreThreadFeeds;
pub use self::store::Projector;
pub use self::store::StoreCodec;
pub use self::store::StoreThreads;
pub use self::surface::HeaderToolSurfaces;
pub use self::surface::NoRouteExclusions;
pub use self::surface::RouteExclusions;
pub use self::transcript::LiveRow;
pub use self::transcript::StoredRows;
use mixdog_core_base::approvals::ApprovalIds;
use mixdog_core_base::approvals::Devices;

pub use mixdog_core_session_input::AdmitAll;
pub use mixdog_core_session_input::IntakeRefusal;
pub use mixdog_core_session_input::PromptIntake;

pub use mixdog_core_api::StartHold;

/// A turn of any origin started on a thread (`session-activity-signal.mjs`
/// `onSessionTurnStart`): the worker index clears the owner's release mark, and a Lead's pool row
/// reads running, and a worker's row counts the turn `turn`; it is ending
/// while its run is still held: a worker's row takes the turn's end; and it settled (`turn-settle.mjs:105`): a Lead's pool row
/// reads idle. A person's own message accepted on a thread (started or queued) is told too: an agent home's round trips
/// start over on it.
pub trait TurnStarts: Send + Sync {
    fn turn_started(&self, thread: &mixdog_core_api::ids::ThreadId, turn: &mixdog_core_api::ids::TurnId);
    fn turn_ending(&self, _thread: &mixdog_core_api::ids::ThreadId) {}
    fn turn_settled(&self, _thread: &mixdog_core_api::ids::ThreadId) {}
    fn person_typed(&self, _thread: &mixdog_core_api::ids::ThreadId) {}
    /// What must land in the thread before its next turn takes its prompt (`session-turn-prelude.mjs`), `None` with
    /// nothing owed: the start waits for it, and drops it when the start is stopped, so it can end at any of its awaits.
    fn before_turn(&self, _thread: &mixdog_core_api::ids::ThreadId) -> Option<futures::future::BoxFuture<'static, ()>> {
        None
    }
}

/// The core lifecycle's count of the sessions' running work (Node's `busySessions`, `daemon.mjs:452`, `busy.mjs` `sessionTurnBusy`):
/// with nobody attached the core does not stop itself while a session is busy (`maybeSelfShutdown` defers it: "A turn in flight
/// outlives every view"), and a stop that waits for the core to be idle waits for it.
pub trait CoreWork: Send + Sync {
    /// `thread` turned busy: it is running work, listed with `title`, until the hold drops.
    fn busy(&self, thread: &mixdog_core_api::ids::ThreadId, title: &str) -> Box<dyn BusyHold>;
}

/// A busy session's hold on the core ([`CoreWork::busy`]).
pub trait BusyHold: Send + Sync {
    /// Work under way: a confirmed stop runs `abort`, which carries the reason the work ends by, until the returned registration drops.
    fn run(&self, abort: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send + Sync>;
}

/// [`CoreWork`] of a core with no lifecycle: nothing is counted.
pub struct NoCoreWork;

impl CoreWork for NoCoreWork {
    fn busy(&self, _: &mixdog_core_api::ids::ThreadId, _: &str) -> Box<dyn BusyHold> {
        Box::new(NoCoreWork)
    }
}

impl BusyHold for NoCoreWork {
    fn run(&self, _: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send + Sync> {
        Box::new(())
    }
}

/// [`TurnStarts`] bound after the sessions exist: the agent registry reads the session
/// directory, which is built over the deps that carry this. Unbound, a turn start tells no one.
#[derive(Default)]
pub struct LateTurnStarts(std::sync::OnceLock<Arc<dyn TurnStarts>>);

impl LateTurnStarts {
    /// Binds the listener; a second bind is refused.
    pub fn bind(&self, listener: Arc<dyn TurnStarts>) -> Result<(), Arc<dyn TurnStarts>> {
        self.0.set(listener)
    }
}

impl TurnStarts for LateTurnStarts {
    fn turn_started(&self, thread: &mixdog_core_api::ids::ThreadId, turn: &mixdog_core_api::ids::TurnId) {
        if let Some(listener) = self.0.get() {
            listener.turn_started(thread, turn);
        }
    }

    fn turn_ending(&self, thread: &mixdog_core_api::ids::ThreadId) {
        if let Some(listener) = self.0.get() {
            listener.turn_ending(thread);
        }
    }

    fn turn_settled(&self, thread: &mixdog_core_api::ids::ThreadId) {
        if let Some(listener) = self.0.get() {
            listener.turn_settled(thread);
        }
    }

    fn person_typed(&self, thread: &mixdog_core_api::ids::ThreadId) {
        if let Some(listener) = self.0.get() {
            listener.person_typed(thread);
        }
    }

    fn before_turn(&self, thread: &mixdog_core_api::ids::ThreadId) -> Option<futures::future::BoxFuture<'static, ()>> {
        self.0.get()?.before_turn(thread)
    }
}

/// The wake of a worker session (`owner: "agent"`) that a background completion was queued for while it was idle: the
/// agent tool runs it as a task of the worker's owner, whose turn takes the queued completions as its input.
pub trait WorkerWakes: Send + Sync {
    /// Whether the agent tool takes the wake of `thread`, holding `handoff` while the wake is under way; `false` leaves the
    /// session to wake itself.
    fn wake(&self, thread: &mixdog_core_api::ids::ThreadId, handoff: WakeHandoff) -> bool;
}

/// A worker's wake handed to the agent tool. Let go before a turn of the session started (the wake's job could not start,
/// or ended before its turn), it leaves the session free to hand on its next wake; once a turn started it changes nothing.
pub struct WakeHandoff {
    out: Arc<std::sync::atomic::AtomicU64>,
    number: u64,
}

impl WakeHandoff {
    /// Hand-off `number` of the session whose hand-off out is `out`, marked out now.
    fn mark(out: Arc<std::sync::atomic::AtomicU64>, number: u64) -> Self {
        out.store(number, std::sync::atomic::Ordering::SeqCst);
        Self { out, number }
    }
}

impl Drop for WakeHandoff {
    fn drop(&mut self) {
        let _ = self.out.compare_exchange(self.number, 0, std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst);
    }
}

/// [`WorkerWakes`] bound once the agent tool is assembled over the sessions. Unbound, a worker wakes itself.
#[derive(Default)]
pub struct LateWorkerWakes(std::sync::OnceLock<Arc<dyn WorkerWakes>>);

impl LateWorkerWakes {
    /// Binds the agent tool's wakes; a second bind is refused.
    pub fn bind(&self, wakes: Arc<dyn WorkerWakes>) -> Result<(), Arc<dyn WorkerWakes>> {
        self.0.set(wakes)
    }
}

impl WorkerWakes for LateWorkerWakes {
    fn wake(&self, thread: &mixdog_core_api::ids::ThreadId, handoff: WakeHandoff) -> bool {
        self.0.get().is_some_and(|wakes| wakes.wake(thread, handoff))
    }
}

/// The lane tokens sessions use (RL §3, §13): open reads, encodes and decodes, durability.
#[derive(Clone, Copy, Debug)]
pub struct SessionLanes {
    pub cpu: CpuInteractive,
    pub io: InteractiveIo,
    pub durability: DurabilityIo,
}

pub struct SystemClock;

/// Per-thread bounds (RL §5.1, §6.2, §12.2; FORMAT.md §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SessionLimits {
    /// Actor inbox (C2 and C1 requests that need the actor).
    pub inbox: usize,
    /// Actor control lane (abort, steer, decisions, run ends).
    pub control_lane: usize,
    /// Steer entries waiting for the run's next model-call boundary.
    pub steer_queue: usize,
    /// Producer lane (runs and internal section producers).
    pub producer_lane: usize,
    /// Normal durability window: unacked records and their encoded bytes.
    pub window_records: usize,
    pub window_bytes: usize,
    /// Control reserve on top of the normal window: run status, approvals, steer entries.
    pub reserve_records: usize,
    pub reserve_bytes: usize,
    /// Most encoded bytes in one group commit (`DURABILITY_WINDOW_BYTES`).
    pub batch_bytes: usize,
    /// Released-in-order backlog behind an unacked record before producers are paused.
    pub outbox_entries: usize,
    /// UI window kept in the view (RL §5.5): newest visible items.
    pub view_items: usize,
}

impl Default for SessionLimits {
    fn default() -> Self {
        Self {
            inbox: 256,
            control_lane: 32,
            steer_queue: 16,
            producer_lane: 64,
            window_records: 64,
            window_bytes: 4 << 20,
            reserve_records: 16,
            reserve_bytes: 256 << 10,
            batch_bytes: mixdog_store::schema::frame::DURABILITY_WINDOW_BYTES as usize,
            outbox_entries: 1024,
            view_items: 200,
        }
    }
}

/// A fresh 128-bit feed epoch (P §6.1), lowercase hex.
fn new_epoch() -> mixdog_core_api::ids::FeedEpoch {
    mixdog_core_api::ids::FeedEpoch::from(uuid::Uuid::new_v4().simple().to_string())
}

/// A fresh time-ordered id (turns, queue entries, items created by the core).
fn new_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Everything a session needs from the rest of the core. Built once by the composition root;
/// every thread shares the same `Arc`.
pub struct SessionDeps {
    pub store: Arc<dyn ThreadStore>,
    /// The transcript-cache books of this store's open sessions: a session id names a book of this store only.
    pub cache_tail: Arc<mixdog_ai::cache_tail::Books>,
    pub codec: Arc<dyn RecordCodec>,
    pub transcript: Arc<dyn Transcript>,
    pub prompts: Arc<dyn PromptHistoryStore>,
    pub runs: Arc<dyn RunFactory>,
    pub surfaces: Arc<dyn ToolSurfaceSource>,
    /// The tool definitions a `thread/start` thread begins with.
    pub new_tools: Arc<dyn NewThreadTools>,
    /// The route a `thread/start` thread begins on (its draft's pick, else the config's default).
    pub new_route: Arc<dyn NewThreadRoute>,
    /// The draft's workflow and orchestration mode a new task applies before its route.
    pub draft_settings: Arc<dyn DraftSettings>,
    /// The tool surface and prompt an emptied thread (`thread/clear` with `rebuildPrompt`) are composed again with.
    pub empty_surface: Arc<dyn EmptyToolSurface>,
    /// The folder a `thread/start` of `kind: task` begins in.
    pub task_workspace: Arc<dyn TaskWorkspace>,
    /// The registered Projects and the draft's worktree step for the threads the desktop starts and forks.
    pub new_place: Arc<dyn NewThreadPlace>,
    /// The receipts of the new tasks `thread/start` starts: a request that arrives again starts no second task.
    pub new_tasks: Arc<new_task::NewTaskReceipts>,
    /// The tool surface a stored thread opened for use takes (`_refreshResumedTools`).
    pub resumed_tools: Arc<dyn ResumedTools>,
    /// A room member's handed-off questions moved or its approval resolved: its room follows.
    pub room_members: Arc<dyn RoomMemberEvents>,
    /// The rooms' side of the listing: `thread/read` of a room's log carries the room as its list row does.
    pub rooms: Arc<dyn thread_list::ListRooms>,
    /// Released on user input or a deliverable notification, ending a passive `task wait` or
    /// shell hold of the thread as today.
    pub wakes: Arc<mixdog_tools::exec::WakeHub>,
    /// The session-search copy, written once per completed turn.
    pub search: Arc<dyn TurnIngest>,
    /// The memory ingest when a thread unloads or the core shuts down.
    pub memory: Arc<dyn CloseIngest>,
    /// The conversation transcripts the memory watcher tails, which each turn appends to;
    /// `None` writes none.
    pub transcripts: Option<Arc<transcript_writer::TranscriptFiles>>,
    /// The sensitive values a running turn's session gains (its search rows are replaced).
    pub sensitive: Arc<dyn SensitiveMarks>,
    /// The cwd files under the data dir (`user-cwd.mjs`).
    pub user_cwd: UserCwd,
    /// The prompt-attachment store user text reads offloaded parts from.
    pub attachments: user_facts::AttachmentStore,
    /// The process's "Allow for this session" grants (`processSessionGrants`): one bound over every session.
    pub session_grants: Arc<mixdog_tools::policy::SessionGrantRegistry>,
    /// The originals a composer staged ahead of a message: a turn submission claims the ones it
    /// names (`claimStagedOriginals`), and `thread/stageAttachmentOriginal` stages into it.
    pub staged_originals: Arc<staged_originals::StagedOriginals>,
    /// The turn intake of a message's attachments (`preparePromptSubmissionForProvider`), before anything is claimed.
    pub prompt_intake: Arc<dyn PromptIntake>,
    pub feeds: Arc<dyn FeedFactory>,
    /// Every turn's workspace admission (`admitTurnWorkspace`), held until the turn settles.
    pub turn_admission: Arc<dyn worktree::TurnAdmission>,
    pub server_requests: Arc<dyn ServerRequestSink>,
    pub approval_ids: Arc<dyn ApprovalIds>,
    pub devices: Arc<dyn Devices>,
    pub clock: Arc<dyn Clock>,
    /// Told of every turn start (today's `onSessionTurnStart`).
    pub turn_starts: Arc<dyn TurnStarts>,
    /// Takes the wake of an idle worker a completion was queued for ([`WorkerWakes`]).
    pub worker_wakes: Arc<dyn WorkerWakes>,
    /// The core's hold on new turn starts (the lifecycle's `hold_gate`, [`StartHold`]). A core with no lifecycle never holds.
    pub start_hold: tokio::sync::watch::Receiver<StartHold>,
    /// The core lifecycle's count of the busy sessions ([`CoreWork`]).
    pub core_work: Arc<dyn CoreWork>,
    /// Told when a thread's actor starts and stops (the handed-off question copies follow it).
    pub runtime_hooks: Arc<dyn runtime_hooks::RuntimeHooks>,
    /// The read-only snapshots a settled turn made are removed (`turn_snapshots.rs`).
    pub snapshots: Arc<dyn turn_snapshots::TurnSnapshots>,
    /// The desktop notices a turn's end and a failed save raise (`notices.rs`).
    pub notices: Arc<dyn notices::SessionNotices>,
    /// The automatic session titles: a Lead turn's first prompt and its third completed exchange title the session.
    /// `None` titles nothing.
    pub titles: Option<Arc<session_title::TitleHooks>>,
    /// Announces a settings scope changed to every client (`notifySettingsChanged(scope)`): `ui/settings/changed`.
    pub settings_changed: Arc<dyn Fn(&str) + Send + Sync>,
    /// The turn review: `thread/revertTurnReview` and `thread/revertTurnReviewFile` answer from it.
    pub turn_review: Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>,
    /// The saved requests and the fork behind `thread/askSide` and `thread/cancelSide`.
    pub side: Arc<dyn turn_ops::SideQuestions>,
    /// The compaction engine and hooks behind `thread/compact/start`.
    pub compaction: Arc<dyn turn_ops::ManualCompaction>,
    /// The target route's compaction policy `thread/inheritancePreflight` measures a conversation on.
    pub inherit: Arc<dyn inheritance::InheritanceFit>,
    /// The route change the session applies: a clear takes its environment reset from it.
    pub route_change: Arc<dyn route_session::RouteChange>,
    /// What `thread/delete` does outside the session and its store.
    pub deletion: Arc<dyn delete::DeleteSeams>,
    /// The store purge hooks a delete runs, in 1.4.5's order.
    pub purge: delete::PurgeHooks,
    /// The Goal runtime the session's turns start, settle and continue.
    pub goals: Arc<dyn goal_lane::SessionGoals>,
    /// What a Goal continuation reads of the session: its todo list, and the background work it
    /// waits on (`goal-facade-api.mjs` `goalContinuation`).
    pub todos: Arc<dyn mixdog_tools::state::todo::TodoStore>,
    pub work: Arc<dyn mixdog_core_run::run_host::guards::RunningWork>,
    /// The agent tool's status for a session, published as its `agents` section when a job of
    /// the session is added or finishes (`agent_activity.rs`).
    pub agent_status: Arc<dyn agent_activity::AgentStatus>,
    /// The context gauge (`thread/contextStatus`) the load's status pass reads for the display fields
    /// (`syncContextStats` → `syncContextDisplayFields`).
    pub context_status: Arc<dyn thread_context::ContextStatusHost>,
    /// The session's live workspace (`getLiveWorkspace`), published by the load's pass and after its `cwd`/`workspace` move.
    pub live_workspace: Arc<dyn worktree::LiveWorkspace>,
    /// The code-graph prewarm this session's events schedule and wake (`prewarm_signals.rs`).
    pub code_graph_prewarm: Arc<dyn prewarm_signals::CodeGraphPrewarmSignals>,
    /// The user hooks this session's life fires: `SessionStart`, `UserPromptSubmit`, `Stop`, `StopFailure`,
    /// `SessionEnd` and `CwdChanged` (`lifecycle_hooks.rs`).
    pub lifecycle: Arc<dyn lifecycle_hooks::LifecycleHooks>,
    /// The session's shell-job strip at load (`shell_jobs::ShellStrips`).
    pub shell_strips: Arc<dyn shell_jobs::ShellStrips>,
    /// The agent-status sources this session's actor emits (an approval wait, a stored record).
    pub agent_signals: Arc<dyn agent_activity::AgentSignals>,
    /// `agentDisplayName`: a sub-agent's approval card names who asks by it (`delegation::approval_surface`).
    pub agent_names: Arc<dyn delegation::AgentNames>,
    /// The quota-resume queue a quota-failed turn queues its resume on.
    pub quota: quota_lane::SessionQuota,
    pub lanes: SessionLanes,
    pub limits: SessionLimits,
    /// The writer of `<data>/gateway-usage.local.jsonl`: one event per completed ask.
    pub gateway_usage: gateway_usage::GatewayUsage,
    /// The prompt-cache warmer told of each turn's start (`noteTurnForCacheWarm`).
    pub warm: Arc<dyn turn_warm::TurnWarmth>,
    /// The built-in skills a live turn hides the loads of (`builtinSkillNamesFor`).
    pub builtin_skills: Arc<dyn BuiltinSkills>,
    /// The one archive authority every reader and writer of a session's archive state goes through
    /// ([`mixdog_store::archive_state`], [`archive_trees`]).
    pub archive: Arc<mixdog_store::archive_state::ArchiveStates>,
    /// Who can still deliver a completion to a session: what its completion receipts are kept for.
    pub completion_holders: Arc<completion_holders::CompletionHolders>,
    /// `surfaceGeneration`: a delete moves it (`session-delete.mjs` `invalidatePreSessionToolSurface()`).
    /// A `thread/resume` attaches to a live thread and retargets no runtime, so it does not (Node's
    /// `resume.mjs` bumps because it swaps the runtime's current session); a thread loaded from disk is
    /// checked once anyway, having no applied key in this process.
    pub surface: mixdog_core_base::surface::SurfaceGeneration,
}

/// Wall-clock milliseconds since the Unix epoch, for record and resolution timestamps.
pub trait Clock: Send + Sync + 'static {
    fn now_ms(&self) -> i64;
    /// Resolves once this clock reads `at_ms` or later. The process clock waits on the core ticker; a virtual clock
    /// resolves when it is advanced past `at_ms`.
    fn until_ms(&self, at_ms: i64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        let wait = std::time::Duration::from_millis(u64::try_from(at_ms.saturating_sub(self.now_ms())).unwrap_or(0));
        Box::pin(mixdog_rt::ticker::ticker().wait_until(std::time::Instant::now() + wait))
    }

    /// Resolves `after` from now: the session's debounce of its usage writes waits on it (Node's `setTimeout`), so a replay
    /// holds it to the recording's timing.
    fn sleep(&self, after: std::time::Duration) -> futures::future::BoxFuture<'static, ()> {
        Box::pin(mixdog_rt::time::sleep(after))
    }
}
impl Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        // On a replay's clock, the replay's wall clock (mixdog_rt::virtual_clock).
        let since = mixdog_rt::wall_clock!().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
        i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
    }
}
/// The same wall clock for the agent tool, its job board and its worker turns
/// (`mixdog_agent::env::Clock`, a separate trait from the session layer's).
impl mixdog_agent::env::Clock for SystemClock {
    fn now_ms(&self) -> i64 {
        Clock::now_ms(self)
    }
}
/// A new session id as Node mints it (`mintSessionId`, `session-id.mjs`): `sess_<pid>_<counter>_<ms>_<32 hex>`, the counter a
/// process-wide sequence that starts at the time of the first mint.
fn new_session_id(now_ms: i64) -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: std::sync::OnceLock<AtomicU64> = std::sync::OnceLock::new();
    let counter = NEXT
        .get_or_init(|| AtomicU64::new(mixdog_rt::wall_clock!().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64)))
        .fetch_add(1, Ordering::Relaxed);
    format!("sess_{}_{counter}_{now_ms}_{}", std::process::id(), uuid::Uuid::new_v4().simple())
}
