//! The context a turn runs in: what it is told besides its prompt, its call ids, and where its pictures are kept.

use super::*;

/// Callback returning Mixdog's mid-turn automatic compaction trigger (in tokens) for a live effective context window.
pub type MidTurnCompactionTrigger = Arc<dyn Fn(u64) -> Option<u64> + Send + Sync>;

/// Mid-turn automatic compaction configuration for a single ACP turn segment.
#[derive(Clone)]
pub struct MidTurnCompaction {
    pub trigger: MidTurnCompactionTrigger,
    /// Set on fresh sessions opened after a mid-turn rollover: if the session's first live `usage_update` is already
    /// at or over the trigger, mid-turn rollover is disabled for the rest of the turn.
    pub after_rollover: bool,
    /// Set by a turn that sent the rollover's `session/cancel` and then ended without rolling over (the agent failed or
    /// answered otherwise, its process ended, or the user stopped the turn): the agent's session holds answers Mixdog
    /// gave only to move it to a fresh session, and is not to be continued.
    pub left_behind: Arc<std::sync::atomic::AtomicBool>,
}

/// Async hook invoked once a terminal-steer prompt has been acknowledged and its frozen rows durably committed.
pub type PromptFlushedHook =
    Box<dyn FnOnce(Vec<mixdog_core_session::session::SteerInput>) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send>;

/// Ownership handoff of a reserved terminal-steer attempt into [`AgentSession::prompt_with_permit`].
/// Wrapped in a mutex so `TurnContext` remains `Sync` even for arbitrary `Send` `FnOnce` hooks.
pub struct PromptSteerHandoff {
    pub(super) inner: std::sync::Mutex<Option<(mixdog_core_session::session::run::SteerPermit, PromptFlushedHook)>>,
}

impl PromptSteerHandoff {
    pub fn new(permit: mixdog_core_session::session::run::SteerPermit, on_flushed: PromptFlushedHook) -> Self {
        Self { inner: std::sync::Mutex::new(Some((permit, on_flushed))) }
    }

