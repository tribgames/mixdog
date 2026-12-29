//! The run's transcript entry: a wire [`Message`] plus the metadata the loop
//! and the transcript need (why a user message exists, how a tool call ended).

use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::ToolCall;

/// How a tool call ended, as the transcript and the UI show it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ToolKind {
    Normal,
    /// Served from the result cache: the body of an earlier identical call.
    CacheHit,
    Error,
    /// The call was answered without running (dedup, guard, limit).
    Skipped,
}

/// Node's `toolTiming` (`tool-batch/finalize.mjs`): the marks of one tool call, in wall-clock milliseconds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ToolTiming {
    pub dispatch_started_at: i64,
    pub execution_started_at: i64,
    pub execution_completed_at: i64,
    pub postprocess_started_at: i64,
    pub result_completed_at: i64,
}

/// Why a user message is in the transcript. Only [`Source::Steering`] and
/// [`Source::StreamCutRecovery`] change the wire lowering.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Steering,
    TaskNotification,
    TurnLimit,
    MaxOutputRecovery,
    StreamCutRecovery,
    RefusalRecovery,
    ContentFilterRecovery,
    /// A hook or reminder the runtime appended.
    Hook,
    /// A skill body a tool result delivered.
    Skill,
    /// Prose carried over from another app: the user's own voice whatever it
    /// looks like.
    Import,
    CompactSummary,
    CompactContext,
    ActiveTurnContinuation,
    CompactExecutionRecovery,
    /// The skills a compaction kept, reloaded or restored (compact-skill-window, -reload,
    /// -restore).
    CompactSkillWindow,
    CompactSkillReload,
    CompactSkillRestore,
    /// Deterministic exploration index and bounded fresh disk excerpts restored at compaction.
    CompactFileRestore,
    /// A skill the user named or the model selected (skill-context, skill-selection), the
    /// skill-update notice, a held request and a room line.
    SkillContext,
    SkillSelection,
    SkillUpdateNotice,
    HeldRequest,
    AgentRoom,
    /// Text-only copy compaction keeps of an omitted tool-call turn.
    CompactExecutionText,
    GoalContinuation,
    GoalCloseout,
    /// A schedule's output posted into its owner's home thread.
    ScheduleResult,
    /// The assistant `.` that closes an injected context turn.
    ContextAck,
}

impl Source {
    fn wire(self) -> Option<MessageSource> {
        match self {
            Self::Steering => Some(MessageSource::Steering),
            Self::StreamCutRecovery => Some(MessageSource::StreamCutRecovery),
            _ => None,
        }
    }
}

/// The stored row a message was read from, as stored, with its text held once: a `content` that is a string, of any
/// length, is the shared text the message's own content is, and the row keeps its place (`null` under the key) so the
/// row made again ([`Self::to_map`]) is the stored one, key order included.
// `Eq`: only then are two `Arc`s of one row equal without reading it, and every request compares the transcript's.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StoredRow {
    row: serde_json::Map<String, mixdog_protocol::JsonValue>,
    text: Option<mixdog_protocol::SharedText>,
}

impl StoredRow {
    pub fn new(mut row: serde_json::Map<String, mixdog_protocol::JsonValue>) -> Self {
        let text = match row.get_mut("content") {
            Some(content) if content.is_string() => match content.take() {
                mixdog_protocol::JsonValue::String(text) => Some(mixdog_protocol::SharedText::from(text)),
                _ => None,
            },
            _ => None,
        };
        Self { row, text }
    }

    /// A field of the row. The `content` held as the shared text is not one: [`Self::content`] reads it.
    pub fn get(&self, key: &str) -> Option<&mixdog_protocol::JsonValue> {
        if key == "content" && self.text.is_some() {
            return None;
        }
        self.row.get(key)
    }

    pub fn contains_key(&self, key: &str) -> bool {
        self.row.contains_key(key)
    }

