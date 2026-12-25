//! The agent's time within the turn and the streamed draft its progress record holds.

use super::*;

/// The time the agent had a turn, which a provider's request time is on the loop's route: the sum of its spans. A span
/// runs from the turn's start, and from each point the agent has the turn back (the answer of the last of its open calls
/// sent to it, the end of a call of its own tool, or its output going on), to the receipt of its next call (a plan it
/// tells is none: it waits on no answer to it), a wait on the user, or the arrival of its answer to the prompt. A call's
/// execution, what the turn does before it sends a call's answer, and an approval wait are in no span; the wait for the
/// agent's output is, as a provider's wait for its first token is in its request time, so a step that streams nothing
/// before its call counts its time too.
#[derive(Debug)]
pub(super) struct ModelTime {
    /// When the span that is open began.
    pub(super) open: Option<i64>,
    pub(super) closed_ms: i64,
    /// A chunk has arrived in this turn.
    pub(super) started: bool,
}

impl ModelTime {
    /// The time of a turn that started at `now`, the agent's from there.
    pub(super) fn starting(now: i64) -> Self {
        Self { open: Some(now), closed_ms: 0, started: false }
    }

    /// A chunk of the agent's output or thought arrived; whether it is the turn's first.
    pub(super) fn chunk(&mut self) -> bool {
        !std::mem::replace(&mut self.started, true)
    }

    /// At `now` the span ends as the agent turns to a call or waits on the user, and one begins as its output goes on.
    pub(super) fn mark(&mut self, mark: CallMark, now: i64) {
        match mark {
            CallMark::ToolCall | CallMark::ToolApproval => {
                if let Some(from) = self.open.take() {
                    self.closed_ms += (now - from).max(0);
                }
            }
            CallMark::Streaming => self.resume(now),
            CallMark::ToolPhaseCompleted
            | CallMark::TaskWait(_)
            | CallMark::Thinking
            | CallMark::ThinkingUpdates(_)
            | CallMark::ToolArgs(_)
            | CallMark::ThinkingTokens(_)
            | CallMark::Attempt
            | CallMark::AttemptCallsCut
            | CallMark::AttemptDiscarded(_) => {}
        }
    }

    /// At `now` the agent has the turn back: it holds the answer of the last of its open calls.
    pub(super) fn resume(&mut self, now: i64) {
        self.open.get_or_insert(now);
    }

    /// The time the agent had the turn by `now`.
    pub(super) fn worked_ms(&self, now: i64) -> u64 {
        (self.closed_ms + self.open.map_or(0, |from| (now - from).max(0))) as u64
    }
}

/// `TURN_CHECKPOINT_THROTTLE_MS`: streamed text is recorded at most this often, as the loop's run records its own.
pub(super) const DRAFT_THROTTLE: std::time::Duration = std::time::Duration::from_millis(150);

/// The turn's progress record as it streams: what no record and no row holds yet, and when the last record was written.
#[derive(Debug, Default)]
pub(super) struct Draft {
    pub(super) text: String,
    pub(super) reasoning: String,
    pub(super) written_at: Option<tokio::time::Instant>,
}

impl Draft {
    /// When what is held is to be written: at once for the turn's first record, else a throttle after the last one;
    /// `None` while nothing is held.
    pub(super) fn due(&self) -> Option<tokio::time::Instant> {
        if self.text.is_empty() && self.reasoning.is_empty() {
            return None;
        }
        Some(self.written_at.map_or_else(tokio::time::Instant::now, |at| at + DRAFT_THROTTLE))
    }

    /// The record of what is held, taken.
    pub(super) fn take(&mut self) -> Option<Value> {
        let mut body = serde_json::Map::new();
        for (key, held) in [("text", &mut self.text), ("reasoning", &mut self.reasoning)] {
            if !held.is_empty() {
                body.insert(key.to_owned(), Value::String(std::mem::take(held)));
            }
        }
        (!body.is_empty()).then(|| {
            self.written_at = Some(tokio::time::Instant::now());
            Value::Object(body)
        })
    }

    /// An assistant row holds what the turn streamed: the record has nothing of it to keep.
    pub(super) fn message_committed(&mut self) {
        self.text.clear();
        self.reasoning.clear();
    }
}

/// Resolves at `due`, and never without one.
pub(super) async fn until(due: Option<tokio::time::Instant>) {
    match due {
        Some(at) => mixdog_rt::time::sleep(at.saturating_duration_since(tokio::time::Instant::now())).await,
        None => std::future::pending().await,
    }
}
