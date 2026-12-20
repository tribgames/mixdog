//! The live view's half of the phone's whole-PC screen (Node: `remote-webrtc/host.ts` with the sender window's capture and drawn
//! tracks, and `screen-webrtc-sources.ts`'s resolver): what turns a screen session of the sources into a video source of the
//! live-view host, and what the session's sink does to the host and the track.
//!
//! - Resolve: a client's screen signal reaches its session through [`PhoneScreens::resolve`], which creates one for the owner's
//!   `ready`; the session is the host's [`VideoSource`] ([`ScreenPage`]: start, stop, the locked geometry, input, release, the
//!   state a promoted channel is told, the phone's `screen-frame-seen` / `screen-helper-*` messages).
//! - Track: the first connection of a screen opens its track (`track`): the display's capture scaled onto the locked geometry
//!   (`LockedCapture`), or the helper's drawn frames while the secure-desktop helper serves. Every connection encodes the same
//!   shared source; a geometry change renews the capture, the helper path switches it in place.
//! - Sink: the session's events (geometry, capture renewals, channel pushes, drawn track, helper frames) are queued by the sink and
//!   applied in order by one task. They are never applied on the session's own thread: the session runs them under its turn, and the
//!   host asks the session (under the turn) while it holds a viewer, so a direct call would wait for each other.
//!
//! Where a screen cannot be captured, the track fails to open and every connection of it falls back (the phone is told it could not
//! be carried); nothing else carries it.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::ids::ConnectionId;
use mixdog_remote::webrtc::capture::SharedSource;
use mixdog_remote::webrtc::host::LiveHost;
use mixdog_remote::webrtc::host::SenderEvent;
use mixdog_remote::webrtc::host::VideoSource;
use mixdog_remote::webrtc::screen::Area;
use mixdog_remote::webrtc::screen::DrawnPicture;
use mixdog_remote::webrtc::screen::DrawnSink;
use mixdog_remote::webrtc::screen::HelperPicture;
use mixdog_remote::webrtc::screen::LockedCapture;
use mixdog_remote::webrtc::screen::LockedSize;
use mixdog_remote::webrtc::screen::drawn_feed;
use mixdog_remote::webrtc::signal::Geometry;
use mixdog_remote::webrtc::signal::HelperCredential;
use mixdog_remote::webrtc::signal::Resize;
use mixdog_remote::webrtc::signal::VideoLimit;
use mixdog_rt::TaskClass;
use mixdog_tools::desktop::screen_source::ScreenFrame;
use mixdog_tools::desktop::screen_source::ScreenSink;
use mixdog_tools::desktop::screen_source::ScreenViewer;
use serde_json::Value;
use tokio::sync::Notify;

use crate::live_view::PhoneScreens;

/// A screen's source key in the host (`screen:<screenId>`).
const KEY_PREFIX: &str = "screen:";

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The helper's track while it serves: where its frames go, and the track itself until the shared source has taken it.
struct Drawn {
    sink: DrawnSink,
    source: Option<Box<dyn MediaFrameSource>>,
}

/// One screen the host streams.
#[derive(Default)]
struct Feed {
    /// The locked geometry's pixel size.
    size: Option<LockedSize>,
    viewer: Option<Arc<ScreenViewer>>,
    /// Every connection's encoder reads this; made by the first connection.
    shared: Option<Arc<SharedSource>>,
    drawn: Option<Drawn>,
}

impl Drop for Feed {
    /// The source's read task holds it too: only a stop ends the capture.
    fn drop(&mut self) {
        if let Some(shared) = &self.shared {
            shared.stop();
        }
    }
}

/// One event of a session, in the order it happened.
enum Op {
    Geometry(String, Option<Value>),
    Capture(String),
    Channel(String, Value),
    Drawn(String, bool),
}

impl Op {
    fn key(&self) -> &str {
        match self {
            Self::Geometry(key, _) | Self::Capture(key) | Self::Channel(key, _) | Self::Drawn(key, _) => key,
        }
    }
}

type Event = (Option<u64>, Op);

/// What the sink has reported and the worker has not applied. Control events keep their order; a captured frame is not queued:
/// the worker takes the latest of each screen, and one it did not take yet is replaced by the next, so a stalled worker holds
/// at most one picture per screen.
#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    wake: Notify,
}

