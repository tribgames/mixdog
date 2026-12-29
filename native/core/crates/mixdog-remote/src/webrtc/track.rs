//! One viewer's outgoing VP8 video: its own encoder thread (the `webrtc-media` executor, below RT
//! priority) fed with the newest picture of a shared [`SharedSource`]. Frame-rate and bitrate
//! limits, congestion estimates and keyframe requests belong to this viewer alone.
//!
//! The thread never waits on the viewer. Encoded pictures go through a small bounded ring; a
//! viewer that falls behind loses pictures, asks for a keyframe and skips deltas until it gets
//! one. A source that outpaces the encoder is coalesced to its newest frame.
//!
//! A picture is encoded when its slot opens: one `max_framerate` interval after the last one, and
//! not before the connection's pacer has sent the last one ([`LinkQueue`]). Until then only the
//! newest frame is held, so motion the path cannot carry costs frames and never builds a queue of
//! old pictures. A requested keyframe waits for neither.
//!
//! What a picture costs this PC is held to what it has to spare ([`super::load`]).
//!
//! A source that hands over only changes ([`Shot::only_changes`]) leaves the still picture to this
//! thread: it is encoded again until it is sharp, and then once a second ([`Still`]).

use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;
use std::time::Instant;

use bytes::Bytes;
use mixdog_core_api::domain::media::EncodingParams;
use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::domain::media::VideoCodec;
use mixdog_core_api::domain::media::VideoTrack;
use mixdog_rt::MediaThread;
use mixdog_rt::ThreadToken;
use tokio::sync::Notify;
use tokio::sync::broadcast;
use tokio::sync::watch;

use super::capture::SharedSource;
use super::capture::Shot;
pub use super::capture::SourceState;

use super::convert::I420Buf;
use super::encoder::DEFAULT_BITRATE_BPS;
use super::encoder::EncodedFrame;
use super::encoder::RATE_CONTROL_FPS;
use super::encoder::Vp8Encoder;

/// Pictures a viewer may fall behind before it loses some.
const RING: usize = 4;
/// The pause between encodes of a still picture when no frame rate is set.
const UNCAPPED_PAUSE: Duration = Duration::from_millis(33);

/// A picture in motion may be made this long before the path has carried the last one. The longer it waits the further it has moved, and
/// past the encoder's search it costs as much as the one it waited for: a scroll would stay slow until it ends.
const MOTION_CREDIT: Duration = Duration::from_millis(50);

/// Encodes a still picture gets after a change that fitted one picture's share of the bitrate. Text that stops moving goes from
/// 31 dB to its first plateau of 39 dB in eight at 1440p; the rest of the picture was sharp already.
const TOUCH_UP: u32 = 10;
/// The same after a picture that took more than its share, a scroll or a keyframe: the rate control then coarsens everything until
/// it has made up for it. At 1440p and 2.5 Mbps the picture is as sharp as it gets (42 to 45 dB) after 90 to 120.
const SHARPEN: u32 = 120;
/// How often a picture that is sharp is sent again. A receiver takes three seconds without a picture for a loss and asks for a
/// keyframe, and the loss of the last packets of a picture shows only when something follows them.
const STILL_INTERVAL: Duration = Duration::from_secs(1);

/// Payload bytes of one RTP packet of a picture, and what each packet adds to them: the 1200-byte packet less its header and the VP8
/// descriptor.
const PACKET_PAYLOAD: usize = 1187;
const PACKET_OVERHEAD: usize = 13;

/// One encoded picture of one viewer.
#[derive(Debug)]
pub struct EncodedSample {
    pub data: Bytes,
    pub keyframe: bool,
    /// The moment it shows the screen at: when the picture was taken, or, for one encoded again, when that was.
    pub at: Instant,
    pub width: u32,
    pub height: u32,
}

/// Counters of one track (the sender side of the live view's measurement line).
#[derive(Clone, Debug, Default)]
pub struct TrackStats {
    pub frames_captured: u64,
    /// Frames replaced by a newer one before they were encoded.
    pub frames_superseded: u64,
    pub frames_encoded: u64,
    pub keyframes: u64,
    /// Frames the converter or encoder refused.
    pub frames_failed: u64,
    pub total_encode_time: Duration,
    pub width: u32,
    pub height: u32,
    pub bitrate_bps: u32,
    pub source: SourceState,
}

