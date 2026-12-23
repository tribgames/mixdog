//! The writer against the feed contract (P §6.4–6.5, §14.6; RL G6): ordering, gating, lag and
//! recovery, control reserve.

use crate::common;

use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use bytes::Bytes;
use common::Peer;
use common::Wire;
use common::connect;
use common::install_rt;
use common::mock_limits;
use common::small_limits;
use mixdog_app_protocol::limits::CloseCode;
use mixdog_app_server_transport::ConnectionHub;
use mixdog_app_server_transport::ConnectionOrigin;
use mixdog_core_api::feed::AttachMode;
use mixdog_core_api::feed::Feed;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedSource;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::ResumeFrom;
use mixdog_core_api::feed::Window;
use mixdog_core_api::feed::subscribe;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::mock::EchoView;
use mixdog_core_api::mock::MockFeed;
use mixdog_core_api::mock::epoch;
use mixdog_core_api::mock::event;
use mixdog_core_api::sink::ConnectionSink;
use mixdog_core_api::sink::Lane;
use mixdog_core_api::sink::LaneRecovery;
use mixdog_core_api::sink::Reservation;
use tokio::task::yield_now;

fn view() -> Option<Arc<dyn FeedView>> {
    Some(Arc::new(EchoView))
}

fn new_feed(name: &str, limits: &mixdog_app_protocol::limits::Limits) -> Arc<MockFeed> {
    Arc::new(MockFeed::new(FeedId::from(name), epoch(9), Arc::new(EchoView), mock_limits(limits)))
}

fn publish(feed: &MockFeed, seqs: std::ops::RangeInclusive<u64>) {
    let frames: Vec<_> = seqs.map(event).collect();
    feed.publish(&frames, view()).expect("contiguous frames");
}

/// A frame of about 60 KB (below `maxFrameBytes`) named `evt@<seq>:…`.
fn big_event(seq: u64) -> FeedFrame {
    let mut text = format!("evt@{seq}:");
    text.push_str(&"x".repeat(60_000));
    FeedFrame::new(seq, Bytes::from(text))
}

fn names(texts: Vec<String>) -> Vec<String> {
    texts.into_iter().map(|text| text.split(':').next().unwrap_or_default().to_owned()).collect()
}

async fn settle() {
    for _ in 0..20 {
        yield_now().await;
    }
}

fn subscribe_to(feed: &Arc<MockFeed>, peer: &Peer, name: &str, window: Window, resume_from: Option<ResumeFrom>) -> mixdog_core_api::feed::Attached {
    let source: Arc<dyn FeedSource> = feed.clone();
    subscribe(&source, SubscriptionId::from(name), window, resume_from, &peer.connection.sink).expect("open connection")
}

fn respond(peer: &Peer, attached: mixdog_core_api::feed::Attached, text: &str) {
    peer.connection.sink.send_control_release(Bytes::from(text.to_owned()), attached.release).expect("connection open");
}

#[tokio::test]
async fn lane_waits_for_its_response_then_snapshot_then_live() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, true);
    let feed = new_feed("app", &limits);
    publish(&feed, 1..=3);

    let attached = subscribe_to(&feed, &peer, "a", Window::LastItems(50), None);
    assert_eq!(attached.decision.mode, AttachMode::Snapshot);
    assert_eq!(attached.decision.start_seq, 4);
    publish(&feed, 4..=5);
    settle().await;
    respond(&peer, attached, "resp");
    publish(&feed, 6..=6);

    assert_eq!(peer.take_text(5).await, ["resp", "snapshot@3", "evt@4", "evt@5", "evt@6"]);
}

#[tokio::test]
async fn resume_in_the_ring_replays_behind_the_response() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, true);
    let feed = new_feed("app", &limits);
    publish(&feed, 1..=4);
    let resume = ResumeFrom { position: FeedPosition { epoch: epoch(9), seq: 2 }, window: Window::LastItems(50), positioned: None };

    let attached = subscribe_to(&feed, &peer, "a", Window::LastItems(50), Some(resume));
    assert_eq!(attached.decision.mode, AttachMode::Replay);
    assert_eq!(attached.decision.start_seq, 3);
    publish(&feed, 5..=5);
    respond(&peer, attached, "resp");

    assert_eq!(peer.take_text(4).await, ["resp", "evt@3", "evt@4", "evt@5"]);
}

#[tokio::test]
async fn lanes_share_the_socket_in_queue_order() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let (a, b) = (new_feed("ta", &limits), new_feed("tb", &limits));
    let attached_a = subscribe_to(&a, &peer, "a", Window::Fixed, None);
    let attached_b = subscribe_to(&b, &peer, "b", Window::Fixed, None);
    respond(&peer, attached_a, "ra");
    respond(&peer, attached_b, "rb");
    publish(&a, 1..=3);
    publish(&b, 1..=3);
    settle().await;
    peer.allow(usize::MAX >> 4);

    let texts = peer.take_text(10).await;
    // Queue order: each lane's snapshot (queued at subscribe, gated) right after its response,
    // then every frame in the order it was published, A's before B's.
    let published: Vec<String> = (1..=3).chain(1..=3).map(|seq| format!("evt@{seq}")).collect();
    let mut expected: Vec<String> = ["ra", "snapshot@0", "rb", "snapshot@0"].map(String::from).to_vec();
    expected.extend(published);
    assert_eq!(texts, expected);
}

#[tokio::test]
async fn control_reserve_exhaustion_closes_with_slow_consumer() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    // 64 KiB reserve, a peer that reads nothing: at most one frame is in flight at the socket.
    let frame = Bytes::from(vec![b'c'; 30_000]);
    let refused = (0..8).find(|_| sink.send_control(frame.clone()).is_err());
    assert!(refused.is_some(), "the reserve must run out");
    assert_eq!(sink.close_code(), Some(CloseCode::SlowConsumer));
    assert!(sink.send_control(Bytes::from_static(b"late")).is_err());

    peer.allow(usize::MAX >> 4);
    let wire = peer.until_closed().await;
    assert_eq!(wire.last(), Some(&Wire::Close(CloseCode::SlowConsumer)));
    assert!(wire.iter().filter(|w| matches!(w, Wire::Text(_))).count() <= 1, "queued control frames are dropped, only the one in flight was written");
}

/// One answer larger than the whole control reserve, to a connection that holds nothing of it, is written and the
/// connection stays open: a list or a transcript read of a large profile is one such answer (1,000 thread rows of a
/// real profile are about 900 KiB against the 512 KiB reserve). A second one behind it, unread, still closes.
#[tokio::test]
async fn one_answer_larger_than_the_control_reserve_is_written_and_the_connection_stays_open() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, true);
    let sink = peer.connection.sink.clone();
    let answer = Bytes::from(vec![b'a'; limits.control_reserve_bytes as usize + 1]);
    assert!(sink.send_control(answer.clone()).is_ok(), "an empty reserve admits the answer");
    let wire = peer.take_text(1).await;
    assert!(wire[0].as_bytes() == &answer[..], "the answer is written whole");
    assert_eq!(sink.close_code(), None, "the connection stays open");

    let mut stalled = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = stalled.connection.sink.clone();
    assert!(sink.send_control(answer.clone()).is_ok());
    assert!(sink.send_control(answer).is_err(), "nothing of the first was taken");
    assert_eq!(sink.close_code(), Some(CloseCode::SlowConsumer));
    stalled.allow(usize::MAX >> 4);
    assert_eq!(stalled.until_closed().await.last(), Some(&Wire::Close(CloseCode::SlowConsumer)));
}

