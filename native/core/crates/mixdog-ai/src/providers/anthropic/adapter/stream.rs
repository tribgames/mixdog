//! The model stream of one Anthropic attempt: decodes the body the driver owns into events, reports `message_start` and
//! the output on the attempt, and carries what a cut turn completed on its failure.

use std::collections::VecDeque;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::cache_tail::Counters;
use mixdog_core_api::domain::provider::AttemptHandle;
use mixdog_core_api::domain::provider::Boundary;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::StreamTimeoutPhase;
use mixdog_core_api::domain::provider::Usage;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_protocol::ProviderId;

use super::super::threads::ThreadSession;
use super::Secret;
use super::Tail;
use crate::transport::http::BodyStream;

pub(super) struct AnthropicStream {
    body: Option<Box<dyn BodyStream>>,
    decoder: Box<dyn WireDecoder>,
    queue: VecDeque<StreamEvent>,
    failed: Option<ProviderError>,
    /// The last usage report handed to the consumer, carried by a later error.
    last_usage: Option<Usage>,
    /// The turn's decoder, asked for its blocks when the stream is cut (`partialAssistantBlocks`).
    partial: Option<super::super::decoder::Shared>,
    /// A threaded send's hold on its conversation; dropped with the stream (or on failure), which gives the
    /// conversation back.
    thread: Option<ThreadSession>,
    /// The credential the request was sent with: an error event that echoes it is redacted.
    secret: Option<String>,
    /// The send this stream answers: each body chunk read marks transport on it.
    identity: Option<mixdog_core_api::domain::provider::SendIdentity>,
    /// The attempt this stream answers: `message_start` and the output are reported on it, and the driver, which owns the
    /// body this stream reads, follows the deadlines they install. The stream runs no timer of its own.
    attempt: Option<AttemptHandle>,
    /// The cache owner's permit of this attempt: the input usage goes back on it once the response ends, is cut, or the
    /// stream is dropped.
    tail: Tail,
}

impl Drop for AnthropicStream {
    fn drop(&mut self) {
        self.settle_tail();
    }
}

#[async_trait]
impl ModelStream for AnthropicStream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        loop {
            if let Some(event) = self.queue.pop_front() {
                return Some(Ok(event));
            }
            if let Some(err) = self.failed.take() {
                return Some(Err(err));
            }
            let body = self.body.as_mut()?;
            // The terminal event ends the attempt; whatever else the body
            // carries (`message_stop`, pings) is read off once it is dropped.
            if self.decoder.terminal_seen() {
                self.body = None;
                return None;
            }
            // The body is the driver's: a read that outlives the deadline of the phase the attempt is in ends with its fault.
            let read = body.next().await;
            match read {
                Some(Ok(chunk)) => {
                    self.mark_transport();
                    let started = |stream: &Self| stream.partial.as_ref().is_some_and(super::super::decoder::Shared::message_started);
                    // The idle window is a byte-idle limit (`anthropic-sse.mjs:274`): a chunk of a started stream renews it on
                    // receipt, before the thread parser or the SSE framing spend any time on it.
                    let was_started = started(self);
                    if was_started
                        && !chunk.is_empty()
                        && let Some(attempt) = &self.attempt
                    {
                        attempt.renew_idle();
                    }
                    if let Some(thread) = self.thread.as_mut() {
                        thread.mark_started();
                    }
                    match self.decoder.feed(&chunk) {
                        Ok(events) => {
                            // Only `message_start` is the first payload (`anthropic-sse.mjs:142`): a ping, a comment or a
                            // recognized fallback block is progress too, but not the message. The first output is the
                            // semantic one; both move this attempt's clock only while it is the current attempt.
                            let message_started = started(self);
                            if let Some(attempt) = &self.attempt
                                && message_started
                            {
                                attempt.observe(Boundary::FirstProtocolPayload);
                                // The chunk that carried `message_start` arms the byte-idle deadline; output observed
                                // after it moves the phase and no deadline. Output of a stream with no `message_start`
                                // is no output of the attempt: its first-message deadline stands.
                                if !was_started && !chunk.is_empty() {
                                    attempt.renew_idle();
                                }
                                if events.iter().any(crate::providers::idle::output) {
                                    attempt.observe(Boundary::FirstSemanticOutput);
                                }
                            }
                            self.enqueue(events);
                            // An error held back behind this chunk's events
                            // surfaces now, not when the next chunk arrives.
                            if let Err(err) = self.decoder.feed(&[]) {
                                self.fail(err);
                            } else if self.decoder.terminal_seen() {
                                // The response ended (a tool call's turn at `message_delta`, before `message_stop`): the rest
                                // of the body is read off wherever it is let go, by the thread or with this stream.
                                if let Some(body) = self.body.as_mut() {
                                    body.drain_on_drop();
                                }
                                self.complete_thread();
                                self.settle_tail();
                            }
                        }
                        Err(err) => self.fail(err),
                    }
                }
                Some(Err(fault)) => {
                    let exposure = self.decoder.exposure();
                    // A phase deadline of the driver ended the body: its one failure, as classified above; a stall carries the
                    // turn's partial usage as a cut stream does.
                    let mut err = match body.expired(exposure) {
                        Some(mut timed) => {
                            if timed.timeout_phase == Some(StreamTimeoutPhase::Idle) {
                                timed.partial_usage = self.last_usage.clone().map(Box::new);
                            }
                            timed
                        }
                        None => {
                            let mut err = ProviderError::transport(fault, DeliveryState::Accepted);
                            err.exposure = exposure;
                            err.partial_usage = self.last_usage.clone().map(Box::new);
                            err
                        }
                    };
                    err.connection = body.connection();
                    err.h2_end = body.h2_end().map(Box::new);
                    err.exposure = exposure;
                    self.fail(err);
                }
                None => {
                    // A body that ended cleanly before the terminal event names the connection it rode, as a fault does.
                    let connection = body.connection();
                    self.body = None;
                    match self.decoder.finish() {
                        Ok(events) => {
                            self.enqueue(events);
                            self.complete_thread();
                            self.settle_tail();
                        }
                        Err(mut err) => {
                            err.connection = connection;
                            self.fail(err);
                        }
                    }
                }
            }
        }
    }

    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }

    /// A leaf: `next` awaits nothing after the wire's terminal event.
    fn on_wire_left(&mut self, _left: Arc<dyn Fn() + Send + Sync>) {}
}

