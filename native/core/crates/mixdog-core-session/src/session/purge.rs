//! `deleteSession`'s outside world over the process's own services: the store purge hooks bound
//! to the owners of the state they drop (`registerSessionPurgeHook`), and the delete seams.
//!
//! File state is dropped in maintenance-lane jobs, best effort as Node's hooks are; each hook
//! returns once its job has run, so the delete completes after every effect has landed.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use futures::future::BoxFuture;
use mixdog_agent::agent_tool::board::CancelAll;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns;
use mixdog_ai::warmer::chain::Warmer;
use mixdog_core_api::ids::ThreadId;
use mixdog_mcp::mcp_glue::McpScopes;
use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_services::memory::boot::MemoryStack;
use mixdog_services::memory::session_search::ingest::SessionSearchIngest;
use mixdog_tools::fs::ReadState;

use super::agent_registry::AgentRegistry;
use super::delete::DeleteSeams;
use super::delete::PurgeHook;
use super::delete::PurgeHooks;
use super::gateway_routes::GatewaySessionRoutes;
use super::shell_jobs::OwnedShells;
use super::tool_events::ToolEventsLog;
use super::worktree::WorktreeMaintenance;
use mixdog_store::schema::record::Header;

/// The memory service as the transcripts see it: what it holds of a deleted conversation, and the
/// read positions kept per transcript file.
#[async_trait]
pub trait ConversationMemory: Send + Sync {
    /// Drops the read positions and the recall entries of the conversations recorded as deleted
    /// (`mixdog_services::memory::deleted::record`).
    async fn forget_deleted_conversations(&self);

    /// Replaces a transcript line for line with `rewrite` of its text, its read position kept on
    /// the same line (`TranscriptIngest::rewrite_transcript`); whether the file changed.
    async fn rewrite_transcript(&self, path: &Path, rewrite: mixdog_services::memory::transcript::LineRewrite) -> std::io::Result<bool>;
}

#[async_trait]
impl ConversationMemory for MemoryStack {
    async fn forget_deleted_conversations(&self) {
        MemoryStack::forget_deleted_conversations(self).await;
    }

    async fn rewrite_transcript(&self, path: &Path, rewrite: mixdog_services::memory::transcript::LineRewrite) -> std::io::Result<bool> {
        self.transcripts().rewrite_transcript(path, rewrite).await
    }
}

/// The owners the purge hooks drop a deleted session's state from.
pub struct PurgeOwners {
    /// `resolvePluginData()`.
    pub data_dir: PathBuf,
    /// `mixdogHome()`: the conversation transcripts live under its `projects`.
    pub mixdog_home: PathBuf,
    pub maintenance: MaintenanceIo,
    /// The one read state of the read, edit and apply_patch tools.
    pub read_state: Arc<ReadState>,
    /// The prompt-cache warmer: its chain, turns, touch and idle-gap stores and warm use.
    pub warm: Arc<Warmer>,
    /// The memory service; `None` when memory is off.
    pub memory: Option<Arc<dyn ConversationMemory>>,
    /// The process's transcript writers: a deleted session's writer is stopped, its queued lines
    /// discarded and its later appends refused before its files go (`purgeSessionTranscripts`).
    pub transcripts: Option<Arc<super::transcript_writer::TranscriptFiles>>,
    /// The provider registry: each provider's connections of the session. What the Antigravity CLI keeps of it in files goes
    /// with them.
    pub providers: Arc<mixdog_ai::registry::providers::ProviderRegistry>,
    /// The agent tool's worker-turn observer.
    pub worker_turns: WorkerTurns,
    /// The worker index (`registry.forgetDeletedSession`).
    pub agents: Arc<AgentRegistry>,
    /// The desktop's auto-retention record (`sessionRetention.forget`).
    pub retention: Arc<dyn super::thread_settings::ArchiveRetention>,
}

/// `job` on the maintenance lane; resolves once it has run (Node's hooks write synchronously).
fn on_lane(maintenance: MaintenanceIo, job: impl FnOnce(&InLane<MaintenanceIo>) + Send + 'static) -> BoxFuture<'static, ()> {
    let submitted = maintenance.submit(&CancellationToken::new(), job);
    Box::pin(async move {
        match submitted {
            Ok(job) => {
                if job.await.is_err() {
                    tracing::warn!("session delete: a purge job did not run");
                }
            }
            Err(error) => tracing::warn!(?error, "session delete: a purge job was refused"),
        }
    })
}

/// A hook whose effect is already done when it returns.
fn done() -> BoxFuture<'static, ()> {
    Box::pin(std::future::ready(()))
}