    /// The row's `content`, whichever way it is held.
    pub fn content(&self) -> Option<std::borrow::Cow<'_, mixdog_protocol::JsonValue>> {
        match &self.text {
            Some(text) => Some(std::borrow::Cow::Owned(mixdog_protocol::JsonValue::String(text.to_string()))),
            None => self.row.get("content").map(std::borrow::Cow::Borrowed),
        }
    }

    /// The row as stored.
    pub fn to_map(&self) -> serde_json::Map<String, mixdog_protocol::JsonValue> {
        let mut row = self.row.clone();
        if let Some(text) = &self.text {
            row.insert("content".to_owned(), mixdog_protocol::JsonValue::String(text.to_string()));
        }
        row
    }

    /// The row's fields, without a content held as text (`null` in its place).
    pub fn fields(&self) -> &serde_json::Map<String, mixdog_protocol::JsonValue> {
        &self.row
    }

    /// The row without the content held as text, and that text.
    pub(crate) fn parts(&self) -> (&serde_json::Map<String, mixdog_protocol::JsonValue>, Option<&mixdog_protocol::SharedText>) {
        (&self.row, self.text.as_ref())
    }
}

impl From<serde_json::Map<String, mixdog_protocol::JsonValue>> for StoredRow {
    fn from(row: serde_json::Map<String, mixdog_protocol::JsonValue>) -> Self {
        Self::new(row)
    }
}

/// Structured marker for compaction-generated runtime archive stubs so handoff rendering recognizes
/// them without matching text templates.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CompactStub {
    /// Whole execution group stand-in generated by `execution_tail::group_stand_in`.
    ArchivedGroup,
    /// Tool result body replaced by an archive pointer in `execution_tail::shrink_group`.
    ArchivedToolResult,
    /// Assistant message with one or more tool call argument objects replaced by archive pointers
    /// in `execution_tail::shrink_group` (holds those tool call ids).
    ArchivedToolArgs(Vec<String>),
    /// Tool result whose observation was superseded in `observation::supersede_observation`,
    /// carrying the clean replacement text without the archive origin suffix.
    SupersededObservation { without_archive: String },
}

#[derive(Clone, PartialEq, Debug)]
pub struct AgentMessage {
    pub message: Message,
    pub source: Option<Source>,
    /// Compaction-generated runtime archive stub metadata, if this message was rewritten by Compact.
    pub compact_stub: Option<CompactStub>,
    /// Recovery ladders: the attempt number the prompt belongs to.
    pub attempt: Option<u32>,
    pub submission_ids: Vec<String>,
    pub message_id: Option<String>,
    /// User messages: how many images went with only their smaller copy because the original could not be found
    /// (`meta.transcript.originalImagesMissing`; 0 writes nothing).
    pub originals_missing: u32,
    /// A message a drain took in: the entry's `transcriptMeta`, written into `meta.transcript` when the row is first
    /// made (a row read back keeps what it stored).
    pub transcript_meta: Option<mixdog_protocol::JsonValue>,
    /// User messages: a person typed it, as its submission recorded (`meta.transcript.typed`). A row from before the
    /// record carries none, and only such a row is classified by its text.
    pub typed: bool,
    /// Tool messages only.
    pub tool_kind: Option<ToolKind>,
    /// Tool messages only: when the call ran (Node `toolTiming`); `None` for a call that did not run.
    pub tool_timing: Option<ToolTiming>,
    /// Assistant messages only.
    pub stop_reason: Option<StopReason>,
    /// Assistant messages only: reasoning text kept for the transcript view;
    /// it is not part of the wire message.
    pub reasoning: Option<String>,
    /// Assistant messages only: the tail reminder the request carried.
    pub turn_reminder: Option<String>,
    /// Assistant messages only (Node `providerMetadata`): the provider's
    /// per-turn binding, e.g. the account routing a later turn of the same
    /// conversation resumes. Passed through the loop untouched; reasoning
    /// items and reasoning content ride in `message`'s provider replay.
    pub provider_metadata: Option<mixdog_protocol::JsonValue>,
    /// User and tool messages: the effort the turn or step ran at (read from
    /// the stored row's metadata by the host).
    pub effort: Option<crate::effort::EffortSnapshot>,
    /// Tool messages only (Node `uiDiff`): the call's card diff, from the result's `meta.uiDiff`.
    /// The host stores it on the row; it is never wire text.
    pub ui_diff: Option<String>,
    /// Tool messages only (Node `toolMeta`): the structured side channel of the result (`code`, `missing`,
    /// optional `ownerSessionId`), from the result's `meta` when that is a tool meta. The host stores it on the
    /// row and the live item shows it; it is never wire text.
    pub tool_meta: Option<mixdog_protocol::JsonValue>,
    /// An `agent` call's result only (Node `agentTaskIds`): the ids of the jobs the call started, none as `[]`.
    pub agent_task_ids: Option<Vec<String>>,
    /// The stored row this message was read from, exactly as stored (see the host message codec):
    /// whatever the typed fields do not hold (timings, usage counters, envelope extras) is written
    /// back from it, and a field the run changed is written over it.
    pub stored: Option<std::sync::Arc<StoredRow>>,
}

