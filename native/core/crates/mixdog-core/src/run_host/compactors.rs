//! [`CompactorSource`] over `FreshCompactor::for_session`: a session's compaction pipeline as Node
//! wires it (`runFreshContextCompact`). This builds `FreshParts`, `TriggerSeams`, the fork source
//! (`SessionFork`) and the route resolver (`SummaryRoutes`) from the run's own rows, archive and
//! blobs plus what the session side supplies ([`CompactionWorld`]).

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::boundary::CompactSettings;
use mixdog_agent::compact::compactor::{FreshCompactor, FreshParts, HandoffSource, ItemIds, PlannedHandoff, SessionCompactor, TriggerSeams};
use mixdog_agent::compact::dropped::Redactor;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::file_restore::{DiskFileRestorer, FileRestorer, IndexOnlyFileRestorer, SessionReads};
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::recap::RecapStore;
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::compact::triggers::ToolMediaMeter;
use mixdog_agent::env::{Clock, Compactor};
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ProviderId;
use mixdog_rt::{InLane, InteractiveIo};
use mixdog_store::schema::record::Header;
use serde_json::Value;

use mixdog_agent::compact::execution_tail::MessageRows;
use mixdog_agent::message::AgentMessage;

use super::assemble::CompactorInput;
use super::attachment_placement::ReadAccess;
use super::attachment_reference::ReferencedMedia;
use super::compose_parts::LateDirectory;
use super::host_seams::CompactorSource;
use super::message_row::{message_of, row_of};
use super::summary_routes::{ForkSender, SavedRequest, SessionFork, SummaryHost, SummaryRoutes};

/// What a compaction reads of the session beyond the run's own rows, archive and blobs. Each field
/// is built for one session at one moment (the media meter sees its attachments).
pub struct CompactionFacts {
    /// The session's priced media (`MediaLowering`).
    pub media: Arc<dyn MediaMeter>,
    /// The same store, sized for tool-result media (`MediaLowering`).
    pub tool_media: Arc<dyn ToolMediaMeter>,
    /// The route's provider takes PDFs natively.
    pub native_pdf: bool,
    /// The attachment store the compaction references media through (`ReferencedMedia`).
    pub attachments: Arc<dyn AttachmentSeam>,
    /// The same attachments, for what a send learns of its route; `None` where nothing takes them out.
    pub sent_media: Option<Arc<ReferencedMedia>>,
    /// The session's sensitive-value redaction of stored rows (Node `_messagesForDisk`).
    pub redactor: Arc<dyn Redactor>,
    /// The runtime around the summary route plan.
    pub summary: Arc<dyn SummaryHost>,
    /// The side-question store's saved request of the session, if any.
    pub saved_request: Option<SavedRequest>,
    /// Sends the forked summary request.
    pub fork_sender: Arc<dyn ForkSender>,
}

/// The session side of a compaction.
#[async_trait]
pub trait CompactionWorld: Send + Sync + 'static {
    /// The session's facts, for the compaction settings the run was given. Runs once per turn, ahead of its first request.
    async fn facts(&self, thread: &ThreadId, header: &Header, prior: &[Value], settings: &CompactSettings) -> CompactionFacts;
    /// Wraps the plan when its fork source has to be bound at handoff rather than assembly.
    fn handoff(&self, _thread: &ThreadId, _header: &Header, _clock: &Arc<dyn Clock>, planned: PlannedHandoff) -> Arc<dyn HandoffSource> {
        Arc::new(planned)
    }
    /// The saved `config.compaction` object, the one `normalizeCompactionSummaryMode` reads
    /// (`fresh-context.mjs:113`); `None` when the install saved none.
    fn compaction_config(&self) -> Option<Value>;
    /// `retireCompactionFork(sessionId)`: a compaction rewrote the session's transcript, so the
    /// request the side-question store saved no longer holds the history a later compaction must
    /// summarize.
    fn retire_fork(&self, thread: &ThreadId);
}