fn hook(f: impl Fn(&str, &[String]) -> BoxFuture<'static, ()> + Send + Sync + 'static) -> Arc<dyn PurgeHook> {
    Arc::new(f)
}

/// `[A-Za-z0-9_-]+` (`SESSION_ID`).
fn stored_id(id: &str) -> bool {
    !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `cwdToProjectSlug(resolve(cwd))`.
pub fn project_slug(cwd: &str) -> String {
    let resolved = super::user_cwd::node_resolve(cwd).replace('\\', "/");
    let bytes = resolved.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    let resolved = if drive { format!("{}-{}", &resolved[..1], &resolved[2..]) } else { resolved };
    resolved.replace('/', "-")
}

/// What a session leaves once it is deleted: nothing uses it, and that it goes was decided with it.
const DELETED: mixdog_statefile::Last = mixdog_statefile::Last { unused: true, unchanged: true, allowed: true };

/// Whether the last check lets `path` of the data folder `data` go.
fn may_go(lane: &InLane<MaintenanceIo>, data: &Path, path: &Path) -> bool {
    mixdog_statefile::last_check(lane, &mixdog_statefile::kind_root(data, path), path, DELETED).is_ok()
}

/// `clearOffloadSessionSync`: the session's offloaded tool results (`*.txt`), then its folder.
fn clear_offloaded(lane: &InLane<MaintenanceIo>, data: &Path, dir: &Path) {
    let Ok(names) = mixdog_statefile::list_dir(lane, dir) else { return };
    for path in names.iter().filter(|name| name.ends_with(".txt")).map(|name| dir.join(name)) {
        mixdog_rt::job_progress();
        if may_go(lane, data, &path) {
            let _ = mixdog_statefile::remove_file(lane, &path);
        }
    }
    // `rmdirSync`: only an empty folder goes.
    if mixdog_statefile::list_dir(lane, dir).is_ok_and(|left| left.is_empty()) && may_go(lane, data, dir) {
        let _ = mixdog_statefile::remove_dir_all(lane, dir);
    }
}

/// `purgeSessionTranscripts`: `<id>.jsonl` and its rotated `.1` under each known cwd's project.
fn remove_transcripts(paths: &[PathBuf]) {
    for path in paths {
        let mut rotated = path.clone().into_os_string();
        rotated.push(".1");
        for target in [path.clone(), PathBuf::from(rotated)] {
            if let Err(failure) = mixdog_core_base::support::remove_file_forced(&target) {
                tracing::warn!(path = %target.display(), ?failure, "session delete: could not remove the transcript");
            }
        }
    }
}

/// `rmSync(dir, { recursive: true, force: true })` / `unlinkSync` that ignores what is gone: what a session that is deleted
/// leaves in `data`.
fn remove_all(lane: &InLane<MaintenanceIo>, data: &Path, targets: &[PathBuf]) {
    for target in targets {
        mixdog_rt::job_progress();
        if !may_go(lane, data, target) {
            continue;
        }
        let _ = match mixdog_statefile::metadata(lane, target) {
            Ok(meta) if meta.is_dir() => mixdog_statefile::remove_dir_all(lane, target),
            Ok(_) => mixdog_statefile::remove_file(lane, target),
            Err(error) => Err(error),
        };
    }
}

/// The owners of what a deleted session leaves in files outside its stored record.
pub struct FileOwners {
    /// `resolvePluginData()`.
    pub data_dir: PathBuf,
    /// `mixdogHome()`: the conversation transcripts live under its `projects`.
    pub mixdog_home: PathBuf,
    pub maintenance: MaintenanceIo,
    /// The one read state of the read, edit and apply_patch tools.
    pub read_state: Arc<ReadState>,
    pub memory: Option<Arc<dyn ConversationMemory>>,
    pub transcripts: Option<Arc<super::transcript_writer::TranscriptFiles>>,
}

/// The purge hooks that remove files ([`PurgeHooks`]' members of the same names).
pub struct FileHooks {
    pub transcript_export: Arc<dyn PurgeHook>,
    pub tool_result_offload: Arc<dyn PurgeHook>,
    pub transcripts: Arc<dyn PurgeHook>,
    pub read_cache: Arc<dyn PurgeHook>,
    pub connector_accounts: Arc<dyn PurgeHook>,
    pub compaction_archive: Arc<dyn PurgeHook>,
    pub scratch_dir: Arc<dyn PurgeHook>,
}

impl FileHooks {
    pub fn new(owners: FileOwners) -> Self {
        let FileOwners { data_dir, mixdog_home, maintenance, read_state, memory, transcripts: writers } = owners;
        let lane = maintenance;
        let data = data_dir.clone();
        let transcript_export = hook(move |id, _| {
            if !stored_id(id) {
                return done();
            }
            let path = super::transcript_export::export_path(&data, id);
            on_lane(lane, move |_| {
                if let Err(failure) = mixdog_core_base::support::remove_file_forced(&path) {
                    tracing::warn!(?failure, path = %path.display(), "session delete: could not remove the transcript export");
                }
            })
        });
        let data = data_dir.clone();
        let tool_result_offload = hook(move |id, _| {
            if id.is_empty() {
                return done();
            }
            let dir = data.join("tool-results").join(mixdog_core_run::run_host::artifact::safe_segment(id));
            let data = data.clone();
            on_lane(lane, move |lane| clear_offloaded(lane, &data, &dir))
        });
        let data = data_dir.clone();
        let transcripts = hook(move |id, cwds| {
            if !stored_id(id) {
                return done();
            }
            let projects = mixdog_home.join("projects");
            let cwd_paths: Vec<PathBuf> =
                cwds.iter().filter(|cwd| !cwd.is_empty()).map(|cwd| projects.join(project_slug(cwd)).join(format!("{id}.jsonl"))).collect();
            let (writers, memory, id, data) = (writers.clone(), memory.clone(), id.to_owned(), data.clone());
            Box::pin(async move {
                // The writers' own paths first, then the known cwds' (`knownPaths` and `cwds`): the
                // writer is stopped and refused from here on, so nothing recreates a file below.
                let mut paths = match &writers {
                    Some(writers) => writers.purge(&id).await,
                    None => Vec::new(),
                };
                for path in cwd_paths {
                    if !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                let recorded = memory.is_some();
                on_lane(lane, move |lane| {
                    if recorded && let Err(error) = mixdog_services::memory::deleted::record(lane, &data, &id, &paths) {
                        tracing::warn!(%error, "session delete: the recall entries could not be marked for removal");
                    }
                    remove_transcripts(&paths);
                })
                .await;
                // Not awaited: the database may still be opening. The record keeps what this leaves undone.
                if let Some(memory) = memory {
                    drop(mixdog_rt::spawn("session-delete-recall", mixdog_rt::TaskClass::Work, async move {
                        memory.forget_deleted_conversations().await;
                    }));
                }
            })
        });
        let read_cache = hook(move |id, _| {
            read_state.forget_session(id);
            let state = read_state.clone();
            Box::pin(async move { state.settle().await })
        });
        let data = data_dir.clone();
        let connector_accounts = hook(move |id, _| {
            let (data, id) = (data.clone(), id.to_owned());
            on_lane(lane, move |lane| {
                if let Err(error) = mixdog_mcp::connector_accounts::forget_conversation(lane, &data, &id) {
                    tracing::warn!(%error, "session delete: connector accounts not forgotten");
                }
            })
        });
        let data = data_dir.clone();
        let compaction_archive = hook(move |id, _| {
            if !stored_id(id) {
                return done();
            }
            // The archive (`deleteCompactionArchive`) and the pending sidecar a 1.4.5 daemon left
            // for jobs it never published (`removePendingSidecar`, `compaction-archive-capture.mjs:738`).
            let sessions = data.join("sessions");
            let paths = [format!("{id}.compaction-archive.jsonl"), format!("{id}.compaction-archive.pending")].map(|name| sessions.join(name));
            let data = data.clone();
            on_lane(lane, move |lane| remove_all(lane, &data, &paths))
        });
        let scratch_dir = hook(move |id, _| {
            let Some(dir) = mixdog_tools::exec::session_scratch_dir(&data_dir, id) else { return done() };
            // Earlier versions named the folder after the full id.
            let legacy = data_dir.join("scratch").join(id);
            let data = data_dir.clone();
            on_lane(lane, move |lane| remove_all(lane, &data, &[dir, legacy]))
        });
        Self { transcript_export, tool_result_offload, transcripts, read_cache, connector_accounts, compaction_archive, scratch_dir }
    }
}

impl PurgeHooks {
    /// The hooks bound to `owners`, in a booted 1.4.5 daemon's order.
    pub fn new(owners: PurgeOwners) -> Self {
        let PurgeOwners { data_dir, mixdog_home, maintenance, read_state, warm, memory, transcripts, providers, worker_turns, agents, retention } = owners;
        let provider_files = Arc::new(mixdog_ai::providers::antigravity_cli::SessionFiles::new(&data_dir, maintenance));
        let files = FileHooks::new(FileOwners { data_dir, mixdog_home, maintenance, read_state, memory, transcripts });
        let cache_warm = hook(move |id, _| {
            warm.purge_session(id);
            done()
        });
        let provider_connections = hook(move |id, cwds| {
            providers.release_session(id);
            let (files, id, cwds) = (provider_files.clone(), id.to_owned(), cwds.to_vec());
            Box::pin(async move { files.forget(&id, &cwds).await })
        });
        let worker_turns = hook(move |id, _| {
            worker_turns.forget(id);
            done()
        });
        let agent_status = hook(move |id, _| {
            let (agents, id) = (agents.clone(), id.to_owned());
            Box::pin(async move {
                agents.forget_deleted_session(&id).await;
            })
        });
        let retention = hook(move |id, _| {
            let (retention, id) = (retention.clone(), id.to_owned());
            Box::pin(async move {
                // A record that cannot be written never fails the delete (Node's `.catch` warns).
                if let Err(error) = retention.forget(&id).await {
                    tracing::warn!(%error, session = %id, "[mixdog-session] Could not forget the retention record");
                }
            })
        });
        Self::with_files(files, cache_warm, provider_connections, worker_turns, agent_status, retention)
    }

    /// The hooks over `files` and the hooks of the owners that keep a session's state in memory or in their own stores.
    pub fn with_files(
        files: FileHooks,
        cache_warm: Arc<dyn PurgeHook>,
        provider_connections: Arc<dyn PurgeHook>,
        worker_turns: Arc<dyn PurgeHook>,
        agent_status: Arc<dyn PurgeHook>,
        retention: Arc<dyn PurgeHook>,
    ) -> Self {
        let FileHooks { transcript_export, tool_result_offload, transcripts, read_cache, connector_accounts, compaction_archive, scratch_dir } = files;
        Self {
            transcript_export,
            tool_result_offload,
            transcripts,
            cache_warm,
            read_cache,
            provider_connections,
            connector_accounts,
            worker_turns,
            agent_status,
            compaction_archive,
            scratch_dir,
            retention,
        }
    }
}

/// [`DeleteSeams`] over the process's services.
pub struct SessionDeletion {
    /// `thread/deleted` on the app feed, with what ends when a conversation leaves the catalog.
    pub deleted: Arc<super::thread_edges::ThreadDeletions>,
    /// The memory service's session-search writer; `None` when memory is off.
    pub search: Option<Arc<SessionSearchIngest>>,
    pub worktrees: Arc<WorktreeMaintenance>,
    /// The background tasks (`cancelBackgroundTasks`).
    pub board: JobBoard,
    /// `statusRoutes` (`clearGatewaySessionRoute`).
    pub gateway_routes: GatewaySessionRoutes,
    /// The shells a closing session owns (`cancelOwnedShellTrees`).
    pub shells: Arc<dyn OwnedShells>,
    /// `<data>/tool-events.log`, the close metric.
    pub tool_events: Arc<ToolEventsLog>,
    /// The sessions' MCP scopes (`disconnectAll({ scopeId })` of the runtime's close).
    pub mcp_scopes: Arc<dyn McpScopes>,
    pub read_state: Arc<ReadState>,
    /// The agent definitions (`purgeAgentDefinition`); `None` where the process has none.
    pub agents: Option<Arc<dyn RetiredAgents>>,
    /// The external agents of the sessions an ACP agent runs: a session's agent process ends when it is closed, cleaned up
    /// or deleted, and is let go of while idle, keeping what the session approved and holds, when a worker parks (or its
    /// park fails) and when a non-worker unloads; a worker's stays across its unload. `None` where the process has none.
    pub agent_processes: Option<Arc<dyn SessionAgentProcesses>>,
    /// What other owners keep per session, let go of where the session's runtime unloads or the session ends.
    pub releases: SessionReleases,
}

/// A holder's release of one session's state.
pub type SessionRelease = Arc<dyn Fn(&str) + Send + Sync>;

/// The per-session state the core's registries keep, by the moment it is let go of. A release runs again for a session that
/// loads again, so each is safe to run any number of times.
#[derive(Default)]
pub struct SessionReleases {
    /// The session's runtime rested, still loaded: what it kept only for its next turn.
    pub rested: Vec<SessionRelease>,
    /// The session's runtime unloaded: what only that runtime used.
    pub unloaded: Vec<SessionRelease>,
    /// The session ended (closed for good or deleted): what the session itself owned. An end is an unload too.
    pub ended: Vec<SessionRelease>,
    /// The session was deleted: what must outlive a close (a closed session can still be asked of) goes. A delete is an end too.
    pub deleted: Vec<SessionRelease>,
}

impl SessionReleases {
    fn rested(&self, session_id: &str) {
        for release in &self.rested {
            release(session_id);
        }
    }

    fn unloaded(&self, session_id: &str) {
        for release in &self.unloaded {
            release(session_id);
        }
    }

    fn ended(&self, session_id: &str) {
        self.unloaded(session_id);
        for release in &self.ended {
            release(session_id);
        }
    }

    fn deleted(&self, session_id: &str) {
        for release in &self.deleted {
            release(session_id);
        }
    }
}

/// The process an external agent runs in for one session.
pub trait SessionAgentProcesses: Send + Sync {
    /// Whether this session currently has a running external agent process.
    fn has_running(&self, _session_id: &str) -> bool {
        false
    }
    /// Ends the session's agent with its whole process tree; a session with none has nothing to end.
    fn release(&self, session_id: &str);
    /// Lets go of the session's agent process where its agent is idle, keeping what the session approved and holds so its
    /// next turn reopens it; an agent that is not idle keeps running.
    fn release_idle(&self, session_id: &str);
    /// Lets go of the session's agent process while its Mixdog session stays loaded, a busy agent's once it is idle;
    /// `false` only while the agent's session is still opening, so the caller can retry later.
    fn release_idle_loaded(&self, session_id: &str) -> bool {
        self.release_idle(session_id);
        true
    }
    /// Resolves once the process tree of the session's agent let go of has exited; at once where none is exiting.
    fn released_exit<'a>(&'a self, _session_id: &'a str) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(std::future::ready(()))
    }
    /// The session's runtime unloaded while its agent process stays: the agent is not reopened before the session's
    /// next turn.
    fn unloaded(&self, session_id: &str);
    /// A turn of the session, one that can start sub-agents, began: what the agents its sub-agents run on need before
    /// a session opens is started now, and held until the session is let go of.
    fn turn_under_way(&self, _session_id: &str) {}
    /// Ends the session's agent process, waits until its own process tree exits, and removes any on-disk
    /// agent session files named by `header` (`acpSession`). Best-effort: never fails the delete flow.
    fn purge_session_storage<'a>(&'a self, _session_id: &'a str, _header: &'a Header) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        Box::pin(std::future::ready(()))
    }
}