/// Two large answers a client asked for at once: the second, made while the first is still on its way to the socket, waits
/// for the reserve and is written behind it; the connection stays open (the desktop's first screen asks for a list page
/// and a transcript read together, 300 KiB and 450 KiB against the 512 KiB reserve).
#[tokio::test]
async fn an_answer_made_while_another_is_on_its_way_waits_for_the_reserve() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    let size = limits.control_reserve_bytes as usize + 1;
    let (first, second) = (Bytes::from(vec![b'a'; size]), Bytes::from(vec![b'b'; size]));
    assert!(sink.send_answer(first.clone()).await.is_ok(), "an empty reserve admits the answer");
    let mut waiting = sink.send_answer(second.clone());
    assert!(futures::poll!(&mut waiting).is_pending(), "the second waits while the first holds the reserve");
    assert_eq!(sink.close_code(), None, "waiting ends no connection");

    peer.allow(usize::MAX >> 4);
    assert!(waiting.await.is_ok(), "the room the first gave back takes the second");
    let wire = peer.take_text(2).await;
    assert!(wire[0].as_bytes() == &first[..] && wire[1].as_bytes() == &second[..], "both are written, in the order they were made");
    assert_eq!(sink.close_code(), None, "the connection stays open");
}

/// An answer that waits for the reserve ends when the connection does.
#[tokio::test]
async fn an_answer_waiting_for_the_reserve_ends_with_the_connection() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    let answer = Bytes::from(vec![b'a'; limits.control_reserve_bytes as usize + 1]);
    assert!(sink.send_answer(answer.clone()).await.is_ok());
    let mut waiting = sink.send_answer(answer.clone());
    assert!(futures::poll!(&mut waiting).is_pending());
    // A frame that may not wait finds the reserve held and closes the connection, as before.
    assert!(sink.send_control(answer).is_err());
    assert!(waiting.await.is_err(), "the waiting answer is told the connection closed");
}

/// A peer that keeps asking and reads nothing: the answers waiting for the reserve hold at most the queue's bytes, and the
/// one past them closes the connection, whatever the peer still sends.
#[tokio::test]
async fn answers_waiting_past_the_queue_bytes_close_with_slow_consumer() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    let answer = Bytes::from(vec![b'a'; limits.control_reserve_bytes as usize]);
    assert!(sink.send_answer(answer.clone()).await.is_ok(), "the first holds the reserve");
    let mut waiting = Vec::new();
    let refused = loop {
        let mut next = sink.send_answer(answer.clone());
        match futures::poll!(&mut next) {
            std::task::Poll::Pending => waiting.push(next),
            std::task::Poll::Ready(outcome) => break outcome,
        }
        assert!(waiting.len() as u64 * limits.control_reserve_bytes <= limits.queue_bytes, "the waiting answers are bounded by the queue's bytes");
    };
    assert!(refused.is_err());
    assert_eq!(sink.close_code(), Some(CloseCode::SlowConsumer));
    for answer in waiting {
        assert!(answer.await.is_err(), "every waiting answer ends with the connection");
    }
}

#[tokio::test]
async fn slow_consumer_lags_only_its_own_lanes_and_recovers_one_snapshot_each() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut slow = connect(&hub, ConnectionOrigin::Loopback, false);
    let mut fast = connect(&hub, ConnectionOrigin::Loopback, true);
    let (a, b) = (new_feed("ta", &limits), new_feed("tb", &limits));

    let slow_a = subscribe_to(&a, &slow, "a", Window::Fixed, None);
    let slow_b = subscribe_to(&b, &slow, "b", Window::Fixed, None);
    let fast_a = subscribe_to(&a, &fast, "fa", Window::Fixed, None);
    respond(&slow, slow_a, "slow-ra");
    respond(&slow, slow_b, "slow-rb");
    respond(&fast, fast_a, "fast-ra");
    settle().await;

    // 100 frames of ~60 KB, ~6 MB per feed, against a 512 KiB event budget per connection.
    for seq in 1..=100 {
        a.publish(&[big_event(seq)], view()).unwrap();
        b.publish(&[big_event(seq)], view()).unwrap();
        settle().await;
    }

    // The stalled connection holds nothing: both of its lanes lagged and released everything.
    let event_budget = limits.event_budget_bytes as usize;
    assert_eq!(slow.connection.sink.event_budget_free(), event_budget);
    // The healthy connection saw every frame, in order.
    let texts = names(fast.take_text(102).await);
    let expected: Vec<String> = ["fast-ra".to_owned(), "snapshot@0".to_owned()].into_iter().chain((1..=100).map(|seq| format!("evt@{seq}"))).collect();
    assert_eq!(texts, expected);

    // The stalled peer reads again: responses, then one snapshot per lagged lane, then live.
    slow.allow(usize::MAX >> 4);
    let texts = names(slow.take_text(4).await);
    assert_eq!(texts, ["slow-ra", "slow-rb", "snapshot@100", "snapshot@100"]);
    a.publish(&[event(101)], view()).unwrap();
    b.publish(&[event(101)], view()).unwrap();
    assert_eq!(slow.take_text(2).await, ["evt@101", "evt@101"]);
    assert_eq!(slow.connection.sink.event_budget_free(), event_budget);
    assert!(!slow.connection.sink.is_closed());
}

#[tokio::test]
async fn a_burst_on_one_feed_never_lags_a_lane_that_keeps_up() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    // The peer reads nothing during the burst, so the burst's backlog stays queued.
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let (a, b) = (new_feed("ta", &limits), new_feed("tb", &limits));
    let attached_a = subscribe_to(&a, &peer, "a", Window::Fixed, None);
    let attached_b = subscribe_to(&b, &peer, "b", Window::Fixed, None);
    respond(&peer, attached_a, "ra");
    respond(&peer, attached_b, "rb");
    settle().await;

    // 40 frames of ~60 KB on A (2.4 MB against a 512 KiB budget) while B publishes steadily.
    let mut b_seq = 0;
    for seq in 1..=40 {
        a.publish(&[big_event(seq)], view()).unwrap();
        if seq % 8 == 0 {
            b_seq += 1;
            b.publish(&[event(b_seq)], view()).unwrap();
        }
    }
    assert_eq!(b_seq, 5);
    peer.allow(usize::MAX >> 4);

    let wire = names(peer.take_text(2 + 1 + 5 + 1).await);
    // A's queued snapshot@0 went with its lag.
    // B: its snapshot and every frame, in order, never a recovery snapshot.
    // A: lagged by its own backlog and recovered with exactly one snapshot at the head.
    let b_frames: Vec<_> = wire.iter().filter(|t| t.starts_with("evt@") && t.len() < 7).collect();
    assert_eq!(b_frames, ["evt@1", "evt@2", "evt@3", "evt@4", "evt@5"]);
    assert_eq!(wire.iter().filter(|t| *t == "snapshot@40").count(), 1);
    assert_eq!(wire.iter().filter(|t| *t == "snapshot@5").count(), 0);
}