/// What bringing files back from disk after a compaction needs of the process.
pub struct FileRestore {
    pub io: mixdog_rt::InteractiveIo,
    /// How the session's own `read` answers a path.
    pub access: Arc<dyn ReadAccess>,
    /// `sensitive_scopes(&[home, mixdog home, data dir])`: files under them are never restored.
    pub secrets: Arc<Vec<Vec<String>>>,
}

/// The files a compaction of `thread` may bring back: those its `read` opens unasked, credentials never.
struct ThreadReads {
    thread: ThreadId,
    access: Arc<dyn ReadAccess>,
    secrets: Arc<Vec<Vec<String>>>,
}

#[async_trait]
impl SessionReads for ThreadReads {
    /// What cannot be told, as of a session that is not loaded, is not read.
    async fn may_read(&self, path: &Path) -> bool {
        self.access.may_read(&self.thread, &path.to_string_lossy()).await == Some(true)
    }

    fn holds_secrets(&self, _lane: &InLane<InteractiveIo>, path: &Path) -> bool {
        mixdog_workspace::sensitive::is_sensitive(path, &self.secrets)
    }
}

pub struct SessionCompactors {
    world: Arc<dyn CompactionWorld>,
    clock: Arc<dyn Clock>,
    skills: Option<(Arc<mixdog_mcp::skill_catalog::SkillCatalog>, Arc<super::skill_session::HeaderSkillArm>)>,
    file_restore: Option<FileRestore>,
    recaps: Option<RecapStores>,
    items: Option<Arc<LateDirectory>>,
}

/// The items of one conversation as its store holds them.
struct ThreadItems {
    directory: Arc<LateDirectory>,
    thread: ThreadId,
}

#[async_trait]
impl ItemIds for ThreadItems {
    async fn item_ids(&self) -> HashMap<String, String> {
        let Some(directory) = self.directory.directory() else { return HashMap::new() };
        let rows = directory.model_context(&self.thread).read().await.unwrap_or_default();
        rows.iter().filter_map(|(item, row)| Some((message_of(row).ok()?.message_id?, item.as_str().to_owned()))).collect()
    }
}

/// The memory's recaps of a conversation (its id and folder).
pub type RecapStores = Arc<dyn Fn(&str, &str) -> Option<Arc<dyn RecapStore>> + Send + Sync>;

impl SessionCompactors {
    pub fn new(world: Arc<dyn CompactionWorld>, clock: Arc<dyn Clock>) -> Self {
        Self { world, clock, skills: None, file_restore: None, recaps: None, items: None }
    }

    pub fn with_skills(mut self, catalog: Arc<mixdog_mcp::skill_catalog::SkillCatalog>, arm: Arc<super::skill_session::HeaderSkillArm>) -> Self {
        self.skills = Some((catalog, arm));
        self
    }

    pub fn with_file_restore(mut self, restore: FileRestore) -> Self {
        self.file_restore = Some(restore);
        self
    }

    pub fn with_recaps(mut self, recaps: RecapStores) -> Self {
        self.recaps = Some(recaps);
        self
    }

    pub fn with_items(mut self, directory: Arc<LateDirectory>) -> Self {
        self.items = Some(directory);
        self
    }

    /// `None` where memory is off, for the app or this conversation, and for a sub-agent's, which memory does not take.
    fn recaps(&self, thread: &ThreadId, header: &Header) -> Option<Arc<dyn RecapStore>> {
        if mixdog_core_session::session::session_options::memory_ingest_off(header) || mixdog_store::agent_mode::is_agent_owner(header) {
            return None;
        }
        let stores = self.recaps.as_ref()?;
        stores(thread.as_str(), &super::resume_tools::header_cwd(header).to_string_lossy())
    }
}

