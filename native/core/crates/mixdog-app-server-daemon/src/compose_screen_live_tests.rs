use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::Weak;
use std::time::Duration;

use bytes::Bytes;
use futures::future::BoxFuture;
use mixdog_core_api::domain::computer::ScreenInput as InputOp;
use mixdog_core_api::domain::media::FrameSourceKind;
use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoFrame;
use mixdog_core_api::domain::mock::MockComputerBackend;
use mixdog_remote::webrtc::capture::Shot;
use mixdog_remote::webrtc::config::Candidate;
use mixdog_remote::webrtc::config::IceServer;
use mixdog_remote::webrtc::host::HostEnv;
use mixdog_remote::webrtc::host::Picture;
use mixdog_remote::webrtc::signal::ClientSignal;
use mixdog_remote::webrtc::signal::DesktopSignal;
use mixdog_remote::webrtc::signal::Source;
use mixdog_tools::desktop::pc_access_helper::PcAccessHelper;
use mixdog_tools::desktop::screen_source::HelperPictureFrame;
use mixdog_tools::desktop::screen_source::IndicatorState;
use mixdog_tools::desktop::screen_source::InputDesktop;
use mixdog_tools::desktop::screen_source::PixelArea;
use mixdog_tools::desktop::screen_source::ScreenAccessEnd;
use mixdog_tools::desktop::screen_source::ScreenIndicatorPort;
use mixdog_tools::desktop::screen_source::ScreenInputHost;
use mixdog_tools::desktop::screen_source::ScreenSources;
use mixdog_tools::desktop::screen_source::ScreenSourcesDeps;
use mixdog_tools::desktop::screen_source::VideoArea;
use serde_json::json;

use super::*;
use crate::live_view::ScreenEnd;

const KEY: &str = "screen:0";
const PHONE: ConnectionId = ConnectionId(7);

#[derive(Default)]
struct Env {
    closed: Mutex<Vec<String>>,
    /// The screens a phone's signal resolves to, and the tracks its peers open (the live view's own).
    live: OnceLock<Weak<ScreenLive>>,
    /// Each peer's track: an `Err` ends the connection as `sender-failed`.
    opened: Mutex<Vec<Result<(), String>>>,
}

impl HostEnv for Env {
    fn spawn(&self, _work: BoxFuture<'static, ()>) {}

    fn send_signal(&self, _client: &str, _signal: &DesktopSignal) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn source(&self, source: &Source, _client: &str, signal: &str) -> Option<Arc<dyn VideoSource>> {
        let Source::Screen { screen_id } = source else { return None };
        self.live.get()?.upgrade()?.source(screen_id, PHONE, signal == "ready")
    }

    fn open(&self, _connection_id: &str, source_key: &str, _ice_servers: &[IceServer], _receive_codecs: &[String]) {
        let track = self.live.get().and_then(Weak::upgrade).ok_or_else(|| "no screens".to_owned()).and_then(|live| live.track(source_key));
        lock(&self.opened).push(track.map(drop));
    }

    fn answer(&self, _connection_id: &str, _sdp: &str) {}

    fn candidate(&self, _connection_id: &str, _candidate: &Option<Candidate>) {}

    fn channel_send(&self, _connection_id: &str, _text: &str) {}

    fn close(&self, _connection_id: &str) {}

    fn push_picture(&self, _source_key: &str, _frame_id: u64, _picture: &Picture) {}

    fn source_closed(&self, source_key: &str) {
        lock(&self.closed).push(source_key.to_owned());
    }

    fn report(&self, _event: &str, _data: Value) {}

    fn new_connection_id(&self) -> String {
        String::new()
    }

    fn now(&self) -> f64 {
        0.0
    }

    fn set_timer(&self, _ms: u64, _run: Arc<dyn Fn(u64) + Send + Sync>) -> u64 {
        0
    }

    fn clear_timer(&self, _handle: u64) {}
}

/// Pictures that are handed over once, and then none comes.
struct Pictures(VecDeque<VideoFrame>);

#[async_trait]
impl MediaFrameSource for Pictures {
    fn kind(&self) -> FrameSourceKind {
        FrameSourceKind::Screen { display: 0 }
    }

    async fn next_frame(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        match self.0.pop_front() {
            Some(frame) => Ok(Some(frame)),
            None => std::future::pending().await,
        }
    }
}

struct Screens {
    capture: Mutex<Option<Result<Box<dyn MediaFrameSource>, String>>>,
}

impl Screens {
    fn capturing(frames: Vec<VideoFrame>) -> Arc<Self> {
        Arc::new(Self { capture: Mutex::new(Some(Ok(Box::new(Pictures(frames.into()))))) })
    }