/// `purgeAgentDefinition(agentId)` over the process's agent definitions.
#[async_trait]
pub trait RetiredAgents: Send + Sync {
    async fn purge(&self, agent_id: &str) -> Result<(), String>;
}

#[async_trait]
impl DeleteSeams for SessionDeletion {
    async fn purge_retired_agent(&self, agent_id: &str) -> Result<(), String> {
        match &self.agents {
            Some(agents) => agents.purge(agent_id).await,
            None => Ok(()),
        }
    }

    fn session_closed(&self, session_id: &str, reason: &str, header: &Header, closed_at_ms: i64) {
        self.tool_events.session_closed(session_id, header, reason, closed_at_ms);
    }

    fn tombstoned(&self, thread: &ThreadId) {
        self.deleted.tell(thread);
    }

    fn release_mcp_scope(&self, session_id: &str) {
        self.mcp_scopes.release(session_id);
        self.release_agent_process(session_id);
    }

    fn release_agent_process(&self, session_id: &str) {
        if let Some(agents) = &self.agent_processes {
            agents.release(session_id);
        }
    }

    async fn purge_agent_session_storage(&self, session_id: &str, header: &Header) {
        if let Some(agents) = &self.agent_processes {
            agents.purge_session_storage(session_id, header).await;
        }
    }

