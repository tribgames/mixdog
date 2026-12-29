//! Frame sources the host pushes into: the in-app browser view (JPEG paint frames that Electron
//! main sends as X17 binary frames, `purpose = browserView`) and the secure-desktop helper's
//! BGRX frames. Computer capture comes from `ComputerBackend::screen_source` and needs no
//! adapter. A paired phone is no session: it takes the `"default"` backend
//! (`ComputerSessions::backend("")`), the state Node's host keeps for a request that names none.
//!
//! A [`FrameSink`] keeps only the newest frame: a source nobody is encoding for, or an encoder
//! behind the producer, never queues pictures.

use std::time::Instant;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_core_api::domain::media::FrameSourceKind;
use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoFrame;
use tokio::sync::watch;

/// The producer end. Dropping it ends the source.
pub struct FrameSink {
    tx: watch::Sender<Option<VideoFrame>>,
    origin: Instant,
    seq: u64,
}

impl FrameSink {
    /// Publishes a picture, replacing the one not yet taken. `Err` for geometry that cannot
    /// describe `data`.
    pub fn push(&mut self, format: PixelFormat, width: u32, height: u32, stride: u32, data: Bytes) -> Result<(), MediaError> {
        let frame = VideoFrame { width, height, stride, format, data, seq: self.seq, captured_at: self.origin.elapsed() };
        if let Some(required) = frame.required_len()
            && frame.data.len() < required
        {
            return Err(MediaError::InvalidFrame { reason: "frame data shorter than its geometry".into() });
        }
        self.seq += 1;
        self.tx.send_replace(Some(frame));
        Ok(())
    }

    /// A browser paint frame, to be shown at `width` x `height`: a JPEG captured at another size is scaled onto it.
    pub fn push_jpeg(&mut self, width: u32, height: u32, data: Bytes) -> Result<(), MediaError> {
        self.push(PixelFormat::Jpeg, width, height, 0, data)
    }
}

/// The consumer end, handed to a [`super::track::Vp8Track`].
pub struct FeedSource {
    kind: FrameSourceKind,
    rx: watch::Receiver<Option<VideoFrame>>,
}

/// A source fed by [`FrameSink`]; `kind` names what it carries.
pub fn frame_feed(kind: FrameSourceKind) -> (FrameSink, FeedSource) {
    let (tx, rx) = watch::channel(None);
    (FrameSink { tx, origin: Instant::now(), seq: 0 }, FeedSource { kind, rx })
}

#[async_trait]
impl MediaFrameSource for FeedSource {
    fn kind(&self) -> FrameSourceKind {
        self.kind.clone()
    }

    /// Chromium pictures a page when it paints: one at rest sends nothing, and a phone that lost its last picture would wait for ever.
    fn only_changes(&self) -> bool {
        matches!(self.kind, FrameSourceKind::BrowserView { .. })
    }

    /// Cancel-safe: a frame is taken only when the future completes.
    async fn next_frame(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        loop {
            if self.rx.changed().await.is_err() {
                return Ok(None);
            }
            if let Some(frame) = self.rx.borrow_and_update().clone() {
                return Ok(Some(frame));
            }
        }
    }
}