struct Control {
    params: EncodingParams,
    keyframe: bool,
    stopped: bool,
    /// Estimates of what this viewer's path carries; the encoder follows the lowest.
    estimates: HashMap<u64, u32>,
    next_subscription: u64,
}

struct Shared {
    control: Mutex<Control>,
    wake: Notify,
    #[cfg(test)]
    stats_changed: Notify,
    out: broadcast::Sender<Arc<EncodedSample>>,
    stats: Mutex<TrackStats>,
    source: Arc<SharedSource>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl Shared {
    fn request_keyframe(&self) {
        lock(&self.control).keyframe = true;
        self.wake.notify_one();
    }
}

pub struct Vp8Track {
    shared: Arc<Shared>,
}

impl Vp8Track {
    /// Starts this viewer's encoder thread on the shared `source`. The first subscription gets a
    /// keyframe.
    pub fn start(token: MediaThread, source: Arc<SharedSource>) -> io::Result<Arc<Self>> {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_time().build()?;
        let (out, _) = broadcast::channel(RING);
        let shared = Arc::new(Shared {
            control: Mutex::new(Control {
                params: EncodingParams::SCREEN_DEFAULT,
                keyframe: false,
                stopped: false,
                estimates: HashMap::new(),
                next_subscription: 0,
            }),
            wake: Notify::new(),
            #[cfg(test)]
            stats_changed: Notify::new(),
            out,
            stats: Mutex::new(TrackStats::default()),
            source: Arc::clone(&source),
        });
        let frames = source.subscribe();
        let thread_shared = Arc::clone(&shared);
        token.spawn_thread("webrtc-media", move |_| {
            runtime.block_on(media_loop(thread_shared, frames));
        })?;
        Ok(Arc::new(Self { shared }))
    }

    /// A viewer's feed. It starts at the next keyframe, which this requests.
    pub fn subscribe(&self) -> Subscription {
        // Taken before the request: the keyframe it brings would otherwise find no receiver.
        let rx = self.shared.out.subscribe();
        let id = {
            let mut control = lock(&self.shared.control);
            let id = control.next_subscription;
            control.next_subscription += 1;
            control.keyframe = true;
            id
        };
        self.shared.source.show(true);
        self.shared.wake.notify_one();
        Subscription { id, rx, shared: Arc::clone(&self.shared), need_keyframe: true }
    }

    pub fn stats(&self) -> TrackStats {
        let mut stats = lock(&self.shared.stats).clone();
        stats.source = self.shared.source.state();
        stats
    }

    #[cfg(test)]
    pub(crate) async fn wait_settled(&self) -> TrackStats {
        loop {
            let changed = self.shared.stats_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let s = self.stats();
            if s.frames_captured > 0 && s.frames_encoded + s.frames_superseded + s.frames_failed >= s.frames_captured {
                return s;
            }
            changed.await;
        }
    }
}

impl Drop for Vp8Track {
    fn drop(&mut self) {
        self.stop();
    }
}

impl VideoTrack for Vp8Track {
    fn codec(&self) -> VideoCodec {
        VideoCodec::Vp8
    }

    fn set_source(&self, source: Box<dyn MediaFrameSource>) {
        // The source is shared: replacing it replaces it for every viewer of it.
        self.shared.source.set_source(source);
    }

    fn set_encoding(&self, params: EncodingParams) -> Result<(), MediaError> {
        if params.max_bitrate_bps == Some(0) || params.max_framerate == Some(0) {
            return Err(MediaError::Encoder { detail: "zero bitrate or framerate".into() });
        }
        lock(&self.shared.control).params = params;
        self.shared.wake.notify_one();
        Ok(())
    }

    fn encoding(&self) -> EncodingParams {
        lock(&self.shared.control).params
    }

    fn request_keyframe(&self) {
        self.shared.request_keyframe();
    }

