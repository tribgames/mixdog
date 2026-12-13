//! The one way a data channel is written: a writer task per channel behind a bounded queue.
//!
//! `DataChannel::send` waits while the peer does not read. Awaited from a connection's event
//! loop it would freeze that loop, and with it every peer failure event. A connection therefore
//! only [`Outbound::push`]es; the writer task alone awaits the channel. The queue is bounded in
//! bytes, and a push past the bound is refused ([`Overflow`]) for the caller to close the
//! connection on.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use bytes::BytesMut;
use mixdog_rt::TaskClass;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use webrtc::data_channel::DataChannel;

pub(crate) enum Frame {
    Binary(BytesMut),
    Text(String),
}

impl Frame {
    fn len(&self) -> usize {
        match self {
            Self::Binary(data) => data.len(),
            Self::Text(text) => text.len(),
        }
    }
}

/// What a writer task writes to. The data channel in production; a stalled peer in tests
/// (`DataChannel` is sealed).
#[async_trait::async_trait]
pub(crate) trait Outlet: Send + Sync + 'static {
    async fn put(&self, frame: Frame) -> Result<(), String>;
    /// Bytes the channel itself still holds.
    async fn pending(&self) -> usize;
    /// Moves the channel's drain signal (`bufferedAmountLowThreshold`) to `bytes`; a stand-in channel that never drains
    /// has none.
    async fn set_low_threshold(&self, _bytes: usize) {}
}

#[async_trait::async_trait]
impl Outlet for Arc<dyn DataChannel> {
    async fn put(&self, frame: Frame) -> Result<(), String> {
        match frame {
            Frame::Binary(data) => self.send(data).await,
            Frame::Text(text) => self.send_text(&text).await,
        }
        .map_err(|error| error.to_string())
    }

    async fn pending(&self) -> usize {
        self.outstanding_bytes().await.unwrap_or(0)
    }

    async fn set_low_threshold(&self, bytes: usize) {
        // A channel already closed has no drain to signal.
        let _ = self.set_buffered_amount_low_threshold(u32::try_from(bytes).unwrap_or(u32::MAX)).await;
    }
}

/// The queue is full: the peer is not reading.
#[derive(Debug)]
pub(crate) struct Overflow;

pub(crate) struct Outbound {
    outlet: Arc<dyn Outlet>,
    queue: mpsc::UnboundedSender<Frame>,
    /// Bytes pushed and not yet written, the writer's in-flight frame included.
    queued: Arc<AtomicUsize>,
    cap: usize,
    writer: JoinHandle<()>,
}

impl Outbound {
    /// `failed` runs once, with the error, when a write fails; the writer ends there. `emptied` runs each time a write leaves
    /// the queue empty: what the queue held is the channel's own now, where its drain signal counts it.
    pub(crate) fn new(
        name: &'static str,
        outlet: Arc<dyn Outlet>,
        cap: usize,
        failed: impl FnOnce(String) + Send + 'static,
        emptied: impl Fn() + Send + 'static,
    ) -> Self {
        let (queue, mut frames) = mpsc::unbounded_channel::<Frame>();
        let queued = Arc::new(AtomicUsize::new(0));
        let writer = {
            let outlet = Arc::clone(&outlet);
            let queued = Arc::clone(&queued);
            mixdog_rt::spawn(name, TaskClass::Work, async move {
                while let Some(frame) = frames.recv().await {
                    let len = frame.len();
                    let written = outlet.put(frame).await;
                    let left = queued.fetch_sub(len, Ordering::Relaxed) - len;
                    if let Err(error) = written {
                        failed(error);
                        return;
                    }
                    if left == 0 {
                        emptied();
                    }
                }
            })
        };
        Self { outlet, queue, queued, cap, writer }
    }

    /// Never waits. A frame after the writer ended is dropped: the failure was already reported.
    pub(crate) fn push(&self, frame: Frame) -> Result<(), Overflow> {
        let len = frame.len();
        if self.queued.load(Ordering::Relaxed) + len > self.cap {
            return Err(Overflow);
        }
        self.queued.fetch_add(len, Ordering::Relaxed);
        let _ = self.queue.send(frame);
        Ok(())
    }

    /// The channel's own buffer plus what still waits in the queue.
    pub(crate) async fn buffered(&self) -> usize {
        self.outlet.pending().await + self.queued.load(Ordering::Relaxed)
    }