/// What the peer has been sent so far, once the writer has run dry.
async fn drain(peer: &mut Peer) -> Vec<String> {
    for _ in 0..10 {
        settle().await;
    }
    let mut texts = Vec::new();
    while let Ok(wire) = peer.wire.try_recv() {
        if let Wire::Text(text) = wire {
            texts.push(text);
        }
    }
    texts
}

fn small_events<'a>(texts: &'a [String], marker: &str) -> Vec<&'a str> {
    texts.iter().map(String::as_str).filter(|t| t.len() < 12 && (t.starts_with("evt@") || *t == marker)).collect()
}

#[tokio::test]
async fn a_lane_opened_mid_burst_is_never_lagged_by_the_burst() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let (a, b) = (new_feed("ta", &limits), new_feed("tb", &limits));
    let attached_a = subscribe_to(&a, &peer, "a", Window::Fixed, None);
    respond(&peer, attached_a, "ra");
    settle().await;

    // A alone fills the budget (8 x ~60 KB of 512 KiB), nobody is reading.
    for seq in 1..=8 {
        a.publish(&[big_event(seq)], view()).unwrap();
    }
    assert!(peer.connection.sink.event_budget_free() < 60_006);

    // B opens mid-burst: A is over its new half and lags, B gets all of its room.
    let attached_b = subscribe_to(&b, &peer, "b", Window::Fixed, None);
    respond(&peer, attached_b, "rb");
    for seq in 1..=5 {
        b.publish(&[event(seq)], view()).unwrap();
    }
    settle().await;
    peer.allow(usize::MAX >> 4);

    let texts = drain(&mut peer).await;
    // B: its snapshot, then every frame in order, and never a recovery snapshot.
    assert_eq!(small_events(&texts, "snapshot@0"), ["snapshot@0", "evt@1", "evt@2", "evt@3", "evt@4", "evt@5"]);
    assert_eq!(texts.iter().filter(|t| *t == "snapshot@5").count(), 0);
    // A: the lagged backlog was dropped and replaced by one snapshot.
    assert_eq!(texts.iter().filter(|t| *t == "snapshot@8").count(), 1);
    assert!(texts.iter().all(|t| t.len() < 1000), "no burst frame was written");
    assert_eq!(peer.connection.sink.event_budget_free(), limits.event_budget_bytes as usize);
}

#[tokio::test]
async fn closing_a_lane_mid_burst_widens_the_others_shares() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let (a, b, c) = (new_feed("ta", &limits), new_feed("tb", &limits), new_feed("tc", &limits));
    let attached_a = subscribe_to(&a, &peer, "a", Window::Fixed, None);
    let attached_b = subscribe_to(&b, &peer, "b", Window::Fixed, None);
    let _attached_c = subscribe_to(&c, &peer, "c", Window::Fixed, None);
    respond(&peer, attached_a, "ra");
    respond(&peer, attached_b, "rb");
    settle().await;

    // Three lanes share 512 KiB: ~170 KiB each, so two ~60 KB frames per lane fit.
    for seq in 1..=2 {
        a.publish(&[big_event(seq)], view()).unwrap();
        b.publish(&[big_event(seq)], view()).unwrap();
    }
    let source: Arc<dyn FeedSource> = c.clone();
    source.detach(SubscriptionId::from("c"));
    // Two lanes share it now: ~256 KiB each, so four frames per lane fit without lag.
    for seq in 3..=4 {
        a.publish(&[big_event(seq)], view()).unwrap();
        b.publish(&[big_event(seq)], view()).unwrap();
    }
    settle().await;
    peer.allow(usize::MAX >> 4);

    let texts = drain(&mut peer).await;
    let frames: Vec<_> = names(texts.clone()).into_iter().filter(|t| t.starts_with("evt@")).collect();
    assert_eq!(frames.len(), 8);
    for lane in 0..2 {
        let seqs: Vec<_> = frames.iter().skip(lane).step_by(2).collect();
        assert_eq!(seqs, ["evt@1", "evt@2", "evt@3", "evt@4"]);
    }
    assert!(!texts.iter().any(|t| t == "snapshot@4"), "neither lane needed a recovery snapshot");
    assert_eq!(peer.connection.sink.event_budget_free(), limits.event_budget_bytes as usize);
}

#[tokio::test]
async fn a_blocked_control_write_keeps_its_bytes_charged_to_the_reserve() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    // 64 KiB reserve, a peer that reads nothing: the first frame is in flight at the socket.
    let frame = Bytes::from(vec![b'c'; 30_000]);
    sink.send_control(frame.clone()).unwrap();
    settle().await;
    sink.send_control(frame.clone()).unwrap();
    // The refill must not make room for a third: 90,000 > 65,536 bytes of reserve.
    assert!(sink.send_control(frame).is_err());
    assert_eq!(sink.close_code(), Some(CloseCode::SlowConsumer));
}
struct NoRecovery;

impl LaneRecovery for NoRecovery {
    fn recover(&self, _: SubscriptionId, _: Reservation) {}
}