    fn has_running_agent_process(&self, session_id: &str) -> bool {
        self.agent_processes.as_ref().is_some_and(|agents| agents.has_running(session_id))
    }

    fn release_idle_agent_process(&self, session_id: &str) {
        if let Some(agents) = &self.agent_processes {
            agents.release_idle(session_id);
        }
    }

    fn release_idle_loaded_agent_process(&self, session_id: &str) -> bool {
        self.agent_processes.as_ref().is_none_or(|agents| agents.release_idle_loaded(session_id))
    }

    async fn agent_process_exited(&self, session_id: &str) {
        if let Some(agents) = &self.agent_processes {
            agents.released_exit(session_id).await;
        }
    }

    fn agent_process_unloaded(&self, session_id: &str) {
        if let Some(agents) = &self.agent_processes {
            agents.unloaded(session_id);
        }
    }

    fn agent_turn_under_way(&self, session_id: &str) {
        if let Some(agents) = &self.agent_processes {
            agents.turn_under_way(session_id);
        }
    }

    fn release_unloaded_runtime(&self, session_id: &str) {
        self.mcp_scopes.release_unloaded(session_id);
        self.read_state.release_session(session_id);
        self.releases.unloaded(session_id);
    }

    fn release_rested(&self, session_id: &str) {
        self.releases.rested(session_id);
    }

