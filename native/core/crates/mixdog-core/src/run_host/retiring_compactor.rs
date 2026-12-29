//! The compactor of a session, told to the side-question store when it rewrites the transcript (Node
//! `buildFreshContextResult`: `if (result.freshContext) retireCompactionFork(sessionId)`). A pass
//! that was skipped for finding no token reduction adopts nothing and retires nothing; a failed or
//! cancelled one leaves the transcript as it was. The session's attachments hear of the route through it too: a move to
//! another one, and a request it refused for its size.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::env::{CompactError, CompactOutput, CompactRequest, CompactTrigger, Compactor};
use mixdog_agent::message::AgentMessage;
use mixdog_core_api::ids::ThreadId;

use super::attachment_reference::ReferencedMedia;
use super::compactors::CompactionWorld;

pub struct RetiringCompactor {
    inner: Arc<dyn Compactor>,
    world: Arc<dyn CompactionWorld>,
    thread: ThreadId,
    attachments: Option<Arc<ReferencedMedia>>,
}

impl RetiringCompactor {
    pub fn new(inner: Arc<dyn Compactor>, world: Arc<dyn CompactionWorld>, thread: ThreadId, attachments: Option<Arc<ReferencedMedia>>) -> Self {
        Self { inner, world, thread, attachments }
    }
}

#[async_trait]
impl Compactor for RetiringCompactor {
    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        self.inner.estimate_tokens(messages)
    }

    fn held_tokens(&self, messages: &[AgentMessage]) -> u64 {
        self.inner.held_tokens(messages)
    }

    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        self.inner.reduces(request).await
    }

    async fn summary_reduces(&self, request: &CompactRequest<'_>) -> bool {
        self.inner.summary_reduces(request).await
    }

    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        let copy = matches!(request.trigger, CompactTrigger::Heir(_));
        let output = self.inner.compact(request).await?;
        if !copy && !output.skipped {
            self.world.retire_fork(&self.thread);
        }
        Ok(output)
    }

    async fn compact_prepared(
        &self,
        request: CompactRequest<'_>,
        prepared: &mixdog_agent::compact::prep::PreparedSummary,
    ) -> Result<CompactOutput, CompactError> {
        let output = self.inner.compact_prepared(request, prepared).await?;
        if !output.skipped {
            self.world.retire_fork(&self.thread);
        }
        Ok(output)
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
        messages: &[AgentMessage],
        budget_tokens: u64,
        spent: Option<&mixdog_agent::env::SummarySpendLog>,
    ) -> Option<Result<mixdog_agent::compact::compactor::Handoff, CompactError>> {
        self.inner.prepare_summary(messages, budget_tokens, spent).await
    }

    async fn adopted(&self, messages: &[AgentMessage]) {
        self.inner.adopted(messages).await;
    }

    async fn preflight_attachments(&self, messages: &[AgentMessage]) -> Option<mixdog_agent::compact::fresh::Preflight> {
        self.inner.preflight_attachments(messages).await
    }

    fn cut_media(&self, messages: &[AgentMessage], excess: mixdog_agent::compact::triggers::MediaExcess) -> bool {
        self.attachments.as_ref().is_some_and(|attachments| attachments.cut_media(messages, excess))
    }

    fn request_media(&self, messages: &[AgentMessage]) -> bool {
        self.inner.request_media(messages)
    }

    fn resized(&self, seated: &mixdog_agent::env::SeatedRoute) -> Option<Arc<dyn Compactor>> {
        let inner = self.inner.resized(seated)?;
        if let Some(attachments) = &self.attachments {
            let stated = |key: &str| seated.header.get(key).and_then(serde_json::Value::as_str).map_or("", mixdog_js::js_trim);
            attachments.route_changed(stated("provider"), stated("model"));
        }
        Some(Arc::new(Self::new(inner, self.world.clone(), self.thread.clone(), self.attachments.clone())))
    }
}
