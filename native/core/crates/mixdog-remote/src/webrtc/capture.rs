//! The shared capture of one frame source. Every viewer of the source has its own encoder
//! pipeline ([`super::track::Vp8Track`]); they all read the newest picture from here, so capture
//! runs once however many phones watch and a slow encoder only ever skips pictures for itself.
//! With no pipeline reading, no picture is asked of the source; the last one stays for the next.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;
use std::time::Instant;

use mixdog_core_api::domain::media::MediaError;
use mixdog_core_api::domain::media::MediaFrameSource;
use mixdog_core_api::domain::media::VideoFrame;
use mixdog_rt::TaskClass;
use tokio::sync::Notify;
use tokio::sync::watch;

use super::load::Load;
use super::load::Step;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum SourceState {
    #[default]
    Live,
    /// The source returned `Ok(None)`.
    Ended,
    Failed(MediaError),
}

/// What the videos made of a source ask of its capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CaptureRate {
    /// Few pixels while the picture moves, every one once it rests.
    pub light: bool,
    /// Between two pictures.
    pub interval_ms: u32,
}

/// The newest picture of a source. `generation` changes when the source is replaced.
#[derive(Clone, Debug)]
pub struct Shot {
    pub generation: u64,
    pub frame: Arc<VideoFrame>,
    /// [`MediaFrameSource::only_changes`] of the source.
    pub only_changes: bool,
    /// When the source handed it over. Each source counts `captured_at` from a start of its own.
    pub taken_at: Instant,
}

struct Control {
    replacement: Option<Box<dyn MediaFrameSource>>,
    stopped: bool,
}

pub struct SharedSource {
    control: Mutex<Control>,
    wake: Notify,
    shots: watch::Sender<Option<Shot>>,
    state: Mutex<SourceState>,
    /// How many viewers are shown a video of it, and what those take of the PC: all are made on this one.
    videos: Mutex<(usize, Load)>,
    demand: watch::Sender<Option<CaptureRate>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl SharedSource {
    /// Starts reading `source` (a task on RT-W: it only moves frames).
    pub fn start(source: Box<dyn MediaFrameSource>) -> Arc<Self> {
        let (shots, _) = watch::channel(None);
        let this = Arc::new(Self {
            control: Mutex::new(Control { replacement: None, stopped: false }),
            wake: Notify::new(),
            shots,
            state: Mutex::new(SourceState::Live),
            videos: Mutex::default(),
            demand: watch::channel(None).0,
        });
        mixdog_rt::spawn("webrtc-capture", TaskClass::Work, read_loop(Arc::clone(&this), source));
        this
    }

    /// Replaces the source (screen ↔ secure desktop); viewers see a new generation.
    /// One that arrives after [`Self::stop`] is released at once.
    pub fn set_source(&self, source: Box<dyn MediaFrameSource>) {
        let superseded = {
            let mut control = lock(&self.control);
            if control.stopped { Some(source) } else { control.replacement.replace(source) }
        };
        drop(superseded);
        self.wake.notify_one();
    }

    /// A viewer's feed of the newest picture: the source is read while one is held.
    pub fn subscribe(&self) -> watch::Receiver<Option<Shot>> {
        let shots = self.shots.subscribe();
        self.wake.notify_one();
        shots
    }

    /// One viewer more is shown a video of this source, or one less.
    pub(super) fn show(&self, one_more: bool) {
        self.change_videos(|(shown, load)| match one_more {
            true => {
                *shown += 1;
                if *shown == 1 {
                    *load = Load::default();
                }
            }
            false => *shown -= 1,
        });
    }

    /// A new picture of one of the videos took `time` here, and more than its share of the path if `large`.
    pub(super) fn paid(&self, time: Duration, large: bool) {
        self.change_videos(|(_, load)| load.made(time, large, Instant::now()));
    }

    fn change_videos(&self, change: impl FnOnce(&mut (usize, Load))) {
        let mut videos = lock(&self.videos);
        change(&mut videos);
        let demand = (videos.0 > 0).then(|| videos.1.step().capture);
        self.demand.send_if_modified(|held| std::mem::replace(held, demand) != demand);
    }

    /// What the next picture of a video may take.
    pub(super) fn step(&self) -> &'static Step {
        lock(&self.videos).1.step()
    }

    /// What the videos made of this source ask of its capture; `None` while there is none.
    pub fn demand(&self) -> watch::Receiver<Option<CaptureRate>> {
        self.demand.subscribe()
    }

    pub fn state(&self) -> SourceState {
        lock(&self.state).clone()
    }

    /// A replacement not yet taken is released now, as Node stops a capture that arrives once its source has closed
    /// (`source-capture.ts:62`, `:90`), rather than when the last holder of this source lets it go.
    pub fn stop(&self) {
        let pending = {
            let mut control = lock(&self.control);
            control.stopped = true;
            control.replacement.take()
        };
        drop(pending);
        self.wake.notify_one();
    }
}

impl Drop for SharedSource {
    fn drop(&mut self) {
        self.stop();
    }
}

/// `MediaFrameSource::next_frame` must be cancel-safe: a control change drops the pending call.
async fn read_loop(shared: Arc<SharedSource>, mut source: Box<dyn MediaFrameSource>) {
    let mut live = true;
    let mut generation = 0u64;
    loop {
        let (stopped, replacement) = {
            let mut control = lock(&shared.control);
            (control.stopped, control.replacement.take())
        };
        if stopped {
            break;
        }
        if let Some(replacement) = replacement {
            source = replacement;
            live = true;
            generation += 1;
            // The old source's picture must not be encoded for the new one.
            shared.shots.send_replace(None);
            *lock(&shared.state) = SourceState::Live;
        }
        let watched = shared.shots.receiver_count() > 0;
        tokio::select! {
            biased;
            () = shared.wake.notified() => {}
            () = shared.shots.closed(), if watched => {}
            next = source.next_frame(), if live && watched => match next {
                Ok(Some(frame)) => {
                    let shot = Shot { generation, frame: Arc::new(frame), only_changes: source.only_changes(), taken_at: Instant::now() };
                    shared.shots.send_replace(Some(shot));
                }
                Ok(None) => {
                    live = false;
                    *lock(&shared.state) = SourceState::Ended;
                }
                Err(error) => {
                    live = false;
                    *lock(&shared.state) = SourceState::Failed(error);
                }
            },
        }
    }
}