#[tokio::test]
async fn reservations_held_by_producers_cannot_outlive_a_revocation() {
    install_rt();
    let limits = small_limits();
    let budget = limits.event_budget_bytes as usize;
    let hub = ConnectionHub::new(limits).unwrap();
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();

    // A alone holds eight unqueued 60,000-byte reservations: nothing pushed, nothing written.
    let (lane_a, _) = sink.open_lane(SubscriptionId::from("a"), Arc::new(NoRecovery)).unwrap();
    let mut held: Vec<Reservation> = (0..8).map(|_| lane_a.try_reserve(60_000).unwrap()).collect();
    assert_eq!(sink.event_budget_free(), budget - 480_000);

    // B opens: A is above its new half, so it is revoked, reservations in hand included.
    let (lane_b, _) = sink.open_lane(SubscriptionId::from("b"), Arc::new(NoRecovery)).unwrap();
    assert!(lane_a.is_lagged());
    assert_eq!(sink.event_budget_free(), budget, "A's hold was not charged on");

    // B reserves its whole share at once; nothing of A's is in the way.
    let share = budget / 2;
    let mut b_held = Vec::new();
    while let Ok(reservation) = lane_b.try_reserve(60_000) {
        b_held.push(reservation);
        assert!(budget - sink.event_budget_free() <= budget, "charged within the budget");
    }
    assert!(b_held.len() >= share / 60_000, "B gets at least its guaranteed share");
    let charged = budget - sink.event_budget_free();
    assert_eq!(charged, b_held.len() * 60_000);

    // A's late push and the drop of its revoked reservations change nothing.
    lane_a.push(held.pop().unwrap(), Bytes::from_static(b"late"));
    drop(held);
    assert_eq!(budget - sink.event_budget_free(), charged);
    drop(b_held);
    assert_eq!(sink.event_budget_free(), budget);
}
#[tokio::test]
async fn a_within_share_frame_is_never_lagged_while_another_frame_is_in_flight() {
    install_rt();
    let limits = small_limits();
    let budget = limits.event_budget_bytes as usize;
    let hub = ConnectionHub::new(limits).unwrap();
    let mut peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    let (lane_a, release_a) = sink.open_lane(SubscriptionId::from("a"), Arc::new(NoRecovery)).unwrap();
    let (lane_b, release_b) = sink.open_lane(SubscriptionId::from("b"), Arc::new(NoRecovery)).unwrap();
    sink.send_control_release(Bytes::from_static(b"ra"), release_a).unwrap();
    sink.send_control_release(Bytes::from_static(b"rb"), release_b).unwrap();
    peer.allow(2);
    assert_eq!(peer.take_text(2).await, ["ra", "rb"]);

    // A frame of A is in flight at the stalled socket; A also holds its whole share.
    let in_flight = 16_000;
    let reservation = lane_a.try_reserve(in_flight).unwrap();
    lane_a.push(reservation, Bytes::from(vec![b'a'; in_flight]));
    settle().await;
    let share = budget / 2;
    let a_held = lane_a.try_reserve(share).unwrap();
    assert!(!lane_a.is_lagged());

    // B takes its whole share in four frames. The charge passes the strict total by the
    // in-flight frame, which is the allowance a within-share request is owed.
    for _ in 0..4 {
        let reservation = lane_b.try_reserve(share / 4).unwrap();
        lane_b.push(reservation, Bytes::from(vec![b'b'; share / 4]));
        assert!(!lane_b.is_lagged(), "a within-share frame must not lag its lane");
    }
    assert!(!lane_a.is_lagged());
    drop(a_held);
    peer.allow(usize::MAX >> 4);
    let texts = drain(&mut peer).await;
    assert_eq!(texts.iter().filter(|t| t.starts_with('b')).count(), 4);
    assert_eq!(sink.event_budget_free(), budget);
}

/// A thread feed's text append at `seq`, as the feed encodes it.
fn append(seq: u64, text: &str) -> FeedFrame {
    let frame = serde_json::json!({
        "method": "item/agentMessage/delta",
        "params": { "threadId": "t", "turnId": "u", "itemId": "answer", "delta": text },
        "feed": { "id": "thread:t", "epoch": epoch(9), "seq": seq },
    });
    FeedFrame::new(seq, Bytes::from(frame.to_string()))
}

fn parsed(text: &str) -> serde_json::Value {
    serde_json::from_str(text).expect("a JSON frame")
}

/// A client resuming from a position inside a range another client got coalesced is replayed every frame after it, and its own
/// appends are coalesced from there.
#[tokio::test(start_paused = true)]
async fn a_resume_inside_a_coalesced_range_replays_from_the_next_position() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let feed = new_feed("thread:t", &limits);
    feed.publish(&(1..=5).map(|seq| append(seq, &seq.to_string())).collect::<Vec<_>>(), view()).expect("contiguous frames");
    let mut phone = connect(&hub, ConnectionOrigin::Loopback, true);
    phone.connection.sink.coalesce_appends();
    let resume = ResumeFrom { position: FeedPosition { epoch: epoch(9), seq: 3 }, window: Window::LastItems(50), positioned: None };
    let attached = subscribe_to(&feed, &phone, "p", Window::LastItems(50), Some(resume));
    assert_eq!(attached.decision.mode, AttachMode::Replay);
    respond(&phone, attached, "resp");
    assert_eq!(phone.take_text(1).await, ["resp"]);
    let first = parsed(&phone.take_text(1).await[0]);
    assert_eq!(first["feed"]["seq"], 4, "the replay starts right after the resumed position");
    let next = parsed(&phone.take_text(1).await[0]);
    assert_eq!((next["feed"]["seq"].clone(), next["params"]["delta"].clone()), (serde_json::json!(5), serde_json::json!("5")));
    assert!(next["feed"].get("from").is_none(), "one held append leaves as it came");
}
/// A frame of the app feed (or a thread's), as it is encoded: `method`, `params`, the feed stamp.
fn frame_of(method: &str, params: serde_json::Value, seq: u64) -> FeedFrame {
    let frame = serde_json::json!({ "method": method, "params": params, "feed": { "id": "app", "epoch": epoch(9), "seq": seq } });
    FeedFrame::new(seq, Bytes::from(frame.to_string()))
}

/// A section update: the whole value of `(section, key)`, `revision` strictly increasing.
fn section_frame(method: &str, section: &str, key: Option<&str>, value: serde_json::Value, seq: u64) -> FeedFrame {
    frame_of(method, serde_json::json!({ "section": section, "key": key, "revision": seq, "value": value }), seq)
}

/// What the connection holds of its event budget once `count` frames were published to a peer that reads nothing (the first
/// frame at the socket is the response, so every frame published waits in the lane), and what each frame is.
async fn held_after(count: u64, make: &dyn Fn(u64) -> FeedFrame) -> usize {
    install_rt();
    let limits = mixdog_app_protocol::limits::Limits::default();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let feed = new_feed("app", &limits);
    let attached = subscribe_to(&feed, &peer, "w", Window::Fixed, None);
    respond(&peer, attached, "resp");
    settle().await;
    for seq in 1..=count {
        feed.publish(&[make(seq)], view()).expect("contiguous frames");
        settle().await;
    }
    assert!(!peer.connection.sink.is_closed(), "the lane lags, the connection stays open");
    limits.event_budget_bytes as usize - peer.connection.sink.event_budget_free()
}

