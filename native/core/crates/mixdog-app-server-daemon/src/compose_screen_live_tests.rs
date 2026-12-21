use std::collections::VecDeque;
use std::sync::OnceLock;
use std::sync::Weak;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use futures::future::BoxFuture;
use mixdog_app_server::HostMedia;
use mixdog_core_api::ConnectionNotifier;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::domain::computer::ScreenInput as InputOp;
use mixdog_core_api::domain::media::FrameSourceKind;
use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::PixelFormat;
use mixdog_core_api::domain::media::VideoFrame;
use mixdog_core_api::domain::mock::MockComputerBackend;
use mixdog_core_api::ids::Method;
use mixdog_protocol::Origin;
use mixdog_remote::registry::DeviceRegistry;
use mixdog_remote::webrtc::capture::Shot;
use mixdog_remote::webrtc::config::Candidate;
use mixdog_remote::webrtc::config::IceServer;
use mixdog_remote::webrtc::host::HostEnv;
use mixdog_remote::webrtc::host::Picture;
use mixdog_remote::webrtc::signal::ClientSignal;
use mixdog_remote::webrtc::signal::CloseReason;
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
use crate::live_view::LiveViewService;
use crate::live_view::PairedScreenAccess;
use crate::live_view::ScreenEnd;
use crate::live_view::tests::DummyHost;
use crate::live_view::tests::Scripted;
use crate::live_view::tests::runtime;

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
struct Watched(Arc<AtomicBool>);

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
        self.0.store(true, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn the_end_of_a_screen_lets_its_capture_go() {
    let ends: [fn(&ScreenLive); 2] = [|live| live.sink().geometry_changed(KEY, None), |live| live.closed(KEY, None)];
    for end in ends {
        let dropped = Arc::new(AtomicBool::new(false));
        let screens = Arc::new(Screens { capture: Mutex::new(Some(Ok(Box::new(Watched(dropped.clone()))))) });
        let (live, _env) = live(screens);
        live.sink().geometry_changed(KEY, Some(geometry(8, 4)));
        let shared = until(|| live.track(KEY).ok()).await;
        end(&live);
        until(|| dropped.load(Ordering::SeqCst).then_some(())).await;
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

/// What a session has let go of.
#[derive(Clone, Default)]
struct Released {
    capture: Arc<AtomicBool>,
    input: Arc<AtomicBool>,
    pill: Arc<AtomicBool>,
}

impl Released {
    fn all(&self) -> bool {
        [&self.capture, &self.input, &self.pill].iter().all(|part| part.load(Ordering::SeqCst))
    }

    fn none(&self) -> bool {
        [&self.capture, &self.input, &self.pill].iter().all(|part| !part.load(Ordering::SeqCst))
    }
}

/// A session's input host: it serves at once and reports nothing.
struct InputHost(Arc<AtomicBool>);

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
        self.0.store(true, Ordering::SeqCst);
        Box::pin(async {})
    }

    fn kill(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Pill(Arc<AtomicBool>);

impl ScreenIndicatorPort for Pill {
    fn show(&self, _state: IndicatorState) {}

    fn update(&self, _controlling: bool) {}

    fn hide(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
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
    released: Released,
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
        self.sources.capture(screen_id).map_err(|error| format!("{error:?}"))?;
        Ok(Box::new(Watched(self.released.capture.clone())))
    }

    fn attach(&self, sink: Arc<dyn ScreenSink>) {
        assert!(self.sink.0.set(sink).is_ok(), "the sessions are bound once");
    }
}

fn sessions() -> Arc<Sessions> {
    mixdog_rt::testing::tokens();
    let sink = Arc::new(Bound::default());
    let released = Released::default();
    let (input, pill) = (released.input.clone(), released.pill.clone());
    let sources = ScreenSources::new(ScreenSourcesDeps {
        backend: Arc::new(MockComputerBackend::default()),
        displays: None,
        installer: Arc::new(PcAccessHelper::new(std::env::temp_dir().join("mixdog-screen-live-tests-no-helper.exe"))),
        input_host: Arc::new(move || Arc::new(InputHost(input.clone())) as Arc<dyn ScreenInputHost>),
        indicator: Arc::new(move || Arc::new(Pill(pill.clone())) as Arc<dyn ScreenIndicatorPort>),
        pc_access: None,
        pixels: None,
        sink: sink.clone(),
        log: Arc::new(|_| {}),
    });
    Arc::new(Sessions { sources, sink, released })
}

/// A granted phone, the PC's real screen sessions and the live-view host the phone's signals reach.
async fn phone() -> (Arc<ScreenLive>, Arc<Env>, Arc<Sessions>) {
    let screens = sessions();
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

const PEER: &str = "p";
const OTHER_PHONE: &str = "8";

/// The signals pushed to the phone. Those of a parked connection wait in its session and reach the phone on its return.
#[derive(Default)]
struct Inbox(Mutex<Vec<Value>>);

impl ConnectionNotifier for Inbox {
    fn notify(&self, _connection: ConnectionId, _method: Method, params: Value) -> Result<(), CoreError> {
        lock(&self.0).push(params["signal"].clone());
        Ok(())
    }
}

/// A paired phone whose screen the live view has opened over the PC's real sessions, with a scripted peer connection.
struct Viewing {
    service: LiveViewService,
    inbox: Arc<Inbox>,
    peers: Arc<Scripted>,
    registry: Arc<DeviceRegistry>,
    screens: Arc<Sessions>,
    _dir: tempfile::TempDir,
}

impl Viewing {
    async fn start() -> Self {
        let screens = sessions();
        let dir = tempfile::tempdir().unwrap();
        let registry = Arc::new(DeviceRegistry::default());
        registry.attach_peer_in(1, PEER, "cred", "Pixel", "Safari");
        registry.connect_relay_in(PHONE.0, PEER, 1);
        registry.set_peer_transport_in(1, PEER);
        let peers = Arc::new(Scripted::default());
        let inbox = Arc::new(Inbox::default());
        let service = LiveViewService::with_peers(
            Arc::new(DummyHost),
            inbox.clone(),
            HostMedia::new(1 << 20),
            runtime(dir.path()),
            peers.clone(),
            Arc::new(PairedScreenAccess::new(Arc::new(|_| Some("cred".to_owned())), Arc::new(|_| false), Arc::new(|_| true))),
        );
        assert!(service.bind_screens(screens.clone()).is_ok(), "the screens are bound once");
        service.follow_presence(registry.clone());
        let this = Self { service, inbox, peers, registry, screens, _dir: dir };
        this.ready().await;
        assert!(this.screens.released.none());
        this
    }

    /// The phone's signal `body` of its screen.
    async fn signal(&self, mut body: Value) {
        body["v"] = json!(1);
        body["source"] = json!({ "kind": "screen", "screenId": "0" });
        let call = CoreRequest {
            method: Method("browser/webrtcSignal"),
            params: json!({ "signal": body }),
            op: None,
            ctx: CallContext::connection(PHONE, Origin::Relay, tokio_util::sync::CancellationToken::new()),
        };
        self.service.call(call).await.expect("the signal is taken");
    }

    async fn ready(&self) {
        self.signal(json!({ "type": "ready", "receiveCodecs": ["video/VP8"] })).await;
    }

    /// The newest signal of `kind` the phone was sent.
    async fn sent(&self, kind: &str) -> Value {
        until(|| lock(&self.inbox.0).iter().rfind(|signal| signal["type"] == kind).cloned()).await
    }

    /// The peer of [`start`](Self::start) comes up and is promoted: the phone watches.
    async fn watches(&self) {
        const ID: &str = "connection-id-0001";
        let value = vec!["AB"; 32].join(":");
        let sdp = format!("v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:sha-256 {value}\r\n");
        let of_peer = |mut body: Value| {
            body["connectionId"] = json!(ID);
            body["generation"] = json!(1);
            self.signal(body)
        };
        self.peers.tell(ID, SenderEvent::Offer { connection_id: ID.into(), sdp: sdp.clone() });
        let geometry = self.sent("offer").await["geometry"].clone();
        of_peer(json!({ "type": "answer", "sdp": sdp, "fingerprints": [{ "algorithm": "sha-256", "value": value }] })).await;
        let certificate = json!({ "fingerprintAlgorithm": "sha-256", "fingerprint": value });
        self.peers.tell(ID, SenderEvent::Connected { connection_id: ID.into(), certificate: Some(certificate) });
        self.peers.tell(ID, SenderEvent::CaptureOk { source_key: KEY.into() });
        self.signal(json!({ "type": "geometry-ack", "geometryGeneration": geometry["generation"] })).await;
        of_peer(json!({
            "type": "media-ready",
            "documentId": null,
            "geometryGeneration": geometry["generation"],
            "pixelWidth": geometry["pixelWidth"],
            "pixelHeight": geometry["pixelHeight"],
        }))
        .await;
        let epoch = self.sent("promote").await["inputEpoch"].clone();
        of_peer(json!({ "type": "promote-ack", "inputEpoch": epoch })).await;
    }

    /// The phone takes its kept session up and finds what was sent meanwhile. Its app then does what every version of it does, told
    /// nothing of the resume (`remote-webrtc-viewer.ts` `closedByDesktop`): it asks for the screen again if the last close says it may.
    async fn comes_back(&self) {
        self.returned();
        let close = self.sent("close").await;
        if close["retryAfterMs"] == json!(0) {
            self.ready().await;
        }
    }

    /// The phone's screen runs again, over a second peer.
    async fn has_a_new_view(&self) {
        assert!(self.holds_the_display(), "the phone asked for its screen");
        const ID: &str = "connection-id-0002";
        let sdp = format!("v=0\r\no=- 1 2 IN IP4 127.0.0.1\r\ns=-\r\na=fingerprint:sha-256 {}\r\n", vec!["AB"; 32].join(":"));
        self.peers.tell(ID, SenderEvent::Offer { connection_id: ID.into(), sdp });
        until(|| lock(&self.inbox.0).iter().any(|signal| signal["type"] == "offer" && signal["connectionId"] == ID).then_some(())).await;
    }

    fn peer_fails(&self) {
        let failed = SenderEvent::Failed { connection_id: "connection-id-0001".into(), reason: CloseReason::IceFailed, detail: None };
        self.peers.tell("connection-id-0001", failed);
    }

    /// The phone's relay leg ends and its session is kept for its return.
    fn parked(&self) {
        self.registry.set_peer_background_in(1, PEER);
    }

    /// The phone took its kept session up again.
    fn returned(&self) {
        self.registry.set_peer_transport_in(1, PEER);
    }

    fn holds_the_display(&self) -> bool {
        self.screens.sources.resolve("0", &PHONE.0.to_string(), false).is_some()
    }

    async fn ended(&self) {
        until(|| self.screens.released.all().then_some(())).await;
        self.screens.sources.grant(OTHER_PHONE, OTHER_PHONE, "Other").expect("the other phone is granted");
        until(|| self.screens.sources.resolve("0", OTHER_PHONE, true)).await;
    }
}

#[tokio::test]
async fn a_phone_that_vanished_ends_its_screen_when_its_peer_fails_on_a_parked_connection() {
    let viewing = Viewing::start().await;
    viewing.parked();
    viewing.peer_fails();
    viewing.ended().await;
}

#[tokio::test]
async fn a_phone_whose_peer_had_failed_ends_its_screen_when_its_connection_is_parked() {
    let viewing = Viewing::start().await;
    viewing.peer_fails();
    assert!(viewing.holds_the_display(), "the phone is still there and may try again");
    viewing.parked();
    viewing.ended().await;
}

#[tokio::test]
async fn a_short_loss_of_the_relay_leaves_a_working_view_and_its_screen_alone() {
    let viewing = Viewing::start().await;
    viewing.parked();
    // The change is applied by a task of its own; that nothing follows can only be waited for.
    mixdog_rt::time::sleep(Duration::from_millis(50)).await;
    assert!(viewing.holds_the_display() && viewing.screens.released.none());
    viewing.returned();
    // Back on a leg, a peer that fails is the phone's to try again.
    viewing.peer_fails();
    assert!(viewing.holds_the_display() && viewing.screens.released.none());
}

#[tokio::test]
async fn a_phone_that_vanished_while_it_watched_gets_its_picture_again_by_itself() {
    let viewing = Viewing::start().await;
    viewing.watches().await;
    viewing.parked();
    viewing.peer_fails();
    until(|| viewing.screens.released.all().then_some(())).await;
    viewing.comes_back().await;
    viewing.has_a_new_view().await;
}

#[tokio::test]
async fn a_phone_that_vanished_while_its_view_came_up_gets_its_picture_by_itself() {
    let viewing = Viewing::start().await;
    viewing.parked();
    viewing.peer_fails();
    until(|| viewing.screens.released.all().then_some(())).await;
    viewing.comes_back().await;
    viewing.has_a_new_view().await;
}