    fn refusing() -> Arc<Self> {
        Arc::new(Self { capture: Mutex::new(Some(Err("the display cannot be captured".to_owned()))) })
    }
}

#[async_trait]
impl PhoneScreens for Screens {
    async fn displays(&self) -> Result<Value, String> {
        Ok(json!([]))
    }

    async fn grant(&self, _connection: ConnectionId) -> Result<(), String> {
        Ok(())
    }

    fn withdraw(&self, _connection: ConnectionId, _ended: ScreenEnd) {}

    fn resolve(&self, _screen_id: &str, _connection: ConnectionId, _ready: bool) -> Option<Arc<ScreenViewer>> {
        None
    }

    fn capture(&self, _screen_id: &str) -> Result<Box<dyn MediaFrameSource>, String> {
        lock(&self.capture).take().unwrap_or_else(|| Err("no capture".to_owned()))
    }

    fn attach(&self, _sink: Arc<dyn ScreenSink>) {}
}

fn picture(width: u32, height: u32, bgr: [u8; 3]) -> VideoFrame {
    let data: Vec<u8> = (0..width * height).flat_map(|_| [bgr[0], bgr[1], bgr[2], 0]).collect();
    VideoFrame { width, height, stride: width * 4, format: PixelFormat::Bgrx, data: Bytes::from(data), seq: 0, captured_at: Duration::ZERO }
}

fn geometry(width: u32, height: u32) -> Value {
    json!({ "generation": 1, "cssWidth": 1920, "cssHeight": 1080, "deviceScaleFactor": 1, "pixelWidth": width, "pixelHeight": height })
}

fn live(screens: Arc<Screens>) -> (Arc<ScreenLive>, Arc<Env>) {
    mixdog_rt::testing::tokens();
    let env = Arc::new(Env::default());
    (ScreenLive::new(LiveHost::new(env.clone()), screens), env)
}

/// The events are applied by a task of their own: waits until `ready` holds.
#[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
async fn until<T>(mut ready: impl FnMut() -> Option<T>) -> T {
    for _ in 0..3_000 {
        if let Some(found) = ready() {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
    panic!("the live view did not apply the screen's events");
}

async fn shot(shared: &SharedSource) -> Shot {
    let shots = shared.subscribe();
    until(|| shots.borrow().clone()).await
}

#[tokio::test]
async fn the_track_of_a_screen_is_its_capture_scaled_onto_the_locked_geometry() {
    let (live, _env) = live(Screens::capturing(vec![picture(16, 8, [10, 20, 30])]));
    assert!(live.track(KEY).is_err(), "a screen with no geometry has no track");
    live.sink().geometry_changed(KEY, Some(geometry(8, 4)));
    let shared = until(|| live.track(KEY).ok()).await;
    let shot = shot(&shared).await;
    assert_eq!((shot.frame.width, shot.frame.height), (8, 4));
    assert_eq!(&shot.frame.data[..4], &[10, 20, 30, 0xff][..]);
    // Every connection of the screen shares the one source.
    assert!(Arc::ptr_eq(&shared, &live.track(KEY).unwrap()));
}

#[tokio::test]
async fn a_screen_that_cannot_be_captured_has_no_track() {
    let (live, _env) = live(Screens::refusing());
    live.sink().geometry_changed(KEY, Some(geometry(8, 4)));
    let detail = until(|| live.track(KEY).err().filter(|detail| detail != "the screen has no locked geometry")).await;
    assert_eq!(detail, "the display cannot be captured");
}

#[tokio::test]
async fn a_geometry_the_contract_refuses_is_no_geometry() {
    let (live, _env) = live(Screens::capturing(vec![]));
    live.sink().geometry_changed(KEY, Some(geometry(7, 4)));
    // The events are applied in order: once this one's geometry has, the refused one has been judged.
    live.sink().geometry_changed("screen:1", Some(geometry(8, 4)));
    until(|| live.track("screen:1").ok()).await;
    assert_eq!(live.track(KEY).err().as_deref(), Some("the screen has no locked geometry"));
}

#[tokio::test]
async fn the_end_of_a_screen_ends_its_track_and_tells_the_host() {
    let (live, env) = live(Screens::capturing(vec![picture(8, 4, [1, 2, 3])]));
    live.sink().geometry_changed(KEY, Some(geometry(8, 4)));
    until(|| live.track(KEY).ok()).await;
    live.sink().geometry_changed(KEY, None);
    until(|| lock(&env.closed).contains(&KEY.to_owned()).then_some(())).await;
    assert!(live.track(KEY).is_err());
}

/// A capture that says when it is let go.
struct Watched(Arc<std::sync::atomic::AtomicBool>);

#[async_trait]
impl MediaFrameSource for Watched {
    fn kind(&self) -> FrameSourceKind {
        FrameSourceKind::Screen { display: 0 }
    }

    async fn next_frame(&mut self) -> Result<Option<VideoFrame>, MediaError> {
        std::future::pending().await
    }
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

#[tokio::test]
async fn the_end_of_a_screen_lets_its_capture_go() {
    let ends: [fn(&ScreenLive); 2] = [|live| live.sink().geometry_changed(KEY, None), |live| live.closed(KEY, None)];
    for end in ends {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let screens = Arc::new(Screens { capture: Mutex::new(Some(Ok(Box::new(Watched(dropped.clone()))))) });
        let (live, _env) = live(screens);
        live.sink().geometry_changed(KEY, Some(geometry(8, 4)));
        let shared = until(|| live.track(KEY).ok()).await;
        end(&live);
        until(|| dropped.load(std::sync::atomic::Ordering::SeqCst).then_some(())).await;
        drop(shared);
    }
}

#[tokio::test]
async fn the_helpers_frames_are_the_track_while_it_serves_and_the_capture_returns_after() {
    let (live, _env) = live(Screens::capturing(vec![picture(8, 4, [1, 2, 3])]));
    let sink = live.sink();
    sink.geometry_changed(KEY, Some(geometry(8, 4)));
    // The helper serves before any connection opened the track: the first one gets the drawn track.
    sink.drawn_track(KEY, true);
    let shared = until(|| live.track(KEY).ok()).await;
    let frame = |bgr: u8| ScreenFrame {
        document_id: None,
        geometry: geometry(8, 4),
        epoch: 5,
        mime_type: "image/x-bgrx",
        picture: HelperPictureFrame {
            pixels: Arc::new((0..4 * 4 * 8).map(|at| if at % 4 == 3 { 0 } else { bgr }).collect()),
            rows: 0..4,
            width: 8,
            height: 4,
            stride: 32,
            source: PixelArea { x: 0, y: 0, width: 8, height: 4 },
            target: VideoArea { x: 0.0, y: 0.0, width: 8.0, height: 4.0 },
        },
    };
    sink.frame(KEY, frame(200));
    let drawn = shot(&shared).await;
    assert_eq!((drawn.frame.width, drawn.frame.height), (8, 4));
    assert_eq!(&drawn.frame.data[..3], &[200, 200, 200][..]);
    // The helper stopped serving: the capture is the track again (a new generation of the shared source).
    sink.drawn_track(KEY, false);
    until(|| lock(&live.core.feeds).get(KEY).is_some_and(|feed| feed.drawn.is_none()).then_some(())).await;
    // A helper frame after that is nobody's.
    sink.frame(KEY, frame(9));
}

#[tokio::test]
async fn a_helper_frame_before_the_helper_serves_is_dropped() {
    let (live, _env) = live(Screens::capturing(vec![]));
    let sink = live.sink();
    sink.geometry_changed(KEY, Some(geometry(8, 4)));
    sink.channel_push(KEY, json!({ "v": 1, "kind": "screen-video" }));
    let mut ignored = ScreenFrame {
        document_id: None,
        geometry: geometry(8, 4),
        epoch: 1,
        mime_type: "image/x-bgrx",
        picture: HelperPictureFrame {
            pixels: Arc::new(vec![0; 128]),
            rows: 0..4,
            width: 8,
            height: 4,
            stride: 32,
            source: PixelArea { x: 0, y: 0, width: 8, height: 4 },
            target: VideoArea { x: 0.0, y: 0.0, width: 8.0, height: 4.0 },
        },
    };
    sink.frame(KEY, ignored.clone());
    ignored.epoch = 2;
    sink.frame(KEY, ignored);
    let shared = until(|| live.track(KEY).ok()).await;
    assert!(shared.subscribe().borrow().is_none(), "nothing was drawn");
}

#[test]
fn a_frame_the_worker_has_not_taken_is_replaced_and_control_events_keep_their_order() {
    let queue = Queue::default();
    let frame = |epoch: u64| ScreenFrame {
        document_id: None,
        geometry: geometry(8, 4),
        epoch,
        mime_type: "image/x-bgrx",
        picture: HelperPictureFrame {
            pixels: Arc::new(vec![0; 128]),
            rows: 0..4,
            width: 8,
            height: 4,
            stride: 32,
            source: PixelArea { x: 0, y: 0, width: 8, height: 4 },
            target: VideoArea { x: 0.0, y: 0.0, width: 8.0, height: 4.0 },
        },
    };
    queue.event(None, Op::Capture("a".into()));
    queue.frame(None, "screen:0", frame(1));
    queue.event(None, Op::Drawn("b".into(), true));
    queue.frame(None, "screen:0", frame(2));
    queue.frame(None, "screen:0", frame(3));
    assert!(matches!(queue.take(), Some(Next::Event((_, Op::Capture(key)))) if key == "a"));
    assert!(matches!(queue.take(), Some(Next::Event((_, Op::Drawn(key, true)))) if key == "b"));
    assert!(matches!(queue.take(), Some(Next::Frame(_, _, frame)) if frame.epoch == 3));
    assert!(queue.take().is_none(), "the replaced frames were never queued");
}
#[test]
fn a_frame_of_an_ended_session_does_not_displace_the_current_one_and_a_closed_queue_yields_nothing() {
    let queue = Queue::default();
    let frame = |epoch: u64| ScreenFrame {
        document_id: None,
        geometry: geometry(8, 4),
        epoch,
        mime_type: "image/x-bgrx",
        picture: HelperPictureFrame {
            pixels: Arc::new(vec![0; 128]),
            rows: 0..4,
            width: 8,
            height: 4,
            stride: 32,
            source: PixelArea { x: 0, y: 0, width: 8, height: 4 },
            target: VideoArea { x: 0.0, y: 0.0, width: 8.0, height: 4.0 },
        },
    };
    queue.frame(Some(2), KEY, frame(20));
    queue.frame(Some(1), KEY, frame(10));
    let mut epochs = Vec::new();
    while let Some(Next::Frame(_, session, frame)) = queue.take() {
        epochs.push((session, frame.epoch));
    }
    epochs.sort();
    assert_eq!(epochs, vec![(Some(1), 10), (Some(2), 20)]);
    queue.event(None, Op::Capture("a".into()));
    queue.close();
    assert!(queue.take().is_none());
}

/// A session's input host: it serves at once and reports nothing.
struct InputHost;

impl ScreenInputHost for InputHost {
    fn start(&self) -> BoxFuture<'static, Result<(), String>> {
        Box::pin(async { Ok(()) })
    }

    fn input(&self, _op: InputOp) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn cursor(&self) -> BoxFuture<'static, Result<Vec<String>, String>> {
        Box::pin(async { Ok(vec!["0".to_owned(), "0".to_owned()]) })
    }

    fn desktop(&self) -> Option<InputDesktop> {
        None
    }

    fn session(&self) -> Option<u32> {
        None
    }

    fn on_desktop(&self, _listener: Arc<dyn Fn(&InputDesktop) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }

    fn on_exit(&self, _listener: Arc<dyn Fn(&()) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }

    fn stop(&self) -> BoxFuture<'static, ()> {
        Box::pin(async {})
    }

    fn kill(&self) {}
}

struct Pill;

impl ScreenIndicatorPort for Pill {
    fn show(&self, _state: IndicatorState) {}