/// `normalizeCompactionSummaryMode(config.compaction)`: the saved `summaryMode`, else the previous
/// release's boolean `useMaintainer === false` as `self`.
fn summary_mode(config: Option<&Value>) -> SummaryMode {
    let mode = config.and_then(|c| c.get("summaryMode")).and_then(Value::as_str);
    let maintainer = config.and_then(|c| c.get("useMaintainer")).and_then(Value::as_bool);
    SummaryMode::normalize(mode, maintainer)
}

/// `positiveInt(sessionRef.compaction.conversationThresholdTokens)`.
fn conversation_threshold(header: &Header) -> Option<u64> {
    mixdog_agent::agent_tool::scope::positive_int(header.get("compaction").and_then(|c| c.get("conversationThresholdTokens")))
}

#[async_trait]
impl CompactorSource for SessionCompactors {
    async fn compactor(&self, thread: &ThreadId, header: &Header, prior: &[Value], input: CompactorInput) -> Option<Arc<dyn Compactor>> {
        let (fresh, sent_media) = self.fresh(thread, header, prior, input).await?;
        Some(Arc::new(super::retiring_compactor::RetiringCompactor::new(fresh, self.world.clone(), thread.clone(), sent_media)))
    }
}

impl SessionCompactors {
    /// The session's compactor and the attachments it sends; `None` when the session knows no boundary (Node has no policy).
    async fn fresh(
        &self,
        thread: &ThreadId,
        header: &Header,
        prior: &[Value],
        input: CompactorInput,
    ) -> Option<(Arc<FreshCompactor>, Option<Arc<ReferencedMedia>>)> {
        let (session, sent_media) = self.session(thread, header, prior, input).await;
        let (planned, config) = PlannedHandoff::for_session(&session)?;
        let summary = self.world.handoff(thread, header, &self.clock, planned);
        Some((Arc::new(FreshCompactor { parts: session.parts, triggers: Some(session.triggers), summary: Some(summary), config }), sent_media))
    }

    /// What the session's compactor is wired from: the world's facts of the session, its settings and its summary plan.
    async fn session(&self, thread: &ThreadId, header: &Header, prior: &[Value], input: CompactorInput) -> (SessionCompactor, Option<Arc<ReferencedMedia>>) {
        let facts = self.world.facts(thread, header, prior, &input.settings).await;
        let provider = header.get("provider").and_then(Value::as_str).map_or("", mixdog_js::js_trim);
        let parts = Arc::new(FreshParts {
            media: facts.media,
            replay_owner: ProviderId::from(provider),
            rows: Arc::new(CompactionRows(input.rows)),
            archive: input.archive,
            attachments: facts.attachments,
            redactor: facts.redactor,
            blobs: input.blobs,
            recaps: self.recaps(thread, header),
            ids: self.items.as_ref().map(|directory| Arc::new(ThreadItems { directory: directory.clone(), thread: thread.clone() }) as Arc<dyn ItemIds>),
            skills: self.skills.as_ref().map(|(catalog, arm)| {
                Arc::new(super::skill_session::CompactionSkills {
                    catalog: catalog.clone(),
                    arm: arm.clone(),
                    thread: thread.clone(),
                    cwd: super::resume_tools::header_cwd(header),
                }) as Arc<dyn mixdog_agent::compact::skills::CurrentSkills>
            }),
            file_restore: {
                let cwd = super::resume_tools::header_cwd(header);
                let cwd = (!cwd.as_os_str().is_empty()).then_some(cwd);
                match &self.file_restore {
                    Some(restore) => {
                        let reads = Arc::new(ThreadReads { thread: thread.clone(), access: restore.access.clone(), secrets: restore.secrets.clone() });
                        Some(Arc::new(DiskFileRestorer::new(cwd, restore.io, reads)) as Arc<dyn FileRestorer>)
                    }
                    None => cwd.map(|cwd| Arc::new(IndexOnlyFileRestorer::new(cwd)) as Arc<dyn FileRestorer>),
                }
            },
        });
        let session = SessionCompactor {
            settings: input.settings,
            parts,
            triggers: TriggerSeams { tool_media: facts.tool_media, native_pdf: facts.native_pdf },
            fork: Arc::new(SessionFork::new(facts.saved_request, self.clock.clone(), facts.fork_sender)),
            resolver: Arc::new(SummaryRoutes::new(facts.summary)),
            summary_mode: summary_mode(self.world.compaction_config().as_ref()),
            conversation_threshold_tokens: conversation_threshold(header),
        };
        (session, facts.sent_media)
    }
}

