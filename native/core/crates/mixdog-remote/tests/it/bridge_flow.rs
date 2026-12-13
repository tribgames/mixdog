//! The bridge's two directions move apart: a reply the phone's stream has not taken holds only the phone-bound writer, so the
//! phone's frames keep reaching the core, both directions keep their order, a slow phone holds at most the peer's room, and a
//! closed phone lets go of everything waiting for it at once.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_remote::bridge::{Bridge, DialError, Dialer, Frame, PhoneSink, Settling, TO_PHONE_BYTES, ToPhone, UpEvent, Upstream};
use tokio::sync::{Semaphore, mpsc};

struct CoreSocket {
    to_core: mpsc::UnboundedSender<Frame>,
    from_core: mpsc::UnboundedReceiver<UpEvent>,
    reads: Arc<AtomicUsize>,
    closed: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl Upstream for CoreSocket {
    async fn send(&mut self, frame: Frame) -> Result<(), DialError> {
        self.to_core.send(frame).map_err(|_| DialError)
    }
    async fn recv(&mut self) -> Option<UpEvent> {
        let event = self.from_core.recv().await;
        self.reads.fetch_add(1, Ordering::SeqCst);
        event
    }
    async fn close(&mut self, _: u16) {
        let _ = self.closed.send(());
    }
}

/// The core's end of one dialed peer: what the bridge forwarded, the socket the core writes, and how many of its frames were read.
struct Core {
    taken: mpsc::UnboundedReceiver<Frame>,
    writes: mpsc::UnboundedSender<UpEvent>,
    reads: Arc<AtomicUsize>,
    closed: mpsc::UnboundedReceiver<()>,
}

struct CoreDialer(mpsc::UnboundedSender<Core>);

#[async_trait]
impl Dialer for CoreDialer {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        let (to_core, taken) = mpsc::unbounded_channel();
        let (writes, from_core) = mpsc::unbounded_channel();
        let (closed_tx, closed) = mpsc::unbounded_channel();
        let reads = Arc::new(AtomicUsize::new(0));
        let _ = self.0.send(Core { taken, writes, reads: reads.clone(), closed });
        Ok(Box::new(CoreSocket { to_core, from_core, reads, closed: closed_tx }))
    }
}

fn text(frame: &ToPhone) -> String {
    match frame {
        ToPhone::Frame { frame: Frame::Text(text), .. } => text.clone(),
        ToPhone::Frame { frame: Frame::Binary(bytes), .. } => format!("binary:{}", bytes.len()),
        ToPhone::Close { code, .. } => format!("close:{code}"),
    }
}

fn is_big(message: &ToPhone) -> bool {
    text(message).starts_with("big")
}

/// Counts what was let go of without finishing.
struct Released(Arc<AtomicUsize>);

impl Drop for Released {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// A sink with no stream of its own: a `big` frame's delivery waits for a release; everything is recorded once delivered.
struct Slow {
    phone: mpsc::UnboundedSender<String>,
    release: Arc<Semaphore>,
}

#[async_trait]
impl PhoneSink for Slow {
    async fn deliver(&self, message: ToPhone) {
        if is_big(&message) {
            self.release.acquire().await.unwrap().forget();
        }
        let _ = self.phone.send(text(&message));
    }
}

/// A stream sink: each message takes its place at once (recorded), and a `big` frame is in the stream only once released.
struct Stream {
    phone: mpsc::UnboundedSender<String>,
    release: Arc<Semaphore>,
    dropped: Arc<AtomicUsize>,
}

#[async_trait]
impl PhoneSink for Stream {
    async fn deliver(&self, message: ToPhone) {
        if let Some(rest) = self.hand_over(message).await {
            rest.await;
        }
    }