#[derive(Default)]
struct Pending {
    events: VecDeque<Event>,
    /// Keyed by display and session: a trailing frame of an ended session cannot displace the current one's.
    frames: HashMap<(String, Option<u64>), ScreenFrame>,
    closed: bool,
}

enum Next {
    Event(Event),
    Frame(String, Option<u64>, ScreenFrame),
}

impl Queue {
    fn event(&self, session: Option<u64>, op: Op) {
        lock(&self.pending).events.push_back((session, op));
        self.wake.notify_one();
    }

    fn frame(&self, session: Option<u64>, key: &str, frame: ScreenFrame) {
        lock(&self.pending).frames.insert((key.to_owned(), session), frame);
        self.wake.notify_one();
    }

    fn close(&self) {
        lock(&self.pending).closed = true;
        self.wake.notify_one();
    }

    fn is_closed(&self) -> bool {
        lock(&self.pending).closed
    }

    /// The next control event, else the latest frame of a screen; the capacity a drained queue held goes back.
    fn take(&self) -> Option<Next> {
        let mut pending = lock(&self.pending);
        if pending.closed {
            return None;
        }
        if let Some(event) = pending.events.pop_front() {
            if pending.events.is_empty() {
                pending.events.shrink_to_fit();
            }
            return Some(Next::Event(event));
        }
        let key = pending.frames.keys().next().cloned()?;
        let frame = pending.frames.remove(&key)?;
        let (key, session) = key;
        if pending.frames.is_empty() {
            pending.frames.shrink_to_fit();
        }
        Some(Next::Frame(key, session, frame))
    }
}

struct Core {
    host: LiveHost,
    screens: Arc<dyn PhoneScreens>,
    feeds: Mutex<HashMap<String, Feed>>,
}

/// The live view's screens (see the module header).
pub(crate) struct ScreenLive {
    core: Arc<Core>,
    ops: Arc<Queue>,
}

struct Sink {
    ops: Arc<Queue>,
    session: Option<u64>,
}

impl Sink {
    fn send(&self, op: Op) {
        self.ops.event(self.session, op);
    }
}

impl ScreenSink for Sink {
    fn for_session(&self, id: u64) -> Option<Arc<dyn ScreenSink>> {
        Some(Arc::new(Self { ops: self.ops.clone(), session: Some(id) }))
    }

    fn geometry_changed(&self, key: &str, geometry: Option<Value>) {
        self.send(Op::Geometry(key.to_owned(), geometry));
    }

    fn capture_changed(&self, key: &str) {
        self.send(Op::Capture(key.to_owned()));
    }

    fn channel_push(&self, key: &str, message: Value) {
        self.send(Op::Channel(key.to_owned(), message));
    }

    fn drawn_track(&self, key: &str, drawn: bool) {
        self.send(Op::Drawn(key.to_owned(), drawn));
    }

    fn frame(&self, key: &str, frame: ScreenFrame) {
        self.ops.frame(self.session, key, frame);
    }
}

impl ScreenLive {
    /// Must be made inside the runtime.
    pub(crate) fn new(host: LiveHost, screens: Arc<dyn PhoneScreens>) -> Arc<Self> {
        let ops = Arc::new(Queue::default());
        let queue = ops.clone();
        let core = Arc::new(Core { host, screens, feeds: Mutex::default() });
        let worker = core.clone();
        mixdog_rt::spawn("live-view-screen", TaskClass::Work, async move {
            loop {
                let Some(next) = queue.take() else {
                    if queue.is_closed() {
                        return;
                    }
                    queue.wake.notified().await;
                    continue;
                };
                worker.host.screen_event(|| {
                    // A rapid stop/start can replace the source before its queued stop or
                    // status reaches us. The display key alone no longer identifies it.
                    let current = |key: &str| lock(&worker.feeds).get(key).and_then(|feed| feed.viewer.as_ref()).map(|viewer| viewer.id());
                    match next {
                        Next::Event((session, op)) => {
                            if session.is_none() || current(op.key()) == session {
                                worker.apply(op);
                            }
                        }
                        Next::Frame(key, session, frame) => {
                            if session.is_none() || current(&key) == session {
                                worker.frame(&key, frame);
                            }
                        }
                    }
                });
            }
        });
        Arc::new(Self { core, ops })
    }

    /// The sink the screen sources report to.
    pub(crate) fn sink(&self) -> Arc<dyn ScreenSink> {
        Arc::new(Sink { ops: self.ops.clone(), session: None })
    }