/// The queue's growth by kind of event, measured with the real writer and a peer that reads nothing, as the desktop window does
/// while its process is busy: every frame is queued whole, as it is for the desktop window. Run with
/// `--nocapture` for the table (kind, frame bytes, frames, bytes held).
#[tokio::test]
async fn bytes_queued_for_a_peer_that_reads_nothing_by_kind_of_event() {
    let pad = |n: usize| "x".repeat(n);
    let pool = |seq: u64| {
        // 85 agent sessions, as the affected profile has; a row of about 700 bytes.
        let rows: Vec<_> = (0..85).map(|i| serde_json::json!({ "id": format!("agent-{i}"), "state": "running", "pad": pad(640) })).collect();
        section_frame("agent/pool/updated", "agentPool", None, serde_json::json!(rows), seq)
    };
    let summary = |seq: u64| section_frame("thread/summary/updated", "threadSummary", Some("t1"), serde_json::json!({ "id": "t1", "pad": pad(900) }), seq);
    let delta =
        |seq: u64| frame_of("item/agentMessage/delta", serde_json::json!({ "threadId": "t", "turnId": "u", "itemId": "answer", "delta": "word " }), seq);
    // The recorded Rust-core turn (`packages/protocol-client/test/live-turn-items.json`): a context update is 812 bytes at most,
    // a token-usage update 23 KiB, its `usage.sendTools` the tool list the model call carried.
    let context = |seq: u64| frame_of("thread/context/updated", serde_json::json!({ "threadId": "t", "value": { "pad": pad(700) } }), seq);
    let usage = |seq: u64| frame_of("thread/tokenUsage/updated", serde_json::json!({ "threadId": "t", "usage": { "sendTools": pad(22_496) } }), seq);
    let kinds: Vec<(&str, &dyn Fn(u64) -> FeedFrame)> = vec![
        ("agent/pool/updated (85 rows)", &pool as &dyn Fn(u64) -> FeedFrame),
        ("thread/summary/updated (one row)", &summary as &dyn Fn(u64) -> FeedFrame),
        ("item/agentMessage/delta", &delta as &dyn Fn(u64) -> FeedFrame),
        ("thread/context/updated", &context as &dyn Fn(u64) -> FeedFrame),
        ("thread/tokenUsage/updated", &usage as &dyn Fn(u64) -> FeedFrame),
    ];
    let count = 40;
    for (kind, make) in kinds {
        let one = make(1).bytes.len();
        let held = held_after(count, make).await;
        eprintln!("queued {kind}: frame {one} B x {count}: {held} B held");
        assert!(held >= one * count as usize, "{kind}: every frame is queued whole");
    }
}
/// What closes a connection as a slow consumer is written to the daemon log (the hub's line sink): the cause, the frame that
/// found no room and what each queue held by kind of frame.
#[tokio::test]
async fn a_slow_consumer_close_writes_what_was_queued_to_the_daemon_log() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let lines = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let sink_lines = Arc::clone(&lines);
    assert!(hub.set_log(Arc::new(move |line: &str| sink_lines.lock().unwrap().push(line.to_owned()))).is_ok());
    let peer = connect(&hub, ConnectionOrigin::Loopback, false);
    let sink = peer.connection.sink.clone();
    let frame = Bytes::from(serde_json::json!({ "method": "agent/pool/updated", "params": { "pad": "c".repeat(30_000) } }).to_string());
    assert!((0..8).any(|_| sink.send_control(frame.clone()).is_err()), "the reserve must run out");
    let lines = lines.lock().unwrap();
    assert_eq!(lines.len(), 1, "one line per close: {lines:?}");
    for part in ["connection slowConsumer", "cause=controlReserve", "frame_kind=agent/pool/updated", "kinds=[agent/pool/updated x"] {
        assert!(lines[0].contains(part), "{part} in {}", lines[0]);
    }
}

/// Two clients on one stream: the one that announced `feedRanges` gets the first append at once and the window's appends as one
/// frame standing for their positions (`feed.from`); the other gets every frame as before.
#[tokio::test(start_paused = true)]
async fn only_a_feed_ranges_client_gets_a_window_of_appends_as_one_ranged_frame() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Loopback, true);
    let mut older = connect(&hub, ConnectionOrigin::Loopback, true);
    phone.connection.sink.coalesce_appends();
    let feed = new_feed("thread:t", &limits);
    let attached = subscribe_to(&feed, &phone, "p", Window::Fixed, None);
    respond(&phone, attached, "resp");
    let attached = subscribe_to(&feed, &older, "o", Window::Fixed, None);
    respond(&older, attached, "resp");
    assert_eq!(phone.take_text(2).await[0], "resp");
    assert_eq!(older.take_text(2).await[0], "resp");

    let texts = ["응", "답 ", "하", "나"];
    for (at, text) in texts.iter().enumerate() {
        feed.publish(&[append(at as u64 + 1, text)], view()).expect("contiguous frames");
        settle().await;
        tokio::time::advance(std::time::Duration::from_millis(4)).await;
    }

    let first = parsed(&phone.take_text(1).await[0]);
    assert_eq!(
        (first["feed"]["seq"].clone(), first["params"]["delta"].clone()),
        (serde_json::json!(1), serde_json::json!("응")),
        "the first append goes at once"
    );
    let window = parsed(&phone.take_text(1).await[0]);
    assert_eq!(window["params"]["delta"], "답 하나", "the window's appends joined");
    assert_eq!((window["feed"]["from"].clone(), window["feed"]["seq"].clone()), (serde_json::json!(2), serde_json::json!(4)));

    let every: Vec<serde_json::Value> = older.take_text(4).await.iter().map(|text| parsed(text)).collect();
    assert_eq!(every.iter().map(|frame| frame["feed"]["seq"].as_u64().unwrap()).collect::<Vec<_>>(), [1, 2, 3, 4]);
    assert!(every.iter().all(|frame| frame["feed"].get("from").is_none()), "a client without `feedRanges` never sees a range");
}

/// A thread's `thread/frame` mark at `seq`, as the core publishes it behind each text.
fn mark(seq: u64) -> FeedFrame {
    let frame = serde_json::json!({
        "method": "thread/frame",
        "params": { "threadId": "t", "structureChanged": false },
        "feed": { "id": "thread:t", "epoch": epoch(9), "seq": seq },
    });
    FeedFrame::new(seq, Bytes::from(frame.to_string()))
}

/// The positions of each frame, `from..=seq` as one item, and what it is.
fn told(texts: Vec<String>) -> Vec<String> {
    texts
        .iter()
        .map(|text| {
            let frame = parsed(text);
            let what = frame["params"]["delta"].as_str().or(frame["method"].as_str()).unwrap_or("response");
            let from = frame["feed"]["from"].as_u64().map_or(String::new(), |from| format!("{from}-"));
            format!("{from}{} {what}", frame["feed"]["seq"])
        })
        .collect()
}

