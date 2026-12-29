//! The browser view's end of the host media stream: pictures the host sends over X17 reach the
//! live-view encoder as the newest frame of their stream (`host/browser/viewFrames`).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use bytes::Bytes;
use mixdog_app_protocol::media::MediaFrameHeader;
use mixdog_app_server::StreamTarget;
use mixdog_remote::webrtc::sources::FrameSink;

/// The target of one `host/browser/viewFrames` stream, bound in `HostMedia` by stream id. Never
/// waits: a picture replaces the one not yet taken.
pub struct BrowserViewFeed(Mutex<FrameSink>);

impl BrowserViewFeed {
    pub fn new(sink: FrameSink) -> Arc<Self> {
        Arc::new(Self(Mutex::new(sink)))
    }
}

impl StreamTarget for BrowserViewFeed {
    fn jpeg(&self, header: MediaFrameHeader, jpeg: Bytes) {
        // A picture that cannot describe itself is dropped like any junk frame.
        let _ = self.0.lock().unwrap_or_else(PoisonError::into_inner).push_jpeg(u32::from(header.width), u32::from(header.height), jpeg);
    }
}