    fn session_ended(&self, session_id: &str) {
        self.releases.ended(session_id);
    }

    fn session_deleted(&self, session_id: &str) {
        self.releases.deleted(session_id);
    }

    async fn release_session_work(&self, session_id: &str, reason: &str) {
        self.shells.cancel_owned(&ThreadId::from(session_id));
        let cancel =
            CancelAll { reason: reason.to_owned(), execution_session_id: Some(session_id.to_owned()), notice: CancelNotice::Never, ..CancelAll::default() };
        self.board.cancel_all(&cancel);
        self.board.forget_session(session_id);
        self.gateway_routes.clear(session_id).await;
    }

    fn forget_session_search(&self, session_id: &str) {
        let Some(search) = self.search.as_ref() else { return };
        // The memory runtime owns the removal (its stop drains or revokes it, and refuses it once stopping).
        search.forget_session_owned(session_id);
    }

    async fn release_deleted_worktree(&self, session_id: &str) {
        if let Err(error) = self.worktrees.cleanup_deleted_session(session_id, &CancellationToken::new()).await {
            tracing::warn!(?error, "session delete: worktree not released");
        }
    }

    fn thread_deleted(&self, thread: &ThreadId) {
        self.deleted.publish(thread);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test setup")]
mod tests {
    use super::*;

    /// The memory service: whether the conversation was on record, and its transcript gone, when it was asked.
    struct Asked(PathBuf, PathBuf, tokio::sync::mpsc::UnboundedSender<(bool, bool)>);

    #[async_trait]
    impl ConversationMemory for Asked {
        async fn forget_deleted_conversations(&self) {
            let _ = self.2.send((self.0.exists(), !self.1.exists()));
        }

        async fn rewrite_transcript(&self, _: &Path, _: mixdog_services::memory::transcript::LineRewrite) -> std::io::Result<bool> {
            Ok(false)
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn a_delete_puts_the_conversation_on_record_and_has_its_recall_entries_removed() {
        let dir = tempfile::tempdir().unwrap();
        let (data_dir, cwd) = (dir.path().join("data"), dir.path().join("work").to_string_lossy().into_owned());
        let transcript = dir.path().join("projects").join(project_slug(&cwd)).join("sess_gone.jsonl");
        std::fs::create_dir_all(transcript.parent().unwrap()).unwrap();
        std::fs::write(&transcript, "{}\n").unwrap();
        let (asked, mut answers) = tokio::sync::mpsc::unbounded_channel();
        let record = data_dir.join("deleted-conversations").join("sess_gone.json");
        let hooks = FileHooks::new(FileOwners {
            data_dir,
            mixdog_home: dir.path().to_path_buf(),
            maintenance: mixdog_rt::testing::tokens().maintenance_io,
            read_state: Arc::new(ReadState::new(None)),
            memory: Some(Arc::new(Asked(record.clone(), transcript.clone(), asked))),
            transcripts: None,
        });
        hooks.transcripts.purge("sess_gone", std::slice::from_ref(&cwd)).await;
        assert_eq!(answers.recv().await, Some((true, true)));
        let kept: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
        assert_eq!(kept["transcripts"][0], transcript.to_string_lossy().as_ref());
    }
}
