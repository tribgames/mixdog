//! Steering at model-call boundaries: reserves entries through the session actor's
//! `RunPort::reserve_native_steers` (only entries whose enqueue is durable) and commits their
//! dequeue together with their injected transcript rows through `SteerCommitter`.

use std::sync::Arc;

use mixdog_agent::env::DrainRequest;
use mixdog_agent::env::DrainedSteer;
use mixdog_agent::env::SteerBatch;
use mixdog_agent::env::SteerCommitError;
use mixdog_agent::env::SteerEntry;
use mixdog_agent::env::SteerSource;
use mixdog_agent::env::Ticket;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message_row::record_pictures;
use mixdog_core_api::domain::provider::Content;

use mixdog_core_session::session::RunPort;
use mixdog_core_session::session::SteerInput;
use mixdog_core_session::session::run::NativeSteerPermit;

use super::factory::RunPictures;

/// Ordered commit seam (backed by `PortSink`) that hands a reserved native steering batch and its
/// built transcript rows to the session actor behind any earlier row commits. `sent` are the parts the rows were made of, in
/// their order.
#[async_trait::async_trait]
pub(crate) trait SteerCommitter: Send + Sync {
    async fn commit_steers(
        &self,
        permit: NativeSteerPermit,
        sent: Vec<serde_json::Value>,
        messages: Vec<AgentMessage>,
    ) -> Result<Option<Ticket>, SteerCommitError>;
}

struct PendingSteerBatch {
    committer: Arc<dyn SteerCommitter>,
    permit: NativeSteerPermit,
    sent: Vec<serde_json::Value>,
}

#[async_trait::async_trait]
impl SteerBatch for PendingSteerBatch {
    async fn commit(self: Box<Self>, messages: Vec<AgentMessage>) -> Result<Option<Ticket>, SteerCommitError> {
        self.committer.commit_steers(self.permit, self.sent, messages).await
    }
}

/// `SteerSource` over the run's port. The drain's priority ceiling picks the entries: a `next`
/// drain leaves `later` entries (queued behind a Sleep) queued, a `later` drain takes all.
pub struct SteerQueue {
    port: RunPort,
    committer: Arc<dyn SteerCommitter>,
    pictures: RunPictures,
}

impl SteerQueue {
    pub(crate) fn new(port: RunPort, committer: Arc<dyn SteerCommitter>, pictures: RunPictures) -> Self {
        Self { port, committer, pictures }
    }

    /// `inputs` with their pictures as the run's model is sent them.
    async fn sized(&self, inputs: Vec<SteerInput>) -> Vec<SteerInput> {
        futures::future::join_all(inputs.into_iter().map(async |mut input| {
            input.content = self.pictures.sized(&input.content).await;
            record_pictures(input.transcript_meta.as_mut().and_then(|meta| meta.get_mut("attachments")), &input.content);
            input
        }))
        .await
    }
}

/// A steered prompt's parts as an ordinary prompt's: the stored-row decoder keeps images, files and stored texts by
/// reference. The session actor hands over an entry only after `prompt_submission::deliverable` decoded its parts (an entry
/// that does not is handed back to its composer, never delivered), so the decode here is the same one, run a second time.
fn content_of(message: &serde_json::Value) -> Content {
    match message {
        serde_json::Value::Array(_) => mixdog_agent::message_row::content_from_value(message).expect("a queued prompt's parts decode as a stored row's"),
        other => Content::Text(other.as_str().unwrap_or_default().to_owned().into()),
    }
}

fn entry_of(input: SteerInput) -> SteerEntry {
    SteerEntry {
        content: content_of(&input.content),
        text: input.text,
        ids: input.queued_ids.iter().map(|id| id.as_str().to_owned()).collect(),
        submitted_at: input.submitted_at,
        message_id: input.message_id,
        originals_missing: input.originals_missing,
        transcript_meta: input.transcript_meta,
        mode: input.mode,
        execution: input.execution,
    }
}