    /// The host's source for a client's screen signal: the session of `screen_id` for its owner, one made for the owner's `ready`.
    pub(crate) fn source(&self, screen_id: &str, connection: ConnectionId, ready: bool) -> Option<Arc<dyn VideoSource>> {
        let page = ScreenPage { viewer: self.core.screens.resolve(screen_id, connection, ready)? };
        // The host opens the track from this geometry in the same turn, before the session's geometry event can be applied.
        let size = page.page().1.as_ref().map(locked_size);
        let mut feeds = lock(&self.core.feeds);
        let feed = feeds.entry(format!("{KEY_PREFIX}{screen_id}")).or_default();
        if feed.viewer.as_ref().is_none_or(|active| active.id() != page.viewer.id()) {
            *feed = Feed { size, viewer: Some(page.viewer.clone()), shared: None, drawn: None };
        }
        Some(Arc::new(page))
    }

    /// The source every connection of the screen `key` encodes, made by the first one. `Err` is a detail for the log.
    pub(crate) fn track(&self, key: &str) -> Result<Arc<SharedSource>, String> {
        let mut feeds = lock(&self.core.feeds);
        let feed = feeds.get_mut(key).ok_or("the screen has no locked geometry")?;
        if let Some(shared) = &feed.shared {
            return Ok(shared.clone());
        }
        let source = match feed.drawn.as_mut().and_then(|drawn| drawn.source.take()) {
            Some(drawn) => drawn,
            None => self.core.capture(key, feed.size)?,
        };
        let shared = SharedSource::start(source);
        feed.shared = Some(shared.clone());
        Ok(shared)
    }

    /// The screen ended: its track goes.
    pub(crate) fn closed(&self, key: &str, session: Option<u64>) {
        let mut feeds = lock(&self.core.feeds);
        if session.is_none() || feeds.get(key).and_then(|feed| feed.viewer.as_ref()).map(|viewer| viewer.id()) == session {
            feeds.remove(key);
        }
    }
}

impl Drop for ScreenLive {
    fn drop(&mut self) {
        self.ops.close();
    }
}

/// The locked geometry's pixel size.
fn locked_size(geometry: &Geometry) -> LockedSize {
    LockedSize { width: geometry.pixel_width as u32, height: geometry.pixel_height as u32 }
}

impl Core {
    fn apply(&self, op: Op) {
        match op {
            Op::Geometry(key, Some(value)) => match Geometry::parse(&value) {
                Ok(geometry) => {
                    lock(&self.feeds).entry(key.clone()).or_default().size = Some(locked_size(&geometry));
                    self.host.geometry_changed(&key, Some(&geometry));
                }
                Err(error) => tracing::warn!(error, key, "a screen's geometry was refused"),
            },
            Op::Geometry(key, None) => {
                self.host.geometry_changed(&key, None);
                lock(&self.feeds).remove(&key);
            }
            Op::Capture(key) => self.recapture(&key),
            Op::Channel(key, message) => self.host.channel_push(&key, &message.to_string()),
            Op::Drawn(key, drawn) => self.draw(&key, drawn),
        }
    }

    /// The display's capture scaled onto the locked size, which says once, when its first picture is on its way, that the track
    /// delivers pictures of the current geometry (`CaptureOk`).
    fn capture(&self, key: &str, size: Option<LockedSize>) -> Result<Box<dyn MediaFrameSource>, String> {
        let size = size.ok_or("the screen has no locked geometry")?;
        let screen_id = key.strip_prefix(KEY_PREFIX).ok_or("not a screen's key")?;
        let capture = self.screens.capture(screen_id)?;
        let (host, source_key) = (self.host.clone(), key.to_owned());
        Ok(Box::new(LockedCapture::new(capture, size, Box::new(move || host.sender_event(SenderEvent::CaptureOk { source_key })))))
    }

    /// The geometry changed (the display was rescaled or replaced): the capture is made again at the new size. While the helper
    /// draws, the capture is made again when it ends.
    fn recapture(&self, key: &str) {
        let (shared, size) = {
            let feeds = lock(&self.feeds);
            let Some(feed) = feeds.get(key) else { return };
            match (&feed.shared, &feed.drawn) {
                (Some(shared), None) => (shared.clone(), feed.size),
                _ => return,
            }
        };
        match self.capture(key, size) {
            Ok(capture) => shared.set_source(capture),
            Err(detail) => {
                tracing::warn!(detail, key, "the screen's capture was not renewed");
                self.host.sender_event(SenderEvent::CaptureFailed { source_key: key.to_owned(), detail });
            }
        }
    }