impl AnthropicStream {
    pub(super) fn new(body: Box<dyn BodyStream>, decoder: Box<dyn WireDecoder>) -> Self {
        Self {
            partial: None,
            secret: None,
            body: Some(body),
            decoder,
            queue: VecDeque::new(),
            failed: None,
            last_usage: None,
            thread: None,
            identity: None,
            attempt: None,
            tail: None,
        }
    }

    /// A turn already whole: its events, then the end.
    pub(super) fn ready(events: Vec<StreamEvent>) -> Self {
        let last_usage = events.iter().rev().find_map(|event| match event {
            StreamEvent::Usage(usage) => Some(usage.clone()),
            _ => None,
        });
        Self {
            partial: None,
            secret: None,
            body: None,
            decoder: Box::new(super::super::decoder::AnthropicDecoder::for_model(ProviderId::from(""), "")),
            queue: events.into(),
            failed: None,
            last_usage,
            thread: None,
            identity: None,
            attempt: None,
            tail: None,
        }
    }

    pub(super) fn with_tail(mut self, tail: Tail) -> Self {
        self.tail = tail;
        self
    }

    /// Hands the attempt's input usage (the last report, whole or cut) to the cache owner, once.
    fn settle_tail(&mut self) {
        if let Some(write) = self.tail.take() {
            write.settle(self.last_usage.as_ref().map(Counters::of_usage));
        }
    }

    pub(super) fn with_identity(mut self, identity: mixdog_core_api::domain::provider::SendIdentity) -> Self {
        self.identity = Some(identity);
        self
    }

    pub(super) fn with_attempt(mut self, attempt: AttemptHandle) -> Self {
        self.attempt = Some(attempt);
        self
    }

    /// The transport mark (`progress('transport')`, `anthropic-sse.mjs:275`): bytes of the response body arrived, whatever
    /// they decode to. It is health only: no keepalive, no semantic progress, and no phase moves with it. A stream whose
    /// attempt a later one replaced or that ended marks nothing.
    fn mark_transport(&self) {
        let Some(identity) = &self.identity else { return };
        if self.attempt.as_ref().is_none_or(|attempt| attempt.context().is_some()) {
            identity.raise_transport();
        }
    }

    pub(super) fn with_thread(mut self, thread: Option<ThreadSession>) -> Self {
        self.thread = thread;
        self
    }

    pub(super) fn with_partial(mut self, partial: super::super::decoder::Shared) -> Self {
        self.partial = Some(partial);
        self
    }

    pub(super) fn with_secret(mut self, secret: &Secret) -> Self {
        self.secret = Some(secret.key.clone());
        self
    }

    /// The response ended: the thread records it when the API confirmed storing it.
    fn complete_thread(&mut self) {
        if let Some(thread) = self.thread.take() {
            thread.complete(self.body.take());
        }
    }

    fn enqueue(&mut self, events: Vec<StreamEvent>) {
        if let Some(usage) = events.iter().rev().find_map(|event| match event {
            StreamEvent::Usage(usage) => Some(usage),
            _ => None,
        }) {
            self.last_usage = Some(usage.clone());
            // The API-key opener may still be waiting for output, so its accounting wrapper has not seen this event.
            if let Some(model) = self.partial.as_ref().and_then(super::super::decoder::Shared::usage_model) {
                crate::registry::accounted::observe_attempt_usage(usage.clone(), Some(model));
            }
        }
        self.queue.extend(events);
    }

    fn fail(&mut self, mut err: ProviderError) {
        self.body = None;
        self.thread = None;
        // The decoder attaches observed usage to in-band errors. Transport cuts carry the last usage event if needed.
        if err.partial_usage.is_none() && err.transport.is_some() {
            err.partial_usage = self.last_usage.clone().map(Box::new);
        }
        // One rule for every cut (a stall, a first-message timeout, a transport fault, a truncation): what the turn had
        // completed travels with it, so a continuation sends its signed thinking back ahead of the calls it keeps.
        // The thinking and the exact replay travel independently: a turn that cannot build the exact replay keeps its thinking.
        if (err.transport.is_some() || err.timeout_phase.is_some())
            && let Some(cut) = self.partial.as_ref().map(super::super::decoder::Shared::partial)
        {
            if err.partial_thinking_blocks.is_empty() {
                err.partial_thinking_blocks = cut.thinking;
            }
            if err.partial_replay.is_none() {
                err.partial_replay = cut.replay.map(Box::new);
            }
        }
        if let Some(secret) = &self.secret {
            err.message = crate::oauth::scrub::scrub_oauth_secrets(&err.message, &[secret]);
        }
        self.failed = Some(err);
        self.settle_tail();
    }
}