/// The rows a compaction measures and archives: Node measures each message as it now is. A
/// message the run holds unchanged is its stored row; one the compaction rewrote (a shed body, a
/// dropped replay) or built (the recovery reminder) is the row it is written as.
pub(crate) struct CompactionRows(pub Arc<dyn MessageRows>);

impl MessageRows for CompactionRows {
    fn row(&self, message: &AgentMessage) -> Value {
        let stored = self.0.row(message);
        // A row found by id is the message's only while the message is still what was read from it.
        let unchanged = !stored.is_null()
            && (message.message_id.is_none()
                || message_of(&stored).is_ok_and(|was| was.message == message.message && (message.stored.is_none() || was.stored == message.stored)));
        if unchanged { stored } else { row_of(message) }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_agent::compact::file_restore::DiskReadOutcome;
    use mixdog_rt::{CancellationToken, LaneToken};

    use super::*;

    /// How a session's `read` answers: refuses `denied.rs`, and is not known at all where the session is not loaded.
    struct Answers {
        loaded: bool,
    }

    #[async_trait]
    impl ReadAccess for Answers {
        async fn may_read(&self, _: &ThreadId, path: &str) -> Option<bool> {
            self.loaded.then(|| !path.ends_with("denied.rs"))
        }
    }

    /// What a compaction puts into a conversation without being asked: only a file the session's own `read` opens unasked, and
    /// never one that holds credentials, whatever `read` says.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_file_comes_back_only_where_read_opens_it_unasked_and_never_a_secret() {
        let dir = tempfile::tempdir().unwrap();
        let root = mixdog_workspace::pathguard::canonical(dir.path()).unwrap();
        let (base, tokens) = (root.clone(), mixdog_rt::testing::tokens());
        let written = tokens.durability_io.submit(&CancellationToken::new(), move |lane| {
            for name in ["open.rs", "denied.rs", ".env", "server.pem", "id_ed25519", ".npmrc"] {
                mixdog_statefile::append_file(lane, &base.join(name), b"content\n").unwrap();
            }
            mixdog_statefile::append_file(lane, &base.join("data.bin2"), b"\x00\x01\x02").unwrap();
        });
        written.unwrap().await.unwrap();
        let restorer = |loaded| {
            let reads = ThreadReads { thread: ThreadId::from("sess_a"), access: Arc::new(Answers { loaded }), secrets: Arc::default() };
            DiskFileRestorer::new(Some(root.clone()), tokens.interactive_io, Arc::new(reads))
        };
        let open = restorer(true);
        assert!(matches!(open.read_slice("open.rs", None, 1_000).await, DiskReadOutcome::Content(slice) if slice.body == "content"));
        assert_eq!(open.read_slice("gone.rs", None, 1_000).await, DiskReadOutcome::Deleted);
        // Only Windows takes two leading slashes for another machine's share; elsewhere they name a local file.
        let share = cfg!(windows).then_some("//host/share/open.rs");
        for refused in ["denied.rs", ".env", "server.pem", "id_ed25519", ".npmrc", "data.bin2"].into_iter().chain(share) {
            assert_eq!(open.read_slice(refused, None, 1_000).await, DiskReadOutcome::Unavailable, "{refused}");
        }
        assert_eq!(restorer(false).read_slice("open.rs", None, 1_000).await, DiskReadOutcome::Unavailable, "a session not loaded");
    }
}