impl AgentMessage {
    pub fn new(message: Message) -> Self {
        Self {
            message,
            source: None,
            compact_stub: None,
            attempt: None,
            submission_ids: Vec::new(),
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            typed: false,
            tool_kind: None,
            tool_timing: None,
            stop_reason: None,
            reasoning: None,
            turn_reminder: None,
            provider_metadata: None,
            effort: None,
            ui_diff: None,
            tool_meta: None,
            agent_task_ids: None,
            stored: None,
        }
    }

    pub fn user(text: impl Into<String>) -> Self {
        Self::new(Message::new(Role::User, Content::Text(text.into().into())))
    }

    pub fn user_content(content: Content) -> Self {
        Self::new(Message::new(Role::User, content))
    }

    pub fn sourced(source: Source, text: impl Into<String>) -> Self {
        let mut message = Self::user(text);
        message.source = Some(source);
        message
    }

    pub fn with_attempt(mut self, attempt: u32) -> Self {
        self.attempt = Some(attempt);
        self
    }

    pub fn assistant(content: impl Into<String>, tool_calls: Vec<ToolCall>) -> Self {
        let mut message = Message::new(Role::Assistant, Content::Text(content.into().into()));
        message.tool_calls = tool_calls;
        Self::new(message)
    }

    pub fn tool_result(call_id: impl Into<String>, content: Content, kind: ToolKind) -> Self {
        let mut message = Message::new(Role::Tool, content);
        message.tool_call_id = Some(call_id.into());
        message.is_error = kind == ToolKind::Error;
        let mut entry = Self::new(message);
        entry.tool_kind = Some(kind);
        entry
    }

    pub fn tool_text(call_id: impl Into<String>, text: impl Into<String>, kind: ToolKind) -> Self {
        Self::tool_result(call_id, Content::Text(text.into().into()), kind)
    }

    pub fn role(&self) -> Role {
        self.message.role
    }

    pub fn tool_calls(&self) -> &[ToolCall] {
        &self.message.tool_calls
    }

    pub fn tool_call_id(&self) -> Option<&str> {
        self.message.tool_call_id.as_deref()
    }

    pub fn text(&self) -> String {
        content_text(&self.message.content)
    }

    /// The message as the provider receives it.
    pub fn wire(&self) -> Message {
        let mut message = self.message.clone();
        message.source = self.source.and_then(Source::wire);
        message.turn_reminder = self.turn_reminder.clone().filter(|text| !text.is_empty());
        message.account_routing = self.account_routing();
        message.served_by = self.served_by();
        message.message_id = self.message_id.clone();
        message.gemini_metadata = self.provider_metadata.as_ref().and_then(|m| m.get("gemini")).cloned();
        message.media_taken = self.provider_metadata.as_ref().and_then(|m| m.get("media")).cloned();
        message.sent_request_tail =
            self.stored.as_ref().and_then(|row| row.get("meta")).and_then(|meta| meta.get("sentRequestTail")) == Some(&mixdog_protocol::JsonValue::Bool(true));
        message.typed = self.typed && self.message.role == Role::User;
        message
    }

