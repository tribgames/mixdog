use std::sync::LazyLock;

use mixdog_core_api::domain::provider::Exposure;
use mixdog_core_api::domain::provider::ItemKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StreamEvent;
use regex::Regex;
use tokio::sync::mpsc;

use super::super::acp_wire::AcpSessionError;
use super::super::acp_wire::NoticeChunkKind;
use super::super::acp_wire::TrailingNoticeHold;
use super::super::credentials::sanitize_diagnostic;
use super::super::mcp_bridge::ParkedToolCall;
use super::TurnOutcome;
use super::lost_session_error;

pub(super) fn leaks_tool_protocol(text: &str) -> bool {
    if !text.contains("<tool_") && !text.contains("</tool_") {
        return false;
    }

    // Bare tag names in prose are documentation, not a serialized call or result.
    static PROTOCOL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r"(?msx)
            <tool_(?:call|result)\s+(?:id|name|error)\s*=
            | ^\s*</?tool_(?:call|result)>\s*$
            | <tool_call>\s*\{
            | <tool_call>.*?</tool_call>
            | <tool_result>.*?</tool_result>
            | </assistant>\s*<tool_(?:call|result)>
            | </tool_(?:call|result)>\s*<assistant>",
        )
        .unwrap()
    });
    let mut prose = String::new();
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let trimmed = line.trim_start();
        if let Some(marker) = fence {
            if trimmed.starts_with(marker) && trimmed.trim_end().trim_start_matches(marker.as_bytes()[0] as char).is_empty() {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = trimmed.as_bytes()[0] as char;
            fence = Some(&trimmed[..trimmed.len() - trimmed.trim_start_matches(marker).len()]);
            continue;
        }
        let mut rest = line;
        while let Some((before, ticks)) = rest.split_once('`') {
            prose.push_str(before);
            let body = ticks.trim_start_matches('`');
            let delimiter = &rest[before.len()..rest.len() - body.len()];
            rest = body.split_once(delimiter).map_or(body, |(_, after)| after);
            prose.push(' ');
        }
        prose.push_str(rest);
        prose.push('\n');
    }
    PROTOCOL.is_match(&prose)
}

pub(super) struct TurnOutput<'a> {
    pub(super) tx: &'a mpsc::Sender<Result<StreamEvent, ProviderError>>,
    pub(super) notices: TrailingNoticeHold,
    pub(super) text: String,
    item: Option<ItemKind>,
    allow_lost_retry: bool,
}

impl<'a> TurnOutput<'a> {
    pub(super) fn new(tx: &'a mpsc::Sender<Result<StreamEvent, ProviderError>>, allow_lost_retry: bool) -> Self {
        Self { tx, notices: TrailingNoticeHold::new(), text: String::new(), item: None, allow_lost_retry }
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

    pub(super) async fn emit_chunk(&mut self, kind: NoticeChunkKind, chunk: String) {
        if chunk.is_empty() {
            return;
        }
        let delta = match kind {
            NoticeChunkKind::Text => {
                self.open_item(ItemKind::Text).await;
                self.text.push_str(&chunk);
                StreamEvent::TextDelta(chunk)
            }
            NoticeChunkKind::Thought => {
                self.open_item(ItemKind::Reasoning).await;
                StreamEvent::ReasoningDelta(chunk)
            }
        };
        let _ = self.tx.send(Ok(delta)).await;
    }

    pub(super) async fn flush(&mut self) {
        if let Some((kind, chunk)) = self.notices.flush() {
            self.emit_chunk(kind, chunk).await;
        }
    }

    pub(super) async fn start_tool(&mut self, call: &ParkedToolCall) {
        self.flush().await;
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