/// A reply as the core streams it (a text and its mark every 30 ms) to a phone and to a desktop window: the phone is written the first
/// text and its mark at once, then one text and one mark a window; the desktop every frame. An approval and the reply's end leave the
/// phone's writer the moment they come, behind the text held.
#[tokio::test(start_paused = true)]
async fn a_reply_reaches_a_phone_as_one_text_and_one_mark_a_window_and_nothing_else_waits() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let mut desktop = connect(&hub, ConnectionOrigin::Loopback, true);
    phone.connection.sink.coalesce_appends();
    let feed = new_feed("thread:t", &limits);
    for (peer, name) in [(&phone, "p"), (&desktop, "d")] {
        let start = ResumeFrom { position: FeedPosition { epoch: epoch(9), seq: 0 }, window: Window::LastItems(50), positioned: None };
        let attached = subscribe_to(&feed, peer, name, Window::LastItems(50), Some(start));
        respond(peer, attached, "{}");
    }
    phone.take_text(1).await;
    desktop.take_text(1).await;

    let start = tokio::time::Instant::now();
    for n in 0..5u64 {
        feed.publish(&[append(2 * n + 1, &n.to_string()), mark(2 * n + 2)], view()).expect("contiguous frames");
        if n == 0 {
            assert_eq!(told(phone.take_text(2).await), ["1 0", "2 thread/frame"]);
            assert_eq!(start.elapsed(), Duration::ZERO, "the first text is never held");
        }
        settle().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(told(phone.take_text(2).await), ["3-5 12", "6 thread/frame"]);

    // Two texts are held when an approval comes, and one when the reply ends.
    phone.connection.sink.send_control(Bytes::from_static(br#"{"id":7,"method":"approval/request","params":{}}"#)).unwrap();
    let asked = tokio::time::Instant::now();
    assert_eq!(told(phone.take_text(3).await), ["7-9 34", "10 thread/frame", "null approval/request"]);
    feed.publish(&[append(11, "5"), mark(12), frame_of("item/completed", serde_json::json!({}), 13)], view()).expect("contiguous frames");
    assert_eq!(told(phone.take_text(3).await), ["11 5", "12 thread/frame", "13 item/completed"]);
    assert_eq!(asked.elapsed(), Duration::ZERO, "neither waits for the window");
    assert_eq!(told(desktop.take_text(13).await).len(), 13, "the desktop window is written every frame");
}

/// Recovers its lane by one snapshot, as a feed does, and counts them.
#[derive(Default)]
struct Snapshots {
    lane: OnceLock<Arc<dyn Lane>>,
    taken: AtomicUsize,
}

impl LaneRecovery for Snapshots {
    fn recover(&self, _: SubscriptionId, reservation: Reservation) {
        self.taken.fetch_add(1, Ordering::SeqCst);
        self.lane.get().expect("a lane").push_slot(reservation).fill(said("the state now"));
    }
}

/// A frame that says `text`, 10 bytes longer than it.
fn said(text: &str) -> Bytes {
    Bytes::from(serde_json::json!({ "say": text }).to_string())
}

fn push(lane: &dyn Lane, text: &str) {
    if !lane.is_lagged() {
        let frame = said(text);
        lane.push(lane.try_reserve(frame.len()).expect("room"), frame);
    }
}

/// Everything the peer was told by now.
async fn so_far(peer: &mut Peer) -> Vec<String> {
    settle().await;
    let mut texts = Vec::new();
    while let Ok(Wire::Text(text)) = peer.wire.try_recv() {
        texts.push(parsed(&text)["say"].as_str().expect("a frame of `said`").to_owned());
    }
    texts
}

/// A lane of the peer whose response was queued, recovered by [`Snapshots`].
fn recovering_lane(peer: &Peer, name: &str) -> (Arc<dyn Lane>, Arc<Snapshots>) {
    let recovery = Arc::new(Snapshots::default());
    let (lane, release) = peer.connection.sink.open_lane(SubscriptionId::from(name), recovery.clone()).expect("open");
    assert!(recovery.lane.set(lane.clone()).is_ok());
    peer.connection.sink.send_control_release(said(name), release).expect("open");
    (lane, recovery)
}

/// While a phone is away its thread waits in the writer, and answers, approvals and the feeds that are never dropped are written on.
/// Back after a short interruption it is written every frame it missed, in order; once it missed more bytes than the thread's
/// snapshot, the writer holds none of them and it is written one snapshot, taken only then, and what follows it.
#[tokio::test]
async fn a_phone_that_returns_is_written_what_it_missed_or_one_snapshot_whichever_is_less() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let sink = phone.connection.sink.clone();
    let (thread, recovery) = recovering_lane(&phone, "thread");
    let (app, app_release) = sink.open_ordered_lane(SubscriptionId::from("app"), Arc::new(NoRecovery)).unwrap();
    // A scoped feed's lane: no snapshot size is told of it.
    let (login, login_release) = sink.open_lane(SubscriptionId::from("login"), Arc::new(NoRecovery)).unwrap();
    for (release, name) in [(app_release, "app"), (login_release, "login")] {
        sink.send_control_release(said(name), release).unwrap();
    }
    assert!(thread.prefers_snapshot());
    // Room for two missed frames of 18 bytes.
    thread.snapshot_is(40);
    app.snapshot_is(1);
    assert_eq!(so_far(&mut phone).await, ["thread", "app", "login"]);

    sink.set_away(true);
    for text in ["missed 1", "missed 2"] {
        push(thread.as_ref(), text);
    }
    push(app.as_ref(), "turn ended");
    push(login.as_ref(), "signed in");
    sink.send_control(said("approval")).unwrap();
    assert_eq!(so_far(&mut phone).await, ["turn ended", "signed in", "approval"], "only the thread waits");
    assert_eq!(sink.waiting_bytes(), 36, "and what waits is told");
    sink.set_away(false);
    assert_eq!(so_far(&mut phone).await, ["missed 1", "missed 2"], "a short interruption drops nothing");
    assert_eq!((recovery.taken.load(Ordering::SeqCst), sink.waiting_bytes()), (0, 0));

    sink.set_away(true);
    for n in 1..=50 {
        push(thread.as_ref(), &format!("missed {n}"));
    }
    push(app.as_ref(), "unread 1");
    assert_eq!(so_far(&mut phone).await, ["unread 1"]);
    assert!(thread.is_lagged());
    assert_eq!(recovery.taken.load(Ordering::SeqCst), 0, "no snapshot is made for a phone that is not there");
    assert_eq!((sink.waiting_bytes(), sink.event_budget_free()), (0, limits.event_budget_bytes as usize), "nothing missed is held on");
    sink.set_away(false);
    assert_eq!(so_far(&mut phone).await, ["the state now"]);
    push(thread.as_ref(), "after");
    assert_eq!(so_far(&mut phone).await, ["after"]);
    assert_eq!(recovery.taken.load(Ordering::SeqCst), 1);
}

/// What the phone had not taken of a thread when it left waits for its return while that is no more bytes than the thread's snapshot;
/// a lane that held more lags the moment the phone leaves, though nothing follows on it.
#[tokio::test]
async fn a_thread_far_behind_when_its_phone_leaves_holds_nothing_from_then_on() {
    for (unread, waiting, returned) in [(3, 36, ["missed 1", "missed 2", "missed 3"].as_slice()), (4, 0, ["missed 1", "the state now"].as_slice())] {
        install_rt();
        let hub = ConnectionHub::new(small_limits()).unwrap();
        let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, false);
        let sink = phone.connection.sink.clone();
        let (thread, _recovery) = recovering_lane(&phone, "thread");
        thread.snapshot_is(40);
        phone.allow(1);
        assert_eq!(so_far(&mut phone).await, ["thread"]);
        for n in 1..=unread {
            // The first is at the socket, which takes nothing; the others are the lane's.
            push(thread.as_ref(), &format!("missed {n}"));
            settle().await;
        }
        assert!(!thread.is_lagged() && sink.waiting_bytes() == 0, "a phone on its leg is only slow");
        sink.set_away(true);
        assert_eq!((thread.is_lagged(), sink.waiting_bytes()), (waiting == 0, waiting), "{unread} unread");
        sink.set_away(false);
        phone.allow(8);
        assert_eq!(so_far(&mut phone).await, returned);
    }
}

