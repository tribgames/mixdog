//! Who holds a screen capture, as the live view's shared source behaves: every viewer reads the one newest picture, a
//! replacement source starts a new generation without leaking the old picture, an ended or failed source is reported, and
//! stopping releases both the running and the waiting source at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::media::{FrameSourceKind, MediaError, MediaFrameSource, PixelFormat, VideoFrame};
use mixdog_remote::webrtc::capture::SharedSource;
use tokio::sync::mpsc;

const BOUND: Duration = Duration::from_secs(20);

/// A source whose pictures the test hands over one at a time; `released` turns true once it is dropped.
struct Scripted {
    frames: mpsc::UnboundedReceiver<Result<Option<VideoFrame>, MediaError>>,
    released: Arc<AtomicBool>,
}

impl Drop for Scripted {
    fn drop(&mut self) {
        self.released.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl MediaFrameSource for Scripted {
    fn kind(&self) -> FrameSourceKind {
        FrameSourceKind::Screen { display: 0 }
    }

    async fn next_frame(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        self.frames.recv().await.unwrap_or(Ok(None))
    }
}

struct Handle {
    feed: mpsc::UnboundedSender<Result<Option<VideoFrame>, MediaError>>,
    released: Arc<AtomicBool>,
}

fn scripted() -> (Scripted, Handle) {
    let (feed, frames) = mpsc::unbounded_channel();
    let released = Arc::new(AtomicBool::new(false));
    (Scripted { frames, released: released.clone() }, Handle { feed, released })
}

fn picture(seq: u64) -> VideoFrame {
    VideoFrame {
        width: 2,
        height: 2,
        stride: 8,
        format: PixelFormat::Bgra,
        data: Bytes::from(vec![seq as u8; 16]),
        seq,
        captured_at: Duration::from_millis(seq),
    }
}

async fn until(what: &str, mut done: impl FnMut() -> bool) {
    mixdog_rt::time::timeout(BOUND, async {
        while !done() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("{what} within the bound"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stopping_releases_the_running_source_and_one_that_arrives_afterwards_at_once() {
    mixdog_rt::testing::tokens();
    let (running, running_handle) = scripted();
    let shared = SharedSource::start(Box::new(running));
    shared.stop();
    until("the running source is released", || running_handle.released.load(Ordering::SeqCst)).await;

    let (late, late_handle) = scripted();
    shared.set_source(Box::new(late));
    assert!(late_handle.released.load(Ordering::SeqCst), "a source that arrives after stop is released before set_source returns");
}