    fn update(&self, _controlling: bool) {}

    fn hide(&self) {}
}

/// The live view's sink, bound once the live view exists: the sessions are made before it.
#[derive(Default)]
struct Bound(OnceLock<Arc<dyn ScreenSink>>);

impl ScreenSink for Bound {
    fn for_session(&self, id: u64) -> Option<Arc<dyn ScreenSink>> {
        self.0.get()?.for_session(id)
    }

    fn geometry_changed(&self, key: &str, geometry: Option<Value>) {
        if let Some(sink) = self.0.get() {
            sink.geometry_changed(key, geometry);
        }
    }

    fn capture_changed(&self, key: &str) {
        if let Some(sink) = self.0.get() {
            sink.capture_changed(key);
        }
    }

    fn channel_push(&self, key: &str, message: Value) {
        if let Some(sink) = self.0.get() {
            sink.channel_push(key, message);
        }
    }

    fn drawn_track(&self, key: &str, drawn: bool) {
        if let Some(sink) = self.0.get() {
            sink.drawn_track(key, drawn);
        }
    }

    fn frame(&self, key: &str, frame: ScreenFrame) {
        if let Some(sink) = self.0.get() {
            sink.frame(key, frame);
        }
    }
}

/// The PC's real screen sessions, over one 1920×1080 display.
struct Sessions {
    sources: ScreenSources,
    sink: Arc<Bound>,
}

#[async_trait]
impl PhoneScreens for Sessions {
    async fn displays(&self) -> Result<Value, String> {
        Ok(Value::Array(self.sources.displays().await))
    }

