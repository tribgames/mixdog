//! [`CompactorSource`] over `FreshCompactor::for_session`: a session's compaction pipeline as Node
//! wires it (`runFreshContextCompact`). This builds `FreshParts`, `TriggerSeams`, the fork source
//! (`SessionFork`) and the route resolver (`SummaryRoutes`) from the run's own rows, archive and
//! blobs plus what the session side supplies ([`CompactionWorld`]).

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::boundary::CompactSettings;
use mixdog_agent::compact::compactor::{FreshCompactor, FreshParts, HandoffSource, PlannedHandoff, SessionCompactor, TriggerSeams};
use mixdog_agent::compact::dropped::Redactor;
use mixdog_agent::compact::estimate::MediaMeter;
use mixdog_agent::compact::fresh::AttachmentSeam;
use mixdog_agent::compact::summary_run::SummaryMode;
use mixdog_agent::compact::triggers::ToolMediaMeter;
use mixdog_agent::env::{Clock, Compactor};
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::ProviderId;
use mixdog_store::schema::record::Header;
use serde_json::Value;

use mixdog_agent::compact::execution_tail::MessageRows;
use mixdog_agent::message::AgentMessage;

use super::assemble::CompactorInput;
use super::attachment_reference::ReferencedMedia;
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

pub struct SessionCompactors {
    world: Arc<dyn CompactionWorld>,
    clock: Arc<dyn Clock>,
    skills: Option<(Arc<mixdog_mcp::skill_catalog::SkillCatalog>, Arc<super::skill_session::HeaderSkillArm>)>,
    file_restore_io: Option<mixdog_rt::InteractiveIo>,
}

impl SessionCompactors {
    pub fn new(world: Arc<dyn CompactionWorld>, clock: Arc<dyn Clock>) -> Self {
        Self { world, clock, skills: None, file_restore_io: None }
    }

    pub fn with_skills(mut self, catalog: Arc<mixdog_mcp::skill_catalog::SkillCatalog>, arm: Arc<super::skill_session::HeaderSkillArm>) -> Self {
        self.skills = Some((catalog, arm));
        self
    }

    pub fn with_file_restore_io(mut self, io: mixdog_rt::InteractiveIo) -> Self {
        self.file_restore_io = Some(io);
        self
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
                match self.file_restore_io {
                    Some(io) => Some(Arc::new(mixdog_agent::compact::file_restore::DiskFileRestorer::new(cwd, io))
                        as Arc<dyn mixdog_agent::compact::file_restore::FileRestorer>),
                    None => cwd.map(|cwd| {
                        Arc::new(mixdog_agent::compact::file_restore::IndexOnlyFileRestorer::new(cwd))
                            as Arc<dyn mixdog_agent::compact::file_restore::FileRestorer>
                    }),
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