    fn stop(&self) {
        lock(&self.shared.control).stopped = true;
        self.shared.wake.notify_one();
    }
}

/// One viewer's feed of encoded pictures.
pub struct Subscription {
    id: u64,
    rx: broadcast::Receiver<Arc<EncodedSample>>,
    shared: Arc<Shared>,
    need_keyframe: bool,
}

impl Subscription {
    /// The next picture this viewer can decode; `None` once the track stopped. After the
    /// viewer fell behind, deltas are skipped until the keyframe it asked for arrives.
    pub async fn next(&mut self) -> Option<Arc<EncodedSample>> {
        loop {
            match self.rx.recv().await {
                Ok(sample) => {
                    if self.need_keyframe && !sample.keyframe {
                        continue;
                    }
                    self.need_keyframe = false;
                    return Some(sample);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    self.need_keyframe = true;
                    self.shared.request_keyframe();
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    /// The viewer's own picture loss (PLI/FIR) or any other need for a decodable start.
    pub fn need_keyframe(&mut self) {
        self.need_keyframe = true;
        self.shared.request_keyframe();
    }

    /// What this viewer's path is estimated to carry; the encoder follows the lowest estimate
    /// of all viewers, capped by the phone's `maxBitrate`.
    pub fn report_bitrate(&self, bitrate_bps: u32) {
        lock(&self.shared.control).estimates.insert(self.id, bitrate_bps);
        self.shared.wake.notify_one();
    }
}

impl Drop for Subscription {
    fn drop(&mut self) {
        lock(&self.shared.control).estimates.remove(&self.id);
        self.shared.source.show(false);
    }
}

/// What the loop reads from the control state each round.
struct Round {
    stopped: bool,
    params: EncodingParams,
    /// A keyframe is requested and not yet encoded (the encode takes the request).
    keyframe_pending: bool,
    target_bps: u32,
    /// The lowest estimate of what a viewer's path carries; `None` before the first one.
    path_bps: Option<u32>,
}

fn read_control(shared: &Shared) -> Round {
    let control = lock(&shared.control);
    let ceiling = control.params.max_bitrate_bps.unwrap_or(DEFAULT_BITRATE_BPS);
    let path_bps = control.estimates.values().copied().min();
    let target_bps = path_bps.map_or(ceiling, |estimate| estimate.min(ceiling));
    Round { stopped: control.stopped, params: control.params, keyframe_pending: control.keyframe, target_bps, path_bps }
}

/// What the connection's pacer still holds of this viewer's pictures, by the pacer's own rule: it sends them in order at the path's
/// estimate, and up to a tenth of a second of it at once after a pause. A picture encoded before this is empty would wait there behind
/// older ones, so waiting for the slot here makes none later.
///
/// Before the first estimate nothing waits here. It comes with the first picture written: the rate the pacer opens at, which is right
/// for its queue however wrong for the path, and every later one times what is left of the queue anew.
struct LinkQueue {
    /// Bits waiting; below zero, what may still go at once.
    bits: f64,
    path_bps: Option<u32>,
    at: Instant,
}

impl LinkQueue {
    fn new(now: Instant) -> Self {
        Self { bits: 0.0, path_bps: None, at: now }
    }

    /// The pacer's bucket: a tenth of a second, at least one full packet.
    fn burst(path_bps: u32) -> f64 {
        (f64::from(path_bps) / 10.0).max(12_000.0)
    }

    /// Time passes to `now`; from then on the path carries `path_bps`.
    fn follow(&mut self, path_bps: Option<u32>, now: Instant) {
        let passed = now.saturating_duration_since(self.at).as_secs_f64();
        self.bits = match (self.path_bps, path_bps) {
            (Some(before), Some(from_now)) => (self.bits - passed * f64::from(before)).max(-Self::burst(from_now)),
            (None, Some(from_now)) => self.bits - Self::burst(from_now),
            (Some(_), None) => 0.0,
            (None, None) => self.bits,
        };
        self.path_bps = path_bps;
        self.at = now;
    }

    /// A picture of `bytes` goes to the pacer.
    fn add(&mut self, bytes: usize, now: Instant) {
        self.follow(self.path_bps, now);
        // The packets' own bytes count too: left out, their one percent adds up over a long scroll.
        self.bits += ((bytes + bytes.div_ceil(PACKET_PAYLOAD) * PACKET_OVERHEAD) * 8) as f64;
    }

    /// When the pacer has sent all of it; `None` when nothing waits.
    fn empty_at(&self) -> Option<Instant> {
        let path_bps = self.path_bps?.max(1);
        (self.bits > 0.0).then(|| self.at + Duration::from_secs_f64(self.bits / f64::from(path_bps)))
    }
}

/// What a still picture still needs when its source hands over only changes.
#[derive(Default)]
struct Still {
    /// Encodes left until it is sharp.
    left: u32,
    /// The last encode was of a change, or a keyframe.
    changed: bool,
}

impl Still {
    fn encoded(&mut self, changed: bool, overspent: bool) {
        self.left = match (changed, overspent) {
            (true, true) => SHARPEN,
            (true, false) => self.left.max(TOUCH_UP),
            (false, _) => self.left.saturating_sub(1),
        };
        self.changed = changed;
    }

    /// From the last encode to the next one of the same picture. After a change the source gets the time to its next capture as well: in
    /// motion that picture is on its way, and would have to wait for this one.
    fn pause(&self, interval: Duration, capture: Duration) -> Duration {
        match (self.left, self.changed) {
            (0, _) => STILL_INTERVAL.max(interval),
            (_, true) => interval + capture,
            (_, false) => interval,
        }
    }
}

struct Pipeline {
    shared: Arc<Shared>,
    picture: I420Buf,
    encoder: Option<Vp8Encoder>,
    /// When this viewer came: a picture taken before that is shown as of now.
    began: Instant,
    /// When the last picture was encoded, on this thread's clock, and when the last new one was. The frame-rate cap counts from that:
    /// what a tap changes does not wait for a still picture that was only being sharpened.
    last_encode_at: Option<Instant>,
    last_change_at: Option<Instant>,
    /// `picture` is one of the current source's (for encoding it again).
    has_picture: bool,
    link: LinkQueue,
    still: Still,
    /// [`Shot::only_changes`] of the current source.
    only_changes: bool,
}

impl Pipeline {
    fn new(shared: Arc<Shared>) -> Self {
        let began = Instant::now();
        Self {
            shared,
            picture: I420Buf::new(),
            encoder: None,
            began,
            last_encode_at: None,
            last_change_at: None,
            has_picture: false,
            link: LinkQueue::new(began),
            still: Still::default(),
            only_changes: false,
        }
    }

    /// Encodes `shot`, or the newest picture again when `shot` is `None`. Takes a pending
    /// keyframe request.
    fn encode(&mut self, shot: Option<&Shot>, target_bps: u32) {
        let began = Instant::now();
        if !self.load_picture(shot) {
            return;
        }
        // The next slot counts from here: decoding this picture is part of its time.
        self.last_encode_at = Some(began);
        if shot.is_some() {
            self.last_change_at = Some(began);
        }
        let mut force_keyframe = std::mem::take(&mut lock(&self.shared.control).keyframe);
        let started = Instant::now();
        let (width, height) = (self.picture.width, self.picture.height);
        let search = self.shared.source.step().search;
        // A search is an encoder's for life; a picture that rests is not started over for another.
        if !self.encoder.as_ref().is_some_and(|e| e.fits(width, height) && (shot.is_none() || e.search() == search)) {
            // A new size starts a new stream: a keyframe at the new geometry.
            match Vp8Encoder::new(width, height, target_bps, search) {
                Ok(encoder) => self.encoder = Some(encoder),
                Err(error) => return self.encoder_failed(error),
            }
            force_keyframe = true;
        }
        let Some(encoder) = self.encoder.as_mut() else {
            return;
        };
        if let Err(error) = encoder.set_bitrate(target_bps) {
            return self.encoder_failed(error);
        }
        let encoded = match encoder.encode(&self.picture, shot.is_some_and(|shot| shot.only_changes), force_keyframe) {
            Ok(Some(encoded)) => encoded,
            Ok(None) => return,
            Err(error) => return self.encoder_failed(error),
        };
        let elapsed = started.elapsed();
        let bitrate_bps = encoder.bitrate_bps();
        let overspent = encoded.data.len() * 8 > bitrate_bps as usize / RATE_CONTROL_FPS;
        self.still.encoded(shot.is_some() || encoded.keyframe, overspent);
        self.has_picture = true;
        let at = shot.map_or(started, |shot| shot.taken_at.max(self.began));
        // A picture drawn whole for a new viewer, size or encoder says nothing of the ones after it.
        if shot.is_some() && !encoded.keyframe {
            self.shared.source.paid(began.elapsed(), overspent);
        }
        self.publish(encoded, at, elapsed, bitrate_bps);
    }

    /// Fills `picture` from `shot`, or keeps the current one when `shot` is `None`; false when there is none to encode.
    fn load_picture(&mut self, shot: Option<&Shot>) -> bool {
        let Some(shot) = shot else {
            return self.has_picture;
        };
        if let Err(error) = self.picture.fill(&shot.frame) {
            tracing::warn!(?error, "webrtc live view: frame refused");
            self.count_failed();
            return false;
        }
        true
    }

    fn publish(&mut self, encoded: EncodedFrame, at: Instant, elapsed: Duration, bitrate_bps: u32) {
        let (width, height) = (self.picture.width as u32, self.picture.height as u32);
        {
            let mut stats = lock(&self.shared.stats);
            stats.frames_encoded += 1;
            stats.keyframes += u64::from(encoded.keyframe);
            stats.total_encode_time += elapsed;
            stats.width = width;
            stats.height = height;
            stats.bitrate_bps = bitrate_bps;
        }
        #[cfg(test)]
        self.shared.stats_changed.notify_waiters();
        let bytes = encoded.data.len();
        // No receiver is normal (no viewer yet); the next subscriber asks for a keyframe.
        if self.shared.out.send(Arc::new(EncodedSample { data: encoded.data, keyframe: encoded.keyframe, at, width, height })).is_ok() {
            self.link.add(bytes, Instant::now());
        }
    }

    fn encoder_failed(&mut self, error: MediaError) {
        tracing::warn!(?error, "webrtc live view: encoder failed");
        self.count_failed();
        // The next picture builds a fresh encoder and starts with a keyframe.
        self.encoder = None;
    }

    fn count_failed(&self) {
        lock(&self.shared.stats).frames_failed += 1;
        #[cfg(test)]
        self.shared.stats_changed.notify_waiters();
    }

    fn reset_for_new_source(&mut self) {
        self.last_encode_at = None;
        self.last_change_at = None;
        self.has_picture = false;
    }

    /// When the next encode's slot opens, on this thread's clock: that of a newer frame (`held`), else the still picture's next one.
    /// New pictures are at least one interval apart however late frames arrive, so load can delay them but never exceed the cap.
    fn next_encode(&self, params: &EncodingParams, held: bool) -> Option<Instant> {
        let interval = min_interval(params);
        let carried = self.link.empty_at();
        let (slot, carried) = if held {
            let credited = carried.map(|at| at.checked_sub(MOTION_CREDIT).unwrap_or(at));
            (self.last_change_at.zip(interval).map(|(last, interval)| last + interval), credited)
        } else {
            let watched = self.shared.out.receiver_count() > 0;
            let last = self.last_encode_at.filter(|_| self.only_changes && watched && self.has_picture)?;
            let capture = Duration::from_millis(self.shared.source.step().capture.interval_ms.into());
            (Some(last + self.still.pause(interval.unwrap_or(UNCAPPED_PAUSE), capture)), carried)
        };
        Some(slot.max(carried).unwrap_or_else(Instant::now))
    }
}

fn min_interval(params: &EncodingParams) -> Option<Duration> {
    params.max_framerate.map(|fps| Duration::from_secs(1) / fps.max(1))
}

async fn media_loop(shared: Arc<Shared>, mut frames: watch::Receiver<Option<Shot>>) {
    let mut pipeline = Pipeline::new(Arc::clone(&shared));
    // The picture already on the source when this viewer joined is its first.
    frames.mark_changed();
    let mut source_open = true;
    let mut generation = None;
    let mut last_seq = 0u64;
    // The newest frame not yet encoded: it waits for its slot, and a newer one takes its place.
    let mut held: Option<Shot> = None;
    loop {
        let round = read_control(&shared);
        if round.stopped {
            break;
        }
        pipeline.link.follow(round.path_bps, Instant::now());
        // A request made before there is a picture waits for the first one.
        if round.keyframe_pending && (held.is_some() || pipeline.has_picture) {
            // The newest picture again: a still screen sends no new frame to carry it.
            let shot = held.take();
            pipeline.encode(shot.as_ref(), round.target_bps);
        }
        let slot = pipeline.next_encode(&round.params, held.is_some()).map(tokio::time::Instant::from_std);
        tokio::select! {
            biased;
            _ = shared.wake.notified() => {}
            changed = frames.changed(), if source_open => {
                if changed.is_err() {
                    source_open = false;
                    continue;
                }
                let shot = frames.borrow_and_update().clone();
                let Some(shot) = shot else {
                    // The source was replaced and has no picture yet.
                    held = None;
                    pipeline.reset_for_new_source();
                    continue;
                };
                if generation != Some(shot.generation) {
                    generation = Some(shot.generation);
                    held = None;
                    pipeline.reset_for_new_source();
                    last_seq = shot.frame.seq.saturating_sub(1);
                }
                pipeline.only_changes = shot.only_changes;
                // Frames the source made while this viewer was busy were replaced by this one.
                let skipped = shot.frame.seq.saturating_sub(last_seq).max(1);
                last_seq = shot.frame.seq;
                let replaced = held.replace(shot).is_some();
                {
                    let mut stats = lock(&shared.stats);
                    stats.frames_captured += skipped;
                    stats.frames_superseded += skipped - 1 + u64::from(replaced);
                }
                #[cfg(test)]
                shared.stats_changed.notify_waiters();
            }
            _ = mixdog_rt::time::sleep_until(slot.unwrap_or_else(tokio::time::Instant::now)), if slot.is_some() => {
                let shot = held.take();
                pipeline.encode(shot.as_ref(), round.target_bps);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use mixdog_core_api::domain::media::FrameSourceKind;
    use mixdog_core_api::domain::media::PixelFormat;
    use mixdog_core_api::domain::media::VideoFrame;
    use tokio::sync::mpsc;

    use super::*;

    /// A test bound, not a protocol timer.
    const BOUND: Duration = Duration::from_secs(20);

    /// A capture that hands over what the test sends.
    struct Scripted {
        frames: mpsc::UnboundedReceiver<VideoFrame>,
        only_changes: bool,
    }

    #[async_trait]
    impl MediaFrameSource for Scripted {
        fn kind(&self) -> FrameSourceKind {
            FrameSourceKind::Screen { display: 0 }
        }

        fn only_changes(&self) -> bool {
            self.only_changes
        }

        async fn next_frame(&mut self) -> Result<Option<VideoFrame>, MediaError> {
            Ok(self.frames.recv().await)
        }
    }

    fn capture(only_changes: bool) -> (mpsc::UnboundedSender<VideoFrame>, Arc<SharedSource>) {
        let (tx, frames) = mpsc::unbounded_channel();
        (tx, SharedSource::start(Box::new(Scripted { frames, only_changes })))
    }

    fn frame(width: u32, height: u32, seq: u64, data: Vec<u8>) -> VideoFrame {
        let captured_at = Duration::from_millis(20) * seq as u32;
        VideoFrame { width, height, stride: width * 4, format: PixelFormat::Bgrx, data: Bytes::from(data), seq, captured_at }
    }

    /// A picture with nothing in common with the others: some 9 to 75 kB at any bitrate.
    fn noise(seq: u64) -> VideoFrame {
        let mut state = seq;
        let data = std::iter::repeat_with(|| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 56) as u8
        });
        frame(320, 240, seq, data.take(320 * 240 * 4).collect())
    }

    async fn next(viewer: &mut Subscription) -> Arc<EncodedSample> {
        mixdog_rt::time::timeout(BOUND, viewer.next()).await.expect("a picture within the bound").expect("the track runs")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn motion_the_path_cannot_carry_costs_frames_and_the_newest_one_still_arrives() {
        const PATH_BPS: u32 = 2_000_000;
        let tokens = mixdog_rt::testing::tokens();
        let (frames, shared) = capture(false);
        let track = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
        let mut viewer = track.subscribe();
        viewer.report_bitrate(PATH_BPS);
        let start = Instant::now();
        let motion = tokio::spawn(async move {
            for seq in 0..15 {
                frames.send(noise(seq)).unwrap();
                mixdog_rt::time::sleep(Duration::from_millis(20)).await;
            }
            // The newest one is told by its size.
            frames.send(frame(64, 48, 15, vec![90; 64 * 48 * 4])).unwrap();
            frames
        });
        let mut older_bits = 0.0;
        loop {
            let picture = next(&mut viewer).await;
            let carried = f64::from(PATH_BPS) * (start.elapsed() + MOTION_CREDIT).as_secs_f64() + LinkQueue::burst(PATH_BPS);
            assert!(older_bits <= carried, "a picture queues longer than its credit behind older ones: {older_bits} bits, {carried} carried");
            older_bits += (picture.data.len() * 8) as f64;
            if picture.width == 64 {
                break;
            }
        }
        drop(motion.await);
        shared.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_video_asks_for_its_capture_only_while_it_is_shown() {
        let tokens = mixdog_rt::testing::tokens();
        let (_frames, shared) = capture(true);
        let mut demand = shared.demand();
        let mut asked = async || {
            mixdog_rt::time::timeout(BOUND, demand.changed()).await.unwrap().unwrap();
            *demand.borrow_and_update()
        };
        let track = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
        let viewer = track.subscribe();
        let whole = asked().await.expect("a video is shown");
        assert!(!whole.light);
        let other = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
        let second = other.subscribe();
        // The videos fall behind together: both are made on this PC.
        for _ in 0..5 {
            shared.paid(Duration::from_millis(200), false);
        }
        assert!(asked().await.expect("both are shown").light);
        drop((viewer, second));
        assert_eq!(asked().await, None, "a connection that failed leaves the pictures as they were");
        let _later = track.subscribe();
        assert_eq!(asked().await, Some(whole), "a new video starts afresh");
        shared.stop();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_a_picture_known_to_move_is_drawn_coarser() {
        let tokens = mixdog_rt::testing::tokens();
        let mut sizes = Vec::new();
        for only_changes in [false, true] {
            let (frames, shared) = capture(only_changes);
            let track = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
            let mut viewer = track.subscribe();
            frames.send(noise(0)).unwrap();
            sizes.push(next(&mut viewer).await.data.len());
            shared.stop();
        }
        assert!(sizes[0] > sizes[1] * 3 / 2, "{sizes:?}");
    }

    #[test]
    fn a_picture_that_changed_is_sharpened_once_its_capture_brought_no_newer_one() {
        let (interval, capture) = (Duration::from_millis(33), Duration::from_millis(84));
        let mut still = Still::default();
        still.encoded(true, false);
        assert_eq!(still.pause(interval, capture), interval + capture);
        still.encoded(false, false);
        assert_eq!(still.pause(interval, capture), interval);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_requested_keyframe_does_not_wait_for_the_path() {
        const PATH_BPS: u32 = 10_000;
        let tokens = mixdog_rt::testing::tokens();
        let (frames, shared) = capture(false);
        let track = Vp8Track::start(tokens.media_thread, Arc::clone(&shared)).unwrap();
        let mut viewer = track.subscribe();
        viewer.report_bitrate(PATH_BPS);
        frames.send(noise(0)).unwrap();
        let first = next(&mut viewer).await;
        assert!(first.keyframe && (first.data.len() * 8) as u64 > u64::from(PATH_BPS) * BOUND.as_secs(), "the path is busy past the test's bound");
        viewer.need_keyframe();
        assert!(next(&mut viewer).await.keyframe);
        shared.stop();
    }
}