/// A phone that leaves with a thread's recovery snapshot still queued takes the snapshot at its return; meanwhile that lane does not
/// keep the connection's one recovery turn from a lane that is written on.
#[tokio::test]
async fn a_recovery_that_waits_for_the_phones_return_holds_up_no_other_lanes() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, false);
    let sink = phone.connection.sink.clone();
    let (thread, thread_recovery) = recovering_lane(&phone, "thread");
    let (login, login_recovery) = recovering_lane(&phone, "login");
    thread.snapshot_is(said("the state now").len());
    phone.allow(2);
    assert_eq!(so_far(&mut phone).await, ["thread", "login"]);

    sink.send_control(said("answer")).unwrap();
    thread.lag();
    settle().await;
    assert_eq!(thread_recovery.taken.load(Ordering::SeqCst), 1, "its snapshot is queued behind the answer, which the socket does not take");
    sink.set_away(true);
    login.lag();
    phone.allow(8);
    assert_eq!(so_far(&mut phone).await, ["answer", "the state now"], "the login's");
    assert_eq!((login_recovery.taken.load(Ordering::SeqCst), login.is_lagged()), (1, false));
    assert_eq!(sink.waiting_bytes(), said("the state now").len());
    sink.set_away(false);
    assert_eq!(so_far(&mut phone).await, ["the state now"], "the thread's, taken once");
    assert_eq!(thread_recovery.taken.load(Ordering::SeqCst), 1);
}

/// One frame of the app feed, as `SectionFeedState` writes them.
fn app_frame(seq: u64, method: &str, params: serde_json::Value) -> Bytes {
    Bytes::from(serde_json::json!({ "method": method, "params": params, "feed": { "id": "app", "epoch": "e", "seq": seq } }).to_string())
}

/// The app feed as a busy PC publishes it, from `*seq` on: each step is `row <thread> <turn>` (the conversation's list row), `usage <n>`
/// (a section's value), `pool <n>` (a section's value with its patch form) or `gone <thread>` (an event).
fn tell_app(lane: &dyn Lane, seq: &mut u64, steps: &[&str]) {
    for step in steps {
        *seq += 1;
        let at = *seq;
        let words: Vec<&str> = step.split(' ').collect();
        let frame = match words[..] {
            ["row", thread, turn] => {
                FeedFrame::new(at, app_frame(at, "thread/summary/updated", serde_json::json!({ "thread": { "id": thread, "preview": turn } })))
            }
            ["gone", thread] => FeedFrame::new(at, app_frame(at, "thread/unlisted", serde_json::json!({ "threadId": thread }))),
            ["usage", n] => {
                FeedFrame::new(at, app_frame(at, "usage/updated", serde_json::json!({ "section": "usage", "key": "stats", "revision": at, "value": n })))
            }
            ["pool", n] => {
                let agents =
                    serde_json::json!({ "section": "agentPool", "key": null, "revision": at, "value": [n, "every other agent of the pool, told again"] });
                let patch = serde_json::json!({ "section": "agentPool", "key": null, "revision": at, "patch": { "base": at - 1, "set": n } });
                FeedFrame::patched(at, app_frame(at, "agent/pool/updated", agents), Some(app_frame(at, "agent/pool/updated", patch)))
            }
            _ => unreachable!("{step}"),
        };
        let frame = frame.for_lane(lane, None).clone();
        lane.push(lane.try_reserve(frame.len()).expect("room"), frame);
    }
}

/// What the peer was written by now, in the words of [`tell_app`] with the positions each frame stands for, and answers as they are.
async fn app_so_far(peer: &mut Peer) -> Vec<String> {
    settle().await;
    let mut told = Vec::new();
    while let Ok(Wire::Text(text)) = peer.wire.try_recv() {
        let frame = parsed(&text);
        if let Some(say) = frame["say"].as_str() {
            told.push(say.to_owned());
            continue;
        }
        let (params, feed) = (&frame["params"], &frame["feed"]);
        let what = match frame["method"].as_str().expect("a notification") {
            "thread/summary/updated" => format!("row {} {}", params["thread"]["id"].as_str().unwrap(), params["thread"]["preview"].as_str().unwrap()),
            "thread/unlisted" => format!("gone {}", params["threadId"].as_str().unwrap()),
            "usage/updated" => format!("usage {}", params["value"].as_str().unwrap()),
            _ if params["patch"].is_object() => format!("pool patch {}", params["patch"]["set"].as_str().unwrap()),
            _ => format!("pool {}", params["value"][0].as_str().unwrap()),
        };
        let seq = feed["seq"].as_u64().unwrap();
        told.push(format!("{}..{seq} {what}", feed["from"].as_u64().unwrap_or(seq)));
    }
    told
}

/// A phone's app feed lane, its response written.
async fn app_lane(phone: &mut Peer) -> Arc<dyn Lane> {
    let (app, release) = phone.connection.sink.open_ordered_lane(SubscriptionId::from("app"), Arc::new(NoRecovery)).unwrap();
    phone.connection.sink.send_control_release(said("app"), release).unwrap();
    assert_eq!(so_far(phone).await, ["app"]);
    app
}

/// A phone that comes back is told every conversation's row and every section once, as they are now, and every event; what it is
/// written stands for every position it missed, in order. While it is there each frame is written as it comes.
#[tokio::test]
async fn a_phone_that_returns_is_told_the_last_of_each_row_and_section() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let sink = phone.connection.sink.clone();
    sink.coalesce_appends();
    sink.patch_sections();
    let app = app_lane(&mut phone).await;
    let mut seq = 0;
    tell_app(app.as_ref(), &mut seq, &["row a 1", "row a 2", "pool 1"]);
    assert_eq!(app_so_far(&mut phone).await, ["1..1 row a 1", "2..2 row a 2", "3..3 pool patch 1"]);

    sink.set_away(true);
    tell_app(app.as_ref(), &mut seq, &["row a 3", "row b 1", "pool 2", "row a 4", "gone b", "usage 1", "pool 3", "usage 2", "row a 5"]);
    assert_eq!(app_so_far(&mut phone).await, Vec::<String>::new(), "nothing is written for a phone that is not there");
    let held = sink.waiting_bytes();
    tell_app(app.as_ref(), &mut seq, &["row a 6", "pool 4", "usage 3"]);
    assert_eq!(sink.waiting_bytes(), held, "what waits grows with what changed, not with how often");
    sink.set_away(false);
    assert_eq!(app_so_far(&mut phone).await, ["4..5 row b 1", "6..8 gone b", "9..13 row a 6", "14..14 pool 4", "15..15 usage 3"]);
    assert_eq!((sink.waiting_bytes(), sink.is_closed()), (0, false));

    tell_app(app.as_ref(), &mut seq, &["pool 5", "row a 7", "row a 8"]);
    assert_eq!(app_so_far(&mut phone).await, ["16..16 pool patch 5", "17..17 row a 7", "18..18 row a 8"]);
}