    pub(crate) async fn set_low_threshold(&self, bytes: usize) {
        self.outlet.set_low_threshold(bytes).await;
    }
}

impl Drop for Outbound {
    fn drop(&mut self) {
        self.writer.abort();
    }
}

#[cfg(test)]
pub(crate) mod fakes {
    use super::*;

    /// A peer that never reads: every write waits for ever.
    pub(crate) struct Stalled;

    #[async_trait::async_trait]
    impl Outlet for Stalled {
        async fn put(&self, _frame: Frame) -> Result<(), String> {
            std::future::pending().await
        }

        async fn pending(&self) -> usize {
            0
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio::sync::Notify;
    use tokio::sync::watch;

    use super::*;

    const WAIT: Duration = Duration::from_secs(5);

    fn frame(len: usize) -> Frame {
        Frame::Binary(BytesMut::from(vec![0u8; len].as_slice()))
    }

    struct NotifyingStalled(Arc<Notify>);

    #[async_trait::async_trait]
    impl Outlet for NotifyingStalled {
        async fn put(&self, _frame: Frame) -> Result<(), String> {
            self.0.notify_one();
            std::future::pending().await
        }

        async fn pending(&self) -> usize {
            0
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_peer_that_never_reads_cannot_block_the_pusher() {
        mixdog_rt::testing::tokens();
        let entered = Arc::new(Notify::new());
        let outbound = Outbound::new("test-writer", Arc::new(NotifyingStalled(Arc::clone(&entered))), 100, |_| {}, || {});
        for _ in 0..10 {
            outbound.push(frame(10)).expect("within the bound");
        }
        // Wait for the writer to take its first frame and stall inside the write.
        mixdog_rt::time::timeout(WAIT, entered.notified()).await.expect("writer took the first frame");
        assert!(outbound.push(frame(1)).is_err(), "past the bound is refused, not waited on");
        assert_eq!(outbound.buffered().await, 100);
    }

    struct Failing;

    #[async_trait::async_trait]
    impl Outlet for Failing {
        async fn put(&self, _frame: Frame) -> Result<(), String> {
            Err("channel closed".to_owned())
        }

        async fn pending(&self) -> usize {
            0
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_write_is_reported_once_and_ends_the_writer() {
        mixdog_rt::testing::tokens();
        let (tx, mut reports) = mpsc::unbounded_channel();
        let outbound = Outbound::new(
            "test-writer",
            Arc::new(Failing),
            100,
            move |error| {
                let _ = tx.send(error);
            },
            || {},
        );
        outbound.push(frame(5)).unwrap();
        outbound.push(frame(5)).unwrap();
        assert_eq!(mixdog_rt::time::timeout(WAIT, reports.recv()).await.expect("failure reported").as_deref(), Some("channel closed"));
        assert_eq!(
            mixdog_rt::time::timeout(WAIT, reports.recv()).await.expect("report channel closed"),
            None,
            "reported once; the writer's end closes the report"
        );
        assert_eq!(outbound.buffered().await, 5, "the unwritten second frame is still counted");
    }

    struct Held(watch::Sender<bool>);

    impl Drop for Held {
        fn drop(&mut self) {
            let _ = self.0.send(true);
        }
    }

    struct Pinned {
        entered: Arc<Notify>,
        released: watch::Sender<bool>,
    }

    #[async_trait::async_trait]
    impl Outlet for Pinned {
        async fn put(&self, _frame: Frame) -> Result<(), String> {
            let _held = Held(self.released.clone());
            self.entered.notify_one();
            std::future::pending().await
        }

        async fn pending(&self) -> usize {
            0
        }
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_outbound_ends_a_writer_stuck_in_a_write() {
        mixdog_rt::testing::tokens();
        let entered = Arc::new(Notify::new());
        let (released_tx, mut released_rx) = watch::channel(false);
        let outlet = Pinned { entered: Arc::clone(&entered), released: released_tx };
        let outbound = Outbound::new("test-writer", Arc::new(outlet), 100, |_| {}, || {});
        outbound.push(frame(1)).unwrap();
        mixdog_rt::time::timeout(WAIT, entered.notified()).await.expect("writer entered the stuck write");
        assert!(!*released_rx.borrow());
        drop(outbound);
        mixdog_rt::time::timeout(WAIT, released_rx.wait_for(|done| *done)).await.expect("the stuck write was dropped").unwrap();
    }
}