    pub(crate) fn take(self) -> Option<(mixdog_core_session::session::run::SteerPermit, PromptFlushedHook)> {
        self.inner.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

/// Shared call-id allocator and monotonic synthetic counters across all segments of one logical ACP turn.
#[derive(Clone, Default)]
pub struct TurnCallIds {
    pub(super) inner: Arc<std::sync::Mutex<TurnCallIdState>>,
}

#[derive(Default)]
pub(super) struct TurnCallIdState {
    pub(super) issued: HashSet<String>,
    pub(super) handed: u64,
    pub(super) plans: u64,
    pub(super) pictures: u64,
}

impl TurnCallIds {
    pub(crate) fn issue(&self, session: &AgentSession, agent_id: &str, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = session.call_id_avoiding(agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn issue_handed(&self, session: &AgentSession, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.handed += 1;
        let agent_id = format!("mixdog-{}", state.handed);
        let id = session.call_id_avoiding(&agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn issue_plan(&self, session: &AgentSession, turn: &str, epoch: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.plans += 1;
        let agent_id = format!("plan-{}", state.plans);
        let id = session.call_id_avoiding(&agent_id, turn, epoch, |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }

    pub(crate) fn next_picture(&self) -> u64 {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        state.pictures += 1;
        state.pictures
    }

    pub(crate) fn issue_update(&self, session: &AgentSession, earlier: &str, start: u64) -> String {
        let mut state = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let id = session.claim_call_id_avoiding(|n| format!("{earlier}.update-{}", start.saturating_add(n - 1)), |id| state.issued.contains(id));
        state.issued.insert(id.clone());
        id
    }
}

/// What a turn is told besides its prompt.
pub struct TurnContext {
    pub turn: TurnId,
    /// The model the route names, for the usage report.
    pub model: String,
    /// The effort the route names: the tier the agent runs a model it lists at several (`tiers`).
    pub effort: Option<String>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub cancel: CancellationToken,
    /// The session's progress cell, which the worker views and a watchdog read; `None` where nothing reads one.
    pub progress: Option<watch::Sender<RunProgress>>,
    /// The session's tools as this turn runs a call of one; `None` for a turn that runs none.
    pub calls: Option<Arc<HandedCalls>>,
    /// Told each tool result the turn gains, with its card diff: the hook of the job that owns a sub-agent's turn.
    pub on_tool_result: Option<ToolResultHook>,
    /// Optional reserved terminal-steer permit handed directly to the ACP prompt writer so
    /// intent journaling, exposure tracking, aborting, and acknowledgement-gated settlement happen cleanly.
    pub prompt_permit: Option<PromptSteerHandoff>,
    /// Optional run port for ACP send-now (`turn/steer` -> prioritize) and capability-gated `_session/steering`.
    pub steer_port: Option<mixdog_core_session::session::RunPort>,
    /// Optional slot populated when ACP send-now cancels the running prompt so the outer loop sends the entry alone.
    pub send_now: Option<Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>>>,
    /// The header change that records the agent's session with the conversation. It is saved once the prompt is
    /// written to the agent and never before: a session is recorded only as holding what the prompt carried to it.
    pub record: Option<HeaderChange>,
    /// A percentage must be evaluated against each report, not against the guess before the first report.
    pub selected_window: crate::runs::AcpWindow,
    /// The session's attachments, used to resolve `AttachmentRef` parts in tool results and steering prompts.
    pub attachments: Option<Arc<dyn crate::runs::Attachments>>,
    /// Where the pictures the agent shows are kept; `None` for a turn whose pictures are shown nowhere.
    pub pictures: Option<Pictures>,
    /// The session's conversation transcript writer for assistant text and delivered user prompts.
    pub transcript: Option<TurnTranscript>,
    /// Set once the turn emits any visible output (text, reasoning, tool call, image card, or visible row).
    pub output_produced: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Live automatic compaction policy for mid-turn `usage_update` readings; `None` when mid-turn compaction is off.
    pub mid_turn_compaction: Option<MidTurnCompaction>,
    /// Shared logical-turn compaction guard across segments and outer continuation rounds.
    pub compaction_guard: mixdog_agent::limits::CompactionGuard,
    /// Shared call-id allocator across segments and rollovers of one logical turn.
    pub call_ids: TurnCallIds,
    /// Slot for an outer turn loop that may continue after this round (steers, completion reminder, Stop hook):
    /// a normal completion hands its trailing assistant commit here instead of committing before the outer loop decides.
    pub defer_final: Option<Arc<std::sync::Mutex<Option<ItemCommit>>>>,
    /// When true, `runs::serve_with_refusal` owns recovery for `max_tokens`/`refusal` and emits `acp-stopped-early`
    /// only if recovery is exhausted.
    pub defer_cut_short_notice: bool,
    /// Optional per-model/language tail reminder appended to post-rollover and recovery prompts.
    pub tail_reminder: Option<String>,
    /// The lane the images of the turn's tool results are fitted on.
    pub fit: Arc<dyn mixdog_core_api::domain::ext::ToolImageFitter>,
}

/// Where the pictures an agent shows are kept, and what reads a file it names as one.
#[derive(Clone)]
pub struct Pictures {
    pub keep: Arc<dyn crate::runs::Attachments>,
    pub files: Arc<dyn crate::files::TextFiles>,
    /// The folders the agent writes what it makes in: a file it names there, or in the session's folder, is read.
    pub homes: Vec<AbsPath>,
}

/// The largest picture file of the agent's that is kept: the attachment intake's encoded image limit.
pub const PICTURE_MAX_BYTES: u64 = 48 * 1024 * 1024;

pub(super) use mixdog_js::hex_digit as hex_val;

pub(crate) fn local_file_path(raw: &str) -> String {
    let Some(rest) = raw.strip_prefix("file://").or_else(|| raw.strip_prefix("FILE://")) else {
        return raw.to_owned();
    };
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let raw_bytes = rest.as_bytes();
    let mut decoded_bytes = Vec::with_capacity(raw_bytes.len());
    let mut i = 0;
    while i < raw_bytes.len() {
        if raw_bytes[i] == b'%'
            && i + 2 < raw_bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(raw_bytes[i + 1]), hex_val(raw_bytes[i + 2]))
        {
            decoded_bytes.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded_bytes.push(raw_bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8_lossy(&decoded_bytes).into_owned();
    let bytes = decoded.as_bytes();
    if bytes.len() >= 3 && bytes[0] == b'/' && bytes[1].is_ascii_alphabetic() && bytes[2] == b':' { decoded[1..].to_owned() } else { decoded }
}

impl Pictures {
    /// The bytes and the type of `picture`: decoded, or read from the file it names where that file is in the session's
    /// folder `cwd` or the agent's homes and is a picture by its name.
    pub(super) async fn bytes(&self, picture: Picture, cwd: &AbsPath) -> Option<(Vec<u8>, String)> {
        match picture {
            Picture::Inline { data, mime } => {
                let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
                (!bytes.is_empty() && bytes.len() as u64 <= PICTURE_MAX_BYTES).then_some((bytes, mime))
            }
            Picture::File(path) => {
                let path = local_file_path(&path);
                let extension = std::path::Path::new(&path).extension()?.to_str()?.to_ascii_lowercase();
                let mime = match extension.as_str() {
                    "png" => "image/png",
                    "jpg" | "jpeg" => "image/jpeg",
                    "webp" => "image/webp",
                    "gif" => "image/gif",
                    _ => return None,
                };
                let roots: Vec<AbsPath> = std::iter::once(cwd.clone()).chain(self.homes.iter().cloned()).collect();
                let place = crate::files::inside_file(self.files.as_ref(), &roots, &path).await?;
                let bytes = self.files.read_bytes(place, 0, PICTURE_MAX_BYTES + 1).await.ok()?;
                (!bytes.is_empty() && bytes.len() as u64 <= PICTURE_MAX_BYTES).then(|| (bytes, mime.to_owned()))
            }
        }
    }
}

/// What a turn's owner hears of each tool result: its card diff, where it has one.
pub type ToolResultHook = Arc<dyn Fn(Option<String>) + Send + Sync>;

#[must_use]
pub(crate) struct Compacting<'a>(&'a TurnContext);

impl Drop for Compacting<'_> {
    fn drop(&mut self) {
        self.0.mark(|progress, now| progress.compaction(false, now));
    }
}

impl TurnContext {
    pub(super) fn mark(&self, change: impl FnOnce(&mut RunProgress, i64)) {
        if let Some(progress) = &self.progress {
            let now = (self.now_ms)();
            progress.send_modify(|progress| change(progress, now));
        }
    }

    /// Marks a compaction until the guard drops: the summary has a limit of its own, longer than a silent agent is given.
    pub(crate) fn compacting(&self) -> Compacting<'_> {
        self.mark(|progress, now| progress.compaction(true, now));
        Compacting(self)
    }

    pub(crate) fn settle_progress(&self, end: &TurnEnd) {
        let stage = if matches!(end, TurnEnd::Failed { .. } | TurnEnd::Refused { .. } | TurnEnd::ContextOverflow { .. }) { "error" } else { "done" };
        self.mark(|progress, now| progress.settle(stage, now, false));
    }
}