#[async_trait::async_trait]
impl SteerSource for SteerQueue {
    async fn wait_for_send_now(&self) {
        loop {
            let qid = self.port.wait_prioritized().await;
            if self.port.interrupt_for_send_now(qid).await {
                return;
            }
        }
    }

    async fn drain(&self, request: DrainRequest) -> Vec<SteerEntry> {
        match self.port.take_steers(request).await {
            Ok(inputs) => self.sized(inputs).await.into_iter().map(entry_of).collect(),
            // A closed run has nothing left to inject.
            Err(_) => Vec::new(),
        }
    }

    async fn take(&self, request: DrainRequest) -> DrainedSteer {
        match self.port.reserve_native_steers(request).await {
            Ok(Some(permit)) => {
                let inputs = self.sized(permit.inputs().to_vec()).await;
                let sent = inputs.iter().filter_map(|input| input.content.as_array()).flatten().cloned().collect();
                let batch = PendingSteerBatch { committer: Arc::clone(&self.committer), permit, sent };
                DrainedSteer { entries: inputs.into_iter().map(entry_of).collect(), batch: Some(Box::new(batch)) }
            }
            // Nothing ready, cancelled, or a closed run has nothing left to inject.
            Ok(None) | Err(_) => DrainedSteer { entries: Vec::new(), batch: None },
        }
    }
}

#[cfg(test)]
mod tests {
    use mixdog_agent::env::SteerMode;
    use mixdog_core_api::domain::provider::ContentPart;

    use super::*;

    #[test]
    fn a_task_notification_keeps_its_mode_and_text_content() {
        let input = SteerInput {
            queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q1".to_owned())],
            content: serde_json::json!("hi"),
            text: None,
            mode: SteerMode::TaskNotification,
            execution: Some(serde_json::json!({"id": "e1"})),
            submitted_at: None,
            message_id: Some("m1".into()),
            originals_missing: 0,
            transcript_meta: None,
            redelivery: false,
        };
        let entry = entry_of(input);
        assert_eq!(entry.mode, SteerMode::TaskNotification);
        assert_eq!(entry.content, Content::Text("hi".into()));
        assert_eq!(entry.message_id.as_deref(), Some("m1"));
        assert_eq!(entry.ids, ["q1"]);
    }

    #[test]
    fn a_steered_prompt_keeps_its_image_part() {
        let reference = "a".repeat(64);
        let message = serde_json::json!([
            { "type": "text", "text": "look" },
            { "type": "text", "text": "[Image: source: image.png, 587x809, displayed at 587x809]" },
            { "type": "image", "mimeType": "image/png", "attachmentRef": reference, "sizeBytes": 5 },
            { "type": "text" }
        ]);
        // The intake a submit takes, then the drain, the injection and the stored row the transcript keeps.
        let taken = mixdog_core_session::session::prompt_submission::materialize_prompt_submission(
            &mixdog_core_session::session::prompt_submission::NoStore,
            &message,
            &serde_json::Value::Null,
            mixdog_core_session::session::prompt_submission::LongText::Inline,
        )
        .unwrap();
        let entry = SteerEntry {
            content: content_of(&taken.prompt),
            text: None,
            ids: vec!["s1".into()],
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: None,
            mode: SteerMode::Prompt,
            execution: None,
        };
        let merged = mixdog_agent::steer::normalize(&entry).expect("an entry that carries content");
        let (injected, _) = mixdog_agent::steer::inject(merged, mixdog_agent::env::DrainStage::PreSend, 1, || "m1".into());
        let stored = mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(&injected)).expect("the stored row decodes");
        for content in [&injected.message.content, &stored.message.content] {
            let Content::Parts(parts) = content else { panic!("parts") };
            assert_eq!(parts.len(), 3);
            assert!(
                matches!(&parts[2], ContentPart::File { source: mixdog_core_api::domain::provider::BinarySource::AttachmentRef(r), .. } if *r == reference)
            );
        }
    }
}
