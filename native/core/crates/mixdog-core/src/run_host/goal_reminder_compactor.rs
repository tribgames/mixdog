//! The run's compactor with the session's Goal reminder (`pre-send-compact.mjs`): the savings
//! preview prices the reminder the pass would attach (`preSendCompactDecision`), the pass marks and
//! reads it (`compactBeforeSend`) and gives it to the kept latest request (`goalReminderText`), and
//! the session's pending reminder is cleared once the compaction carried it: when its result was
//! adopted or the pass failed or was cancelled (`acknowledgeGoalReminder`), never when it was
//! skipped or changed nothing. The session's reading of a request the run has not measured comes through it too: its
//! provider pressure (`resolveContextTokensWithSource` over `session.contextPressureBaseline*`) and its unanchored mark.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::env::{CompactError, CompactOutput, CompactRequest, Compactor, SessionPressure};
use mixdog_agent::message::AgentMessage;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_session::session::run::RunPort;

pub struct GoalReminderCompactor {
    inner: Arc<dyn Compactor>,
    port: RunPort,
}

impl GoalReminderCompactor {
    pub fn new(inner: Arc<dyn Compactor>, port: RunPort) -> Self {
        Self { inner, port }
    }
}

/// The pending reminder a pass carries: acknowledged when it is dropped unless kept, so a cancelled
/// pass clears it as Node's aborted one does.
struct Carried {
    port: Option<RunPort>,
    revision: u64,
}

impl Carried {
    async fn acknowledge(mut self) {
        if let Some(port) = self.port.take() {
            let _ = port.acknowledge_goal_reminder(self.revision).await;
        }
    }

    fn keep(mut self) {
        self.port = None;
    }
}

impl Drop for Carried {
    fn drop(&mut self) {
        if let Some(port) = self.port.take() {
            let revision = self.revision;
            // The run's token fired: the acknowledgement still reaches the session.
            tokio::spawn(async move {
                let _ = port.closing().acknowledge_goal_reminder(revision).await;
            });
        }
    }
}

fn with_prefix<'a>(request: &CompactRequest<'a>, prefix: &'a str) -> CompactRequest<'a> {
    CompactRequest {
        messages: request.messages,
        budget_tokens: request.budget_tokens,
        trigger: request.trigger.clone(),
        require_reduction: request.require_reduction,
        reference_latest_attachments: request.reference_latest_attachments,
        active_turn: request.active_turn,
        latest_user_prefix: prefix,
        tail_reminder: request.tail_reminder,
        spent: request.spent,
    }
}

#[async_trait]
impl Compactor for GoalReminderCompactor {
    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        self.inner.estimate_tokens(messages)
    }

    fn results_in(&self, messages: &[AgentMessage]) -> usize {
        self.inner.results_in(messages)
    }

    fn unwritten_tokens(&self, messages: &[AgentMessage]) -> u64 {
        self.inner.unwritten_tokens(messages)
    }

    fn merge_due(&self, messages: &[AgentMessage]) -> bool {
        self.inner.merge_due(messages)
    }

    fn merges_ahead(&self, messages: &[AgentMessage], ahead: Option<&mixdog_agent::compact::history::HeldHistory>) -> bool {
        self.inner.merges_ahead(messages, ahead)
    }

    fn leaves_merge(&self, messages: &[AgentMessage]) -> bool {
        self.inner.leaves_merge(messages)
    }

    fn said_digest(&self, messages: &[AgentMessage]) -> Option<u64> {
        self.inner.said_digest(messages)
    }

    async fn prepare(&self, messages: &[AgentMessage]) {
        self.inner.prepare(messages).await;
    }

    async fn session_pressure(&self, messages: &[AgentMessage], tools: &[ToolDefinition]) -> SessionPressure {
        // A reading that cannot be had prices as none: the run's own estimate stands.
        self.port.session_pressure(messages.to_vec(), tools.to_vec()).await.unwrap_or_default()
    }

    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        // A reminder that cannot be read prices as none (`snapshotPendingGoalReminder` returns null).
        let prefix = self.port.compaction_goal_reminder(true).await.ok().flatten().map(|reminder| reminder.content).unwrap_or_default();
        self.inner.reduces(&with_prefix(request, &prefix)).await
    }

    async fn summary_reduces(&self, request: &CompactRequest<'_>) -> bool {
        self.inner.summary_reduces(request).await
    }

    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        self.compact_with(request, None).await
    }

    async fn compact_prepared(
        &self,
        request: CompactRequest<'_>,
        prepared: &mixdog_agent::compact::prep::PreparedSummary,
    ) -> Result<CompactOutput, CompactError> {
        self.compact_with(request, Some(prepared)).await
    }

    fn summary_prep(&self) -> Option<Arc<mixdog_agent::compact::prep::SummaryPrep>> {
        self.inner.summary_prep()
    }

    fn can_prepare_summary(&self) -> Result<(), &'static str> {
        self.inner.can_prepare_summary()
    }

    fn pin_summary(&self) -> Option<Arc<dyn Compactor>> {
        self.inner.pin_summary()
    }

    async fn prepare_summary(
        &self,
        part: mixdog_agent::compact::prep::Part,
        messages: &[AgentMessage],
        ahead: Option<&mixdog_agent::compact::history::HeldHistory>,
        by: &mixdog_agent::compact::prep::Preparation,
    ) -> Option<Result<mixdog_agent::compact::compactor::Handoff, CompactError>> {
        self.inner.prepare_summary(part, messages, ahead, by).await
    }

    async fn adopted(&self, messages: &[AgentMessage]) {
        self.inner.adopted(messages).await;
    }

    async fn preflight_attachments(&self, messages: &[AgentMessage]) -> Option<mixdog_agent::compact::fresh::Preflight> {
        self.inner.preflight_attachments(messages).await
    }

    fn cut_media(&self, messages: &[AgentMessage], excess: mixdog_agent::compact::triggers::MediaExcess) -> bool {
        self.inner.cut_media(messages, excess)
    }

    fn request_media(&self, messages: &[AgentMessage]) -> bool {
        self.inner.request_media(messages)
    }

    fn resized(&self, seated: &mixdog_agent::env::SeatedRoute) -> Option<Arc<dyn Compactor>> {
        let inner = self.inner.resized(seated)?;
        Some(Arc::new(Self::new(inner, self.port.clone())))
    }
}

impl GoalReminderCompactor {
    /// The pass with the Goal reminder carried on the kept latest request: its own summary, or the held one.
    async fn compact_with(
        &self,
        request: CompactRequest<'_>,
        prepared: Option<&mixdog_agent::compact::prep::PreparedSummary>,
    ) -> Result<CompactOutput, CompactError> {
        let reminder = self.port.compaction_goal_reminder(false).await.ok().flatten();
        let prefix = reminder.as_ref().map(|reminder| reminder.content.clone()).unwrap_or_default();
        let carried = reminder.map(|reminder| Carried { port: Some(self.port.clone()), revision: reminder.revision });
        let outcome = match prepared {
            Some(prepared) => self.inner.compact_prepared(with_prefix(&request, &prefix), prepared).await,
            None => self.inner.compact(with_prefix(&request, &prefix)).await,
        };
        let adopted = match &outcome {
            Ok(output) => !output.skipped && output.messages != request.messages,
            Err(_) => true,
        };
        if let Some(carried) = carried {
            if adopted { carried.acknowledge().await } else { carried.keep() }
        }
        outcome
    }
}