    async fn hand_over(&self, message: ToPhone) -> Option<Settling> {
        let big = is_big(&message);
        let _ = self.phone.send(text(&message));
        big.then(|| -> Settling {
            let (release, guard) = (self.release.clone(), Released(self.dropped.clone()));
            Box::pin(async move {
                release.acquire().await.unwrap().forget();
                std::mem::forget(guard);
            })
        })
    }
}

struct Rig {
    bridge: Bridge,
    core: Core,
    phone: mpsc::UnboundedReceiver<String>,
    release: Arc<Semaphore>,
    dropped: Arc<AtomicUsize>,
}

async fn rig(stream: bool) -> Rig {
    let (dialed, mut cores) = mpsc::unbounded_channel();
    let (phone_tx, phone) = mpsc::unbounded_channel();
    let (release, dropped) = (Arc::new(Semaphore::new(0)), Arc::new(AtomicUsize::new(0)));
    let sink: Arc<dyn PhoneSink> = if stream {
        Arc::new(Stream { phone: phone_tx, release: release.clone(), dropped: dropped.clone() })
    } else {
        Arc::new(Slow { phone: phone_tx, release: release.clone() })
    };
    let bridge = Bridge::new(Arc::new(CoreDialer(dialed)), sink);
    bridge.client_open_as("p", 0);
    let core = next("core dialed", &mut cores).await;
    Rig { bridge, core, phone, release, dropped }
}

async fn next<T>(what: &str, rx: &mut mpsc::UnboundedReceiver<T>) -> T {
    mixdog_rt::time::timeout(Duration::from_secs(5), rx.recv()).await.unwrap_or_else(|_| panic!("{what}")).unwrap_or_else(|| panic!("{what}: channel closed"))
}

/// Lets every task run until all of them wait (the clock is paused, so it moves only once nothing can run).
async fn settle() {
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
}

fn core_writes(core: &Core, frame: &str) {
    core.writes.send(UpEvent::Frame(Frame::Text(frame.into()))).unwrap();
}

/// While a reply waits for the phone, the phone's next request, its cancel of that very call and its input reach the core in the
/// order sent (a write behind the reads before it), and what the core sends after the reply reaches the phone behind it.
#[tokio::test(start_paused = true)]
async fn a_reply_waiting_for_the_phone_does_not_stop_the_phones_frames_reaching_the_core() {
    let mut rig = rig(false).await;
    core_writes(&rig.core, "big-reply-1");
    settle().await;
    let sent = ["read-2", "read-3", "cancel-1", "write-4", "input"];
    for frame in sent {
        assert!(rig.bridge.from_phone("p", 0, Frame::Text(frame.into())));
    }
    for frame in sent {
        assert_eq!(next("the phone's frame reached the core while a reply waits", &mut rig.core.taken).await, Frame::Text(frame.into()));
    }
    for frame in ["event-a", "reply-2", "reply-3"] {
        core_writes(&rig.core, frame);
    }
    settle().await;
    assert!(rig.phone.try_recv().is_err(), "nothing passes the waiting reply");
    rig.release.add_permits(1);
    for frame in ["big-reply-1", "event-a", "reply-2", "reply-3"] {
        assert_eq!(next("the phone's frames in the core's order", &mut rig.phone).await, frame);
    }
}

/// A phone that takes nothing holds at most the peer's room of the core's frames (each counted as at least 1/256 of it): the
/// frame past it is read and held, the core's socket is not read again, and the phone's frames still reach the core. Once the
/// phone takes them every frame arrives, in order, none dropped.
#[tokio::test(start_paused = true)]
async fn a_slow_phone_holds_at_most_the_room_and_the_core_is_left_unread_past_it() {
    let mut rig = rig(false).await;
    core_writes(&rig.core, "big-0");
    for n in 1..400 {
        core_writes(&rig.core, &format!("s{n}"));
    }
    settle().await;
    assert_eq!(rig.core.reads.load(Ordering::SeqCst), 257, "256 frames fill the room, one more waits for a place");
    assert!(rig.bridge.from_phone("p", 0, Frame::Text("ping".into())));
    assert_eq!(next("the phone's frame reached the core at the bound", &mut rig.core.taken).await, Frame::Text("ping".into()));
    rig.release.add_permits(1);
    assert_eq!(next("first", &mut rig.phone).await, "big-0");
    for n in 1..400 {
        assert_eq!(next("every frame, in order", &mut rig.phone).await, format!("s{n}"));
    }
    assert_eq!(rig.core.reads.load(Ordering::SeqCst), 400);
}

/// A frame larger than the room waits until the room is empty and then holds it alone: while the phone has not taken it, the frame
/// read after it waits for a place and the core's socket is not read again.
#[tokio::test(start_paused = true)]
async fn a_frame_larger_than_the_room_is_held_alone() {
    let mut rig = rig(false).await;
    core_writes(&rig.core, "big-0");
    let large = format!("big-{}", "x".repeat(TO_PHONE_BYTES as usize + 1));
    core_writes(&rig.core, &large);
    core_writes(&rig.core, "after-1");
    core_writes(&rig.core, "after-2");
    settle().await;
    assert_eq!(rig.core.reads.load(Ordering::SeqCst), 2, "the large frame waits for the whole room; nothing after it is read");
    rig.release.add_permits(1);
    assert_eq!(next("first", &mut rig.phone).await, "big-0");
    settle().await;
    assert_eq!(rig.core.reads.load(Ordering::SeqCst), 3, "the large frame holds the whole room: the next frame waits for a place");
    assert!(rig.phone.try_recv().is_err(), "the phone has not taken the large frame");
    rig.release.add_permits(1);
    assert_eq!(next("the large frame", &mut rig.phone).await.len(), large.len());
    assert_eq!(next("after it", &mut rig.phone).await, "after-1");
    assert_eq!(next("after that", &mut rig.phone).await, "after-2");
}

/// On a stream sink each message takes its place in order without waiting for the stream to take the one before it, and the
/// core's close is handed over only once the frames before it are in the stream.
#[tokio::test(start_paused = true)]
async fn frames_take_their_places_in_order_and_a_close_waits_for_the_frames_before_it() {
    let mut rig = rig(true).await;
    for frame in ["big-reply", "event-a", "big-last"] {
        core_writes(&rig.core, frame);
    }
    rig.core.writes.send(UpEvent::Closed { code: 4002, reason: "version".into() }).unwrap();
    for frame in ["big-reply", "event-a", "big-last"] {
        assert_eq!(next("handed over without waiting for the stream", &mut rig.phone).await, frame);
    }
    settle().await;
    assert!(rig.phone.try_recv().is_err(), "the close waits for the frames before it");
    rig.release.add_permits(1);
    settle().await;
    assert!(rig.phone.try_recv().is_err(), "one frame is still not in the stream");
    rig.release.add_permits(1);
    assert_eq!(next("the close after its frames", &mut rig.phone).await, "close:4002");
}

/// A closed (or unpaired) phone lets go of everything waiting for it at once: every frame not yet in its stream, the queue, and
/// the core's socket.
#[tokio::test(start_paused = true)]
async fn closing_the_phone_releases_everything_waiting_for_it_at_once() {
    let mut rig = rig(true).await;
    for n in 0..300 {
        core_writes(&rig.core, &format!("big-{n}"));
    }
    settle().await;
    assert_eq!(rig.core.reads.load(Ordering::SeqCst), 257);
    let mut handed = 0;
    while rig.phone.try_recv().is_ok() {
        handed += 1;
    }
    assert_eq!(handed, 256, "the room's worth is handed over and waits for the stream");
    assert!(rig.bridge.close_peer("p", 0));
    next("the core's socket closed", &mut rig.core.closed).await;
    settle().await;
    assert_eq!(rig.dropped.load(Ordering::SeqCst), 256, "every waiting frame was let go of");
    assert_eq!(rig.bridge.peer_count(), 0);
    assert!(rig.phone.try_recv().is_err(), "nothing more reaches the closed phone");
}