    /// The track becomes the helper's drawn one (`true`) or the capture again, for every connection, in place.
    fn draw(&self, key: &str, on: bool) {
        if !on {
            let had = lock(&self.feeds).get_mut(key).is_some_and(|feed| feed.drawn.take().is_some());
            if had {
                self.recapture(key);
            }
            return;
        }
        let mut feeds = lock(&self.feeds);
        let Some(feed) = feeds.get_mut(key) else { return };
        if feed.drawn.is_some() {
            return;
        }
        // Each picture drawn into the track is local evidence for the run's control on the secure desktop, and a picture of the
        // current geometry in the track.
        let (viewer, host, source_key) = (feed.viewer.clone(), self.host.clone(), key.to_owned());
        let (sink, source) = drawn_feed(Arc::new(move |epoch| {
            if let Some(viewer) = &viewer {
                viewer.delivered(epoch);
            }
            host.sender_event(SenderEvent::CaptureOk { source_key: source_key.clone() });
        }));
        let source: Box<dyn MediaFrameSource> = Box::new(source);
        feed.drawn = Some(match &feed.shared {
            Some(shared) => {
                shared.set_source(source);
                Drawn { sink, source: None }
            }
            None => Drawn { sink, source: Some(source) },
        });
    }

    /// A helper frame, drawn into the locked picture of its own geometry.
    fn frame(&self, key: &str, frame: ScreenFrame) {
        let feeds = lock(&self.feeds);
        let Some(drawn) = feeds.get(key).and_then(|feed| feed.drawn.as_ref()) else { return };
        let pixels = |name: &str| frame.geometry[name].as_u64().and_then(|pixels| u32::try_from(pixels).ok());
        let (Some(width), Some(height)) = (pixels("pixelWidth"), pixels("pixelHeight")) else { return };
        let picture = frame.picture;
        drawn.sink.push(DrawnPicture {
            epoch: frame.epoch,
            size: LockedSize { width, height },
            picture: HelperPicture {
                pixels: picture.pixels,
                rows: picture.rows,
                width: picture.width,
                height: picture.height,
                stride: picture.stride,
                source: Area {
                    x: picture.source.x as f64,
                    y: picture.source.y as f64,
                    width: picture.source.width as f64,
                    height: picture.source.height as f64,
                },
                target: Area { x: picture.target.x, y: picture.target.y, width: picture.target.width, height: picture.target.height },
            },
        });
    }
}

/// One viewer's screen as the live-view host drives it.
struct ScreenPage {
    viewer: Arc<ScreenViewer>,
}

#[async_trait]
impl VideoSource for ScreenPage {
    fn screen_session(&self) -> Option<u64> {
        Some(self.viewer.id())
    }

    fn start(&self) {
        self.viewer.start();
    }

    fn stop(&self) {
        self.viewer.stop();
    }

    fn page(&self) -> (Option<String>, Option<Geometry>) {
        let (document, geometry) = self.viewer.page();
        (document, geometry.and_then(|geometry| Geometry::parse(&geometry).ok()))
    }

    async fn dispatch(&self, control: &Value) -> Result<(), String> {
        self.viewer.dispatch(control.clone()).await
    }

    /// A screen's size follows its display, not the phone's window.
    async fn resize(&self, _request: &Resize) -> Result<(), String> {
        Ok(())
    }

    /// The picture is the display's own size: the phone's limit does not widen it.
    fn video_limit(&self, _limit: VideoLimit) {}

    async fn release(&self, _releases: Vec<Value>) {
        self.viewer.release().await;
    }

    fn channel_state(&self) -> Vec<Value> {
        self.viewer.channel_state()
    }

    fn frame_seen(&self, epoch: u64) {
        self.viewer.frame_seen(epoch);
    }

    fn helper_grant(&self, epoch: u64, challenge: String, signature: String) {
        self.viewer.helper_grant(epoch, challenge, signature);
    }

    fn helper_install(&self, controller_key: String) {
        self.viewer.helper_install(controller_key);
    }

    fn helper_credential(&self, controller_key: String, credential: HelperCredential) {
        self.viewer.helper_credential(controller_key, credential.user, credential.password);
    }
}

#[cfg(test)]
#[path = "compose_screen_live_tests.rs"]
mod tests;
