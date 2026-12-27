use mixdog_core_api::domain::provider::ProgressKind;
use mixdog_core_api::domain::provider::StreamEvent;

/// Model output: a text, reasoning or tool delta, or the progress a decoder reports for one.
pub(crate) fn output(event: &StreamEvent) -> bool {
    matches!(
        event,
        StreamEvent::TextDelta(_)
            | StreamEvent::ReasoningDelta(_)
            | StreamEvent::ProgressDelta(_)
            | StreamEvent::ToolCallStart { .. }
            | StreamEvent::ToolCallArgsDelta { .. }
            | StreamEvent::ToolCallDone(_)
            | StreamEvent::Progress(ProgressKind::Text | ProgressKind::Reasoning | ProgressKind::Tool)
    )
}

/// An item boundary: progress only after output.
pub(crate) fn boundary(event: &StreamEvent) -> bool {
    matches!(event, StreamEvent::ItemStart { .. } | StreamEvent::Progress(ProgressKind::Semantic))
}

/// What the stream tests script: a body that delivers chunks on a timetable and then stays silent.
#[cfg(test)]
pub(crate) mod testing {
    use std::collections::VecDeque;
    use std::time::Duration;

    use async_trait::async_trait;
    use bytes::Bytes;
    use mixdog_core_api::domain::provider::TransportFault;

    use crate::transport::link::BodyStream;

    /// `(wait, chunk)` in order, then no more bytes and no end.
    pub(crate) struct Timetable(VecDeque<(Duration, &'static str)>);

    impl Timetable {
        pub(crate) fn of(items: &[(u64, &'static str)]) -> Box<Self> {
            Box::new(Self(items.iter().map(|(secs, chunk)| (Duration::from_secs(*secs), *chunk)).collect()))
        }
    }

    #[async_trait]
    impl BodyStream for Timetable {
        async fn next(&mut self) -> Option<Result<Bytes, TransportFault>> {
            match self.0.front().copied() {
                Some((wait, chunk)) => {
                    mixdog_rt::time::sleep(wait).await;
                    self.0.pop_front();
                    Some(Ok(Bytes::from_static(chunk.as_bytes())))
                }
                None => std::future::pending().await,
            }
        }
    }
}
