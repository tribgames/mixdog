use mixdog_core_api::domain::provider::Exposure;
use mixdog_core_api::domain::provider::ItemKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StreamEvent;
use tokio::sync::mpsc;

use super::super::acp_wire::AcpSessionError;
use super::super::acp_wire::NoticeChunkKind;
use super::super::acp_wire::TrailingNoticeHold;
use super::super::credentials::sanitize_diagnostic;
use super::super::mcp_bridge::ParkedToolCall;
use super::TurnOutcome;
use super::lost_session_error;

const CALL_OPENERS: [&str; 2] = ["<tool_call id=\"", "[tool_call_record id=\""];

fn possible_call(s: &str) -> bool {
    CALL_OPENERS.iter().any(|opener| s.starts_with(opener) || opener.starts_with(s))
}

pub(super) struct TurnOutput<'a> {
    pub(super) tx: &'a mpsc::Sender<Result<StreamEvent, ProviderError>>,
    pub(super) notices: TrailingNoticeHold,
    pub(super) text: String,
    screen_calls: bool,
    held_from: Option<usize>,
    held: Vec<(NoticeChunkKind, String)>,
    item: Option<ItemKind>,
    allow_lost_retry: bool,
}

impl<'a> TurnOutput<'a> {
    pub(super) fn new(tx: &'a mpsc::Sender<Result<StreamEvent, ProviderError>>, allow_lost_retry: bool, screen_calls: bool) -> Self {
        Self { tx, notices: TrailingNoticeHold::new(), text: String::new(), screen_calls, held_from: None, held: Vec::new(), item: None, allow_lost_retry }
    }

    async fn open_item(&mut self, kind: ItemKind) {
        if self.item.is_none() {
            let _ = self.tx.send(Ok(StreamEvent::OutputStarted)).await;
        }
        if self.item != Some(kind) || kind == ItemKind::Tool {
            self.item = Some(kind);
            let _ = self.tx.send(Ok(StreamEvent::ItemStart { kind, phase: None })).await;
        }
    }

    pub(super) async fn emit_chunk(&mut self, kind: NoticeChunkKind, mut chunk: String) {
        if chunk.is_empty() {
            return;
        }
        // Desktop cannot withdraw a streamed claim. Hold only a possible record and what follows it until the turn is classified.
        if kind == NoticeChunkKind::Text {
            let start = self.text.len();
            self.text.push_str(&chunk);
            if self.held_from.is_some_and(|at| !possible_call(&self.text[at..])) {
                self.release_held().await;
            }
            if self.screen_calls
                && self.held_from.is_none()
                && let Some(at) = chunk.match_indices(['<', '[']).map(|(i, _)| i).find(|&i| possible_call(&chunk[i..]))
            {
                self.held_from = Some(start + at);
                if at > 0 {
                    let tail = chunk.split_off(at);
                    self.publish(kind, chunk).await;
                    chunk = tail;
                }
            }
        }
        if self.held_from.is_some() {
            self.held.push((kind, chunk));
        } else {
            self.publish(kind, chunk).await;
        }
    }

    pub(super) async fn release_held(&mut self) {
        self.held_from = None;
        for (kind, chunk) in std::mem::take(&mut self.held) {
            self.publish(kind, chunk).await;
        }
    }

    async fn publish(&mut self, kind: NoticeChunkKind, chunk: String) {
        let delta = match kind {
            NoticeChunkKind::Text => {
                self.open_item(ItemKind::Text).await;
                StreamEvent::TextDelta(chunk)
            }
            NoticeChunkKind::Thought => {
                self.open_item(ItemKind::Reasoning).await;
                StreamEvent::ReasoningDelta(chunk)
            }
        };
        let _ = self.tx.send(Ok(delta)).await;
    }

    pub(super) async fn flush_notices(&mut self) {
        if let Some((kind, chunk)) = self.notices.flush() {
            self.emit_chunk(kind, chunk).await;
        }
    }

    pub(super) async fn start_tool(&mut self, call: &ParkedToolCall) {
        self.flush_notices().await;
        self.open_item(ItemKind::Tool).await;
        let _ = self.tx.send(Ok(StreamEvent::ToolCallStart { id: call.call_id.clone(), name: call.name.clone() })).await;
        let delta = serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_owned());
        let _ = self.tx.send(Ok(StreamEvent::ToolCallArgsDelta { id: call.call_id.clone(), delta })).await;
    }

    pub(super) fn can_retry_lost(&self) -> bool {
        self.allow_lost_retry && self.item.is_none()
    }

    pub(super) async fn fail_notice(&self, error: AcpSessionError) -> TurnOutcome {
        let err = match error {
            AcpSessionError::LostSession(_) if self.can_retry_lost() => return TurnOutcome::RetryLostSession,
            AcpSessionError::LostSession(reason) => {
                let mut err = lost_session_error(sanitize_diagnostic(&reason));
                err.should_retry = Some(false);
                err
            }
            AcpSessionError::Provider(mut err) => {
                err.message = sanitize_diagnostic(&err.message);
                err
            }
        };
        self.fail(err).await
    }

    pub(super) async fn fail(&self, mut err: ProviderError) -> TurnOutcome {
        err.exposure = Exposure { text_emitted: self.item.is_some(), ..Exposure::default() };
        let _ = self.tx.send(Err(err)).await;
        TurnOutcome::Done
    }
}