    /// The stored `providerMetadata.accountRouting` (`{ provider, accountId, sessionAccountId }`), when
    /// it names a provider and an account.
    fn account_routing(&self) -> Option<mixdog_core_api::domain::provider::AccountRouting> {
        let routing = self.provider_metadata.as_ref()?.get("accountRouting")?;
        let text = |key: &str| routing.get(key).and_then(mixdog_protocol::JsonValue::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(mixdog_core_api::domain::provider::AccountRouting {
            provider: text("provider")?,
            account_id: text("accountId")?,
            session_account_id: text("sessionAccountId"),
        })
    }

    /// The stored `providerMetadata.servedBy` (`{ provider, model }`).
    pub(crate) fn served_by(&self) -> Option<mixdog_core_api::domain::provider::ServedBy> {
        let served = self.provider_metadata.as_ref()?.get("servedBy")?;
        let text = |key: &str| served.get(key).and_then(mixdog_protocol::JsonValue::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        Some(mixdog_core_api::domain::provider::ServedBy { provider: text("provider")?, model: text("model")? })
    }

    /// What the provider reported the reasoning kept on this turn to take (`providerMetadata.reasoningTokens`); `None` where it
    /// reported nothing and on a turn stored before the figure was.
    pub fn reported_reasoning_tokens(&self) -> Option<u64> {
        self.provider_metadata.as_ref()?.get("reasoningTokens")?.as_u64()
    }

    /// Whether the turn says which provider served it.
    pub(crate) fn names_its_server(&self) -> bool {
        self.served_by().is_some() || self.account_routing().is_some()
    }

    /// Whether a request to `provider` for `model` carries the reasoning this turn recorded.
    pub(crate) fn sends_reasoning_to(&self, provider: &str, model: &str) -> bool {
        if self.message.role != Role::Assistant {
            return false;
        }
        let mut origin = Message::new(Role::Assistant, Content::Text(String::new().into()));
        origin.served_by = self.served_by();
        origin.account_routing = self.account_routing();
        mixdog_ai::registry::egress::replay_side::carries_encrypted(&origin, provider, model)
    }

    /// Ids of the tool calls an assistant message carries: its call list
    /// first, then `tool_use` blocks of its native block list.
    pub fn assistant_call_ids(&self) -> Vec<String> {
        if self.message.role != Role::Assistant {
            return Vec::new();
        }
        let mut ids: Vec<String> = Vec::new();
        let mut add = |id: &str| {
            if !id.is_empty() && !ids.iter().any(|seen| seen == id) {
                ids.push(id.to_owned());
            }
        };
        for call in &self.message.tool_calls {
            add(&call.id);
        }
        if let Some(blocks) = self.message.assistant_blocks.as_ref().and_then(|blocks| blocks.as_array()) {
            for block in blocks {
                if block.get("type").and_then(|t| t.as_str()) == Some("tool_use")
                    && let Some(id) = block.get("id").and_then(|id| id.as_str())
                {
                    add(id);
                }
            }
        }
        ids
    }
}

/// Text of a content value: text parts, `[Image]` for an image, other parts
/// dropped; joined with newlines.
pub fn content_text(content: &Content) -> String {
    match content {
        Content::Text(text) => text.to_string(),
        Content::Parts(parts) => parts
            .iter()
            .filter_map(|part| match part {
                ContentPart::Text(text, _) => Some(text.as_str()),
                ContentPart::Image(_) => Some("[Image]"),
                ContentPart::File { .. } | ContentPart::Document { .. } => None,
            })
            .filter(|text| !text.is_empty())
            .collect::<Vec<_>>()
            .join("\n"),
    }
}