/// An answer queued while the phone is away keeps its place behind the rows told before it: the call that made them is answered after
/// them, as on a phone that is there.
#[tokio::test]
async fn an_answer_stays_behind_the_rows_told_before_it_while_the_phone_is_away() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let sink = phone.connection.sink.clone();
    sink.coalesce_appends();
    let app = app_lane(&mut phone).await;
    let mut seq = 0;
    sink.set_away(true);
    tell_app(app.as_ref(), &mut seq, &["row a 1", "row a renamed"]);
    sink.send_control(said("renamed")).unwrap();
    tell_app(app.as_ref(), &mut seq, &["row a 3", "row a 4"]);
    assert_eq!(app_so_far(&mut phone).await, ["1..2 row a renamed", "renamed"]);
    sink.set_away(false);
    assert_eq!(app_so_far(&mut phone).await, ["3..4 row a 4"]);
}

/// A phone back on a new connection is replayed the app feed it missed, cut down the same way before its response is written.
#[tokio::test]
async fn a_replay_of_the_app_feed_tells_the_last_of_each_row() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let sink = phone.connection.sink.clone();
    sink.coalesce_appends();
    let (app, release) = sink.open_ordered_lane(SubscriptionId::from("app"), Arc::new(NoRecovery)).unwrap();
    let mut seq = 0;
    tell_app(app.as_ref(), &mut seq, &["row a 1", "row b 1", "row a 2", "row a 3"]);
    sink.send_control_release(said("app"), release).unwrap();
    assert_eq!(app_so_far(&mut phone).await, ["app", "1..2 row b 1", "3..4 row a 3"]);
}

/// A peer that did not announce `feedRanges` takes no frame that stands for several positions: it is written every one.
#[tokio::test]
async fn a_phone_without_feed_ranges_is_written_every_app_frame() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Relay { peer_id: "p1".into() }, true);
    let sink = phone.connection.sink.clone();
    let app = app_lane(&mut phone).await;
    let mut seq = 0;
    sink.set_away(true);
    tell_app(app.as_ref(), &mut seq, &["row a 1", "row a 2"]);
    assert_eq!(app_so_far(&mut phone).await, ["1..1 row a 1", "2..2 row a 2"]);
}
/// Two clients on one feed: the one that announced `sectionPatches` is written a list's change as its rows, live and on a replay,
/// and its budget comes back whole; the other is written every value.
#[tokio::test]
async fn only_a_section_patches_client_is_written_the_patch_form() {
    install_rt();
    let limits = small_limits();
    let hub = ConnectionHub::new(limits.clone()).unwrap();
    let mut folding = connect(&hub, ConnectionOrigin::Loopback, true);
    let mut older = connect(&hub, ConnectionOrigin::Loopback, true);
    folding.connection.sink.patch_sections();
    let feed = new_feed("app", &limits);
    for (peer, name) in [(&folding, "f"), (&older, "o")] {
        let attached = subscribe_to(&feed, peer, name, Window::Fixed, None);
        respond(peer, attached, "resp");
    }
    assert_eq!((folding.take_text(2).await[0].as_str(), older.take_text(2).await[0].as_str()), ("resp", "resp"));

    let told = |seq: u64| FeedFrame::patched(seq, Bytes::from(format!("the whole value of {seq}")), Some(Bytes::from(format!("rows of {seq}"))));
    feed.publish(&[told(1), event(2)], view()).expect("contiguous frames");
    assert_eq!(folding.take_text(2).await, ["rows of 1", "evt@2"]);
    assert_eq!(older.take_text(2).await, ["the whole value of 1", "evt@2"]);
    settle().await;
    assert_eq!(folding.connection.sink.event_budget_free(), limits.event_budget_bytes as usize);

    let mut back = connect(&hub, ConnectionOrigin::Loopback, true);
    back.connection.sink.patch_sections();
    let resume = ResumeFrom { position: FeedPosition { epoch: epoch(9), seq: 0 }, window: Window::Fixed, positioned: None };
    let attached = subscribe_to(&feed, &back, "b", Window::Fixed, Some(resume));
    respond(&back, attached, "resp");
    assert_eq!(back.take_text(3).await, ["resp", "rows of 1", "evt@2"]);
}

/// Two clients, one notification carrying a tool row with a long output: the one that announced `toolOutput` is written the row cut
/// to what it shows, with the output's length said on it; the other is written the frame as it was.
#[tokio::test(start_paused = true)]
async fn only_a_tool_output_client_is_written_the_tool_output_cut() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Loopback, true);
    let mut desktop = connect(&hub, ConnectionOrigin::Loopback, true);
    phone.connection.sink.cut_tool_output(600, 5);
    let output = "a line of output\n".repeat(200);
    let frame = serde_json::json!({
        "method": "thread/window/changed",
        "params": { "added": [{ "units": [{ "items": [{
            "type": "toolCall", "id": "i1", "name": "read", "input": {}, "output": output,
            "run": { "result": output }, "meta": { "ext": {} },
        }] }] }] },
    });
    let bytes = Bytes::from(serde_json::to_vec(&frame).unwrap());
    phone.connection.sink.send_control(bytes.clone()).unwrap();
    desktop.connection.sink.send_control(bytes).unwrap();

    let shown = parsed(&phone.take_text(1).await[0]);
    let item = &shown["params"]["added"][0]["units"][0]["items"][0];
    assert_eq!(item["output"].as_str().unwrap().lines().count(), 5);
    assert_eq!(item["meta"]["ext"]["remoteOutputTruncated"], output.chars().count());
    let whole = parsed(&desktop.take_text(1).await[0]);
    assert_eq!(whole, frame, "a client that declared nothing is written the frame as it was");
}

/// A client that declares a size of nothing is cut to one line, as a size of one: the writer takes no frame to the end of its own cut.
#[tokio::test(start_paused = true)]
async fn a_tool_output_declared_as_nothing_is_cut_to_one_line_and_writes_on() {
    install_rt();
    let hub = ConnectionHub::new(small_limits()).unwrap();
    let mut phone = connect(&hub, ConnectionOrigin::Loopback, true);
    phone.connection.sink.cut_tool_output(0, 0);
    let output = "a line of output\n".repeat(200);
    let frame = serde_json::json!({
        "method": "thread/window/changed",
        "params": { "added": [{ "units": [{ "items": [{
            "type": "toolCall", "id": "i1", "name": "read", "input": {}, "output": output,
            "run": { "result": output }, "meta": { "ext": {} },
        }] }] }] },
    });
    phone.connection.sink.send_control(Bytes::from(serde_json::to_vec(&frame).unwrap())).unwrap();
    let shown = parsed(&phone.take_text(1).await[0]);
    assert_eq!(shown["params"]["added"][0]["units"][0]["items"][0]["output"], "a");
}