    async fn grant(&self, connection: ConnectionId) -> Result<(), String> {
        let id = connection.0.to_string();
        self.sources.grant(&id, &id, "Phone")?;
        self.sources.displays().await;
        Ok(())
    }

    fn withdraw(&self, connection: ConnectionId, _ended: ScreenEnd) {
        self.sources.withdraw(&connection.0.to_string(), ScreenAccessEnd::Revoked);
    }

    fn resolve(&self, screen_id: &str, connection: ConnectionId, ready: bool) -> Option<Arc<ScreenViewer>> {
        self.sources.resolve(screen_id, &connection.0.to_string(), ready)
    }

    fn capture(&self, screen_id: &str) -> Result<Box<dyn MediaFrameSource>, String> {
        self.sources.capture(screen_id).map_err(|error| format!("{error:?}"))
    }

    fn attach(&self, sink: Arc<dyn ScreenSink>) {
        assert!(self.sink.0.set(sink).is_ok(), "the sessions are bound once");
    }
}

/// A granted phone, the PC's real screen sessions and the live-view host the phone's signals reach.
async fn phone() -> (Arc<ScreenLive>, Arc<Env>, Arc<Sessions>) {
    mixdog_rt::testing::tokens();
    let sink = Arc::new(Bound::default());
    let sources = ScreenSources::new(ScreenSourcesDeps {
        backend: Arc::new(MockComputerBackend::default()),
        displays: None,
        installer: Arc::new(PcAccessHelper::new(std::env::temp_dir().join("mixdog-screen-live-tests-no-helper.exe"))),
        input_host: Arc::new(|| Arc::new(InputHost) as Arc<dyn ScreenInputHost>),
        indicator: Arc::new(|| Arc::new(Pill) as Arc<dyn ScreenIndicatorPort>),
        pc_access: None,
        pixels: None,
        sink: sink.clone(),
        log: Arc::new(|_| {}),
    });
    let screens = Arc::new(Sessions { sources, sink });
    let env = Arc::new(Env::default());
    let live = ScreenLive::new(LiveHost::new(env.clone()), screens.clone());
    screens.attach(live.sink());
    assert!(env.live.set(Arc::downgrade(&live)).is_ok());
    screens.grant(PHONE).await.expect("the phone is granted its screen");
    (live, env, screens)
}

fn size_of(live: &ScreenLive) -> Option<LockedSize> {
    lock(&live.core.feeds).get(KEY).and_then(|feed| feed.size)
}

/// The phone's `ready` makes the session and opens its peer in one host turn, which the queued geometry event cannot enter.
#[tokio::test]
async fn a_fresh_screens_ready_opens_its_track_before_the_sessions_geometry_event_is_applied() {
    let (live, env, _screens) = phone().await;
    let ready = ClientSignal::Ready {
        source: Source::Screen { screen_id: "0".into() },
        receive_codecs: vec!["video/VP8".into()],
        video_limit: None,
        viewer_attempt: Some(1),
    };
    live.core.host.signal(&PHONE.0.to_string(), &ready, &[]).await.expect("the ready is taken");
    assert_eq!(*lock(&env.opened), vec![Ok(())], "one peer opened its track and none failed as sender-failed");
    assert_eq!(size_of(&live), Some(LockedSize { width: 1920, height: 1080 }));
}

#[tokio::test]
async fn a_fresh_session_takes_its_own_geometry_not_the_size_of_the_session_before() {
    let (live, _env, screens) = phone().await;
    let first = live.source("0", PHONE, true).and_then(|page| page.screen_session()).expect("the first session");
    let previous = lock(&live.core.feeds).get(KEY).and_then(|feed| feed.viewer.clone()).expect("the first session's feed");
    let client = PHONE.0.to_string();
    screens.sources.withdraw(&client, ScreenAccessEnd::Revoked);
    screens.sources.grant(&client, &client, "Phone").expect("granted again");
    let next = until(|| screens.sources.resolve("0", &client, true).filter(|viewer| viewer.id() != first)).await;
    // Under the host turn no queued event of either session is applied: the feed still holds the first session's size.
    live.core.host.screen_event(|| {
        lock(&live.core.feeds)
            .insert(KEY.to_owned(), Feed { size: Some(LockedSize { width: 8, height: 4 }), viewer: Some(previous), shared: None, drawn: None });
        let page = live.source("0", PHONE, true).expect("the next session");
        assert_eq!(page.screen_session(), Some(next.id()));
        assert_eq!(size_of(&live), Some(LockedSize { width: 1920, height: 1080 }));
    });
}
