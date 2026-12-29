//! mixdog: the sender's loss recovery, congestion control and pacing beside upstream's (`../../MIXDOG.md`).

use crate::util::{sna32gt, sna32lt};
use std::collections::{BTreeSet, VecDeque};
use std::time::{Duration, Instant};

/// How the association decides how much DATA may be on its way, and how fast it leaves.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub enum CongestionControl {
    /// Upstream's: RFC 9260 §7.2 slow start and congestion avoidance, one fast retransmission per
    /// round trip, no pacing.
    #[default]
    NewReno,
    /// A rate from measured delivery, bounded in the queue it builds, over [`SendPath`]'s loss
    /// recovery.
    DeliveryRate,
}

impl CongestionControl {
    /// What every association uses unless its `TransportConfig` names another. `NewReno` takes
    /// everything in this file back.
    pub const DEFAULT: Self = Self::DeliveryRate;

    /// The name a log line carries.
    pub const fn name(self) -> &'static str {
        match self {
            Self::NewReno => "newreno",
            Self::DeliveryRate => "delivery-rate",
        }
    }
}

/// What Chromium's QUIC starts with (`kInitialCongestionWindow`), paced over [`INITIAL_RTT`].
const INITIAL_WINDOW_PACKETS: u32 = 32;
/// dcSCTP's `kMaxGapAckBlocksReported` (`net/dcsctp/rx/data_tracker.h`).
const REPORTED_GAPS: usize = 20;
const MIN_WINDOW_PACKETS: u32 = 4;
/// Before a round trip was measured, only for the first flight's pacing.
const INITIAL_RTT: Duration = Duration::from_millis(100);
/// What may leave at once after a pause: the coarsest timer a host wakes the driver by (Windows'
/// default tick is 15.6 ms) must not cost rate.
const PACING_BURST: Duration = Duration::from_millis(16);
const PACING_TICK: Duration = Duration::from_millis(1);
const MIN_RTT_WINDOW: Duration = Duration::from_secs(10);
/// How long a rate nothing came near again is still sent at; then the path may be another, and a
/// start begins with this share of what it held, which costs a short queue where it holds a hundredth,
/// and never with more than these packets: 0.25 s of a path of 5 Mbit/s.
const RATE_KEPT: Duration = Duration::from_secs(1);
const RESTART_SHARE: f64 = 0.25;
const RESTART_MOST_PACKETS: f64 = 128.0;

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Fate {
    InFlight,
    Lost,
    Arrived,
    Abandoned,
}

/// One TSN above the cumulative acknowledgment.
#[derive(Debug, Copy, Clone)]
struct Slot {
    bytes: u32,
    fate: Fate,
    resent: bool,
    app_limited: bool,
    /// Next to nothing was on its way as it left: its round trip holds no queue of this sender's.
    alone: bool,
    /// Which transmission of the association this TSN's latest was.
    order: u64,
    sent_at: Instant,
    delivered: u64,
    /// The delivery-rate sample's start (draft-ietf-ccwg-bbr §4.1.1): what had arrived, and when.
    sampled_from: (u64, Instant),
    first_sent_at: Instant,
}

/// What one SACK told, for the congestion controller.
#[derive(Debug, Copy, Clone)]
struct Acked {
    now: Instant,
    bytes: u64,
    lost: u64,
    /// Bytes per second over the newest acknowledged packet's flight.
    rate: Option<f64>,
    app_limited: bool,
    rtt: Option<Duration>,
    round_ended: bool,
    pipe_before: usize,
    pipe: usize,
}

/// The sender's view of the path: what is in flight, what was lost, and when the next packet may leave.
#[derive(Debug)]
pub(crate) struct SendPath {
    mtu: u32,
    base: Option<u32>,
    /// Index of `slots[0]` in the unwrapped TSN sequence.
    base_index: u64,
    slots: VecDeque<Slot>,
    /// Every transmission not yet settled, oldest first: `(order, index, sent_at)`.
    transmissions: VecDeque<(u64, u64, Instant)>,
    lost: BTreeSet<u64>,
    pipe: usize,
    /// The receiver window the peer last named (`a_rwnd`).
    peer_window: u32,
    next_order: u64,

    delivered: u64,
    delivered_at: Option<Instant>,
    first_sent_at: Option<Instant>,
    app_limited_until: u64,
    round_ends_at: u64,

    /// The newest transmission known to have arrived (RFC 8985 RACK).
    newest_arrived: Option<(u64, Instant)>,
    highest_arrived: u64,
    latest_rtt: Duration,
    srtt: Option<Duration>,
    rttvar: Duration,
    min_rtt: MinRtt,
    reordering_seen: bool,
    reordering_steps: u32,
    reorder_at: Option<Instant>,
    probe_at: Option<Instant>,
    probe_out: bool,
    probe_due: bool,

    credit: f64,
    credit_at: Option<Instant>,
    release_at: Option<Instant>,

    /// Of the SACK being processed.
    acked_bytes: u64,
    lost_bytes: u64,
    sample: Option<Slot>,
    rtt_sample: Option<Duration>,
    pipe_before: usize,
    highest_before: u64,
    /// The SACK named as many gaps as a browser reports: what lies above them is not known.
    report_cut: bool,
    cut_before: bool,
    /// `delivered` when it was last told in full, and when: under cut reports arrivals are heard of late,
    /// and a rate taken between two of them would be too high.
    told: Option<(u64, Instant)>,

    controller: DeliveryRate,
}

/// The shortest round trip of the last [`MIN_RTT_WINDOW`], in two halves.
#[derive(Debug, Default)]
struct MinRtt {
    current: Option<Duration>,
    previous: Option<Duration>,
    turned_at: Option<Instant>,
}

impl MinRtt {
    fn note(&mut self, now: Instant, rtt: Duration) {
        let turned_at = *self.turned_at.get_or_insert(now);
        if now.saturating_duration_since(turned_at) > MIN_RTT_WINDOW / 2 {
            self.previous = self.current.take();
            self.turned_at = Some(now);
        }
        self.current = Some(self.current.map_or(rtt, |least| least.min(rtt)));
    }

    fn get(&self) -> Option<Duration> {
        match (self.current, self.previous) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    fn replace(&mut self, now: Instant, rtt: Duration) {
        *self = Self {
            current: Some(rtt),
            previous: None,
            turned_at: Some(now),
        };
    }
}

fn initial_window(mtu: f64) -> f64 {
    mtu * f64::from(INITIAL_WINDOW_PACKETS)
}

impl SendPath {
    pub(crate) fn new(kind: CongestionControl, mtu: u32) -> Option<Self> {
        if kind == CongestionControl::NewReno {
            return None;
        }
        Some(Self {
            mtu,
            base: None,
            base_index: 0,
            slots: VecDeque::new(),
            transmissions: VecDeque::new(),
            lost: BTreeSet::new(),
            pipe: 0,
            peer_window: u32::MAX,
            next_order: 0,
            delivered: 0,
            delivered_at: None,
            first_sent_at: None,
            app_limited_until: 0,
            round_ends_at: 0,
            newest_arrived: None,
            highest_arrived: 0,
            latest_rtt: Duration::ZERO,
            srtt: None,
            rttvar: Duration::ZERO,
            min_rtt: MinRtt::default(),
            reordering_seen: false,
            reordering_steps: 1,
            reorder_at: None,
            probe_at: None,
            probe_out: false,
            probe_due: false,
            credit: initial_window(f64::from(mtu)),
            credit_at: None,
            release_at: None,
            acked_bytes: 0,
            lost_bytes: 0,
            sample: None,
            rtt_sample: None,
            pipe_before: 0,
            highest_before: 0,
            report_cut: false,
            cut_before: false,
            told: None,
            controller: DeliveryRate::new(mtu),
        })
    }

    pub(crate) fn window(&self) -> u32 {
        self.controller.window as u32
    }

    /// What the path holds: the measured rate over its shortest round trip.
    pub(crate) fn capacity(&self) -> u32 {
        self.controller.capacity(1.0, self.min_rtt.get()) as u32
    }

    pub(crate) fn delivery_rate(&self) -> u64 {
        self.controller.bandwidth() as u64
    }

    pub(crate) fn pipe(&self) -> usize {
        self.pipe
    }

    fn index(&self, tsn: u32) -> Option<u64> {
        let base = self.base?;
        (!sna32lt(tsn, base)).then(|| self.base_index + u64::from(tsn.wrapping_sub(base)))
    }

    fn slot(&mut self, index: u64) -> Option<&mut Slot> {
        self.slots
            .get_mut(index.checked_sub(self.base_index)? as usize)
    }

    fn tsn(&self, index: u64) -> u32 {
        self.base
            .unwrap_or_default()
            .wrapping_add((index - self.base_index) as u32)
    }

    pub(crate) fn has_arrived(&self, tsn: u32) -> bool {
        self.index(tsn)
            .and_then(|index| self.slots.get((index - self.base_index) as usize))
            .is_some_and(|slot| slot.fate == Fate::Arrived)
    }

    /// Whether `bytes` more may leave now: the window has room and the pacer released them.
    pub(crate) fn may_send(&mut self, bytes: usize, now: Instant) -> bool {
        self.release_at = None;
        if self.probe_due {
            return true;
        }
        // Above a cut report nobody knows what still flies: a repair does not wait for it.
        let repair = self.report_cut && !self.lost.is_empty();
        if !repair && self.pipe + bytes > self.window() as usize {
            return false;
        }
        let rate = self
            .controller
            .pacing_rate(self.srtt.unwrap_or(INITIAL_RTT));
        let burst = (rate * PACING_BURST.as_secs_f64()).max(initial_window(f64::from(self.mtu)));
        let since = self
            .credit_at
            .map_or(Duration::ZERO, |at| now.saturating_duration_since(at));
        self.credit = (self.credit + rate * since.as_secs_f64()).min(burst);
        self.credit_at = Some(self.credit_at.map_or(now, |at| at.max(now)));
        if self.credit > 0.0 {
            return true;
        }
        let wait = Duration::from_secs_f64(((f64::from(self.mtu) - self.credit) / rate).min(1.0));
        self.release_at = Some(now + wait.max(PACING_TICK));
        false
    }

    pub(crate) fn note_peer_window(&mut self, a_rwnd: u32) {
        self.peer_window = a_rwnd;
    }

    /// Whether the peer has room for `bytes` more, or nothing is on its way: one chunk may always be
    /// (RFC 9260 §6.1 A). What is lost was counted in the association's `rwnd` when it left, so a
    /// repair is measured against what still flies (§6.2.1 C).
    pub(crate) fn peer_has_room(&self, bytes: usize) -> bool {
        self.pipe == 0 || self.pipe + bytes <= self.peer_window as usize
    }

    /// The peer takes no packet: only T3, which backs off, asks it again.
    fn peer_is_full(&self) -> bool {
        self.peer_window < self.mtu
    }

    /// Nothing more was there to send, or the peer had no room, although the path might have taken it:
    /// what is delivered up to here, and the packet that ends the pause, say nothing against the rate.
    pub(crate) fn ran_dry(&mut self) {
        self.app_limited_until = self.delivered + self.pipe as u64 + 1;
    }

    /// The association closed.
    pub(crate) fn stop_timers(&mut self) {
        self.release_at = None;
        self.reorder_at = None;
        self.probe_at = None;
    }

    /// `tsn` leaves now, for the first time or again.
    pub(crate) fn on_sent(&mut self, tsn: u32, bytes: usize, now: Instant) {
        if self.base.is_none() || self.slots.is_empty() {
            self.base = Some(tsn);
        }
        let Some(index) = self.index(tsn) else { return };
        // On a path of long round trips the next proof is that much later.
        let kept = RATE_KEPT.max(self.srtt.unwrap_or_default() * 4);
        if self
            .controller
            .proven_at
            .is_some_and(|at| now.saturating_duration_since(at) > kept)
        {
            self.controller.resume(self.min_rtt.get());
        }
        if self.pipe == 0 {
            self.first_sent_at = Some(now);
            self.delivered_at = Some(now);
            self.told = Some((self.delivered, now));
        }
        let sampled_from = if self.report_cut {
            self.told
        } else {
            self.delivered_at.map(|at| (self.delivered, at))
        };
        let order = self.next_order;
        self.next_order += 1;
        let mut slot = Slot {
            bytes: bytes as u32,
            fate: Fate::InFlight,
            resent: false,
            app_limited: self.app_limited_until > self.delivered,
            alone: self.pipe < self.mtu as usize,
            order,
            sent_at: now,
            delivered: self.delivered,
            sampled_from: sampled_from.unwrap_or((self.delivered, now)),
            first_sent_at: self.first_sent_at.unwrap_or(now),
        };
        let at = (index - self.base_index) as usize;
        if let Some(old) = self.slots.get_mut(at) {
            if old.fate == Fate::InFlight {
                self.pipe -= old.bytes as usize;
            }
            slot.resent = true;
            *old = slot;
            self.lost.remove(&index);
        } else {
            // A TSN given only so that it could be abandoned was never sent.
            while self.slots.len() < at {
                self.slots.push_back(Slot {
                    fate: Fate::Abandoned,
                    ..slot
                });
            }
            self.slots.push_back(slot);
        }
        self.pipe += bytes;
        self.transmissions.push_back((order, index, now));
        self.credit -= bytes as f64;
        self.probe_due = false;
        self.arm_probe(now);
    }

    /// `tsn` no longer counts: its message was abandoned.
    pub(crate) fn forget(&mut self, tsn: u32) {
        let Some(index) = self.index(tsn) else { return };
        let Some(slot) = self.slot(index) else { return };
        let (fate, bytes) = (slot.fate, slot.bytes as usize);
        slot.fate = Fate::Abandoned;
        if fate == Fate::InFlight {
            self.pipe -= bytes;
        }
        self.lost.remove(&index);
    }

    pub(crate) fn sack_started(&mut self, gaps: usize) {
        self.cut_before = self.report_cut;
        self.report_cut = gaps >= REPORTED_GAPS;
        self.acked_bytes = 0;
        self.lost_bytes = 0;
        self.sample = None;
        self.rtt_sample = None;
        self.pipe_before = self.pipe;
        self.highest_before = self.highest_arrived;
    }

    /// The peer holds `tsn`.
    pub(crate) fn on_arrived(&mut self, tsn: u32, now: Instant) {
        let Some(index) = self.index(tsn) else { return };
        let min_rtt = self.min_rtt.get().unwrap_or_default();
        let highest_before = self.highest_before;
        let Some(slot) = self.slot(index) else { return };
        let was = std::mem::replace(&mut slot.fate, Fate::Arrived);
        let slot = *slot;
        match was {
            Fate::InFlight => self.pipe -= slot.bytes as usize,
            Fate::Lost => {
                self.lost.remove(&index);
            }
            Fate::Arrived | Fate::Abandoned => return,
        }
        self.delivered += u64::from(slot.bytes);
        self.delivered_at = Some(now);
        self.acked_bytes += u64::from(slot.bytes);
        self.highest_arrived = self.highest_arrived.max(index);
        let rtt = now.saturating_duration_since(slot.sent_at);
        let told_late = self.cut_before && index > highest_before;
        if told_late {
            // When it arrived is not known.
        } else if !slot.resent {
            if index < highest_before {
                self.reordering_seen = true;
            }
            if !rtt.is_zero() {
                if slot.alone && rtt > min_rtt + (min_rtt / 4).max(LEAST_QUEUE) {
                    // The path itself is longer now.
                    self.min_rtt.replace(now, rtt);
                }
                self.rtt_sample = Some(self.rtt_sample.map_or(rtt, |least| least.min(rtt)));
            }
        } else if rtt < min_rtt {
            // The first copy arrived after all: what it says of the second is nothing.
            return;
        }
        if self
            .newest_arrived
            .is_none_or(|(order, _)| slot.order > order)
        {
            self.newest_arrived = Some((slot.order, slot.sent_at));
            if !told_late && !rtt.is_zero() {
                self.latest_rtt = rtt;
            }
        }
        // Sent and acknowledged at one reading of the clock: no time passed to measure by.
        if !rtt.is_zero() && self.sample.is_none_or(|sample| slot.order > sample.order) {
            self.sample = Some(slot);
        }
    }

    /// The peer received a TSN twice: a repair was sent for something that was only late.
    pub(crate) fn on_duplicate(&mut self) {
        self.reordering_seen = true;
        self.reordering_steps = (self.reordering_steps + 1).min(4);
    }

    fn reordering_window(&self) -> Duration {
        self.min_rtt.get().unwrap_or(INITIAL_RTT) / 4 * self.reordering_steps
    }

    fn detect_losses(&mut self, now: Instant) {
        self.reorder_at = None;
        let Some((newest_order, newest_sent_at)) = self.newest_arrived else {
            return;
        };
        let window = self.reordering_window();
        let mut unreported = vec![];
        while let Some(&(order, index, sent_at)) = self.transmissions.front() {
            let current = index >= self.base_index
                && self
                    .slots
                    .get((index - self.base_index) as usize)
                    .is_some_and(|slot| slot.order == order && slot.fate == Fate::InFlight);
            if !current {
                self.transmissions.pop_front();
                continue;
            }
            if order > newest_order {
                break;
            }
            if self.report_cut && index > self.highest_arrived {
                self.transmissions.pop_front();
                unreported.push((order, index, sent_at));
                continue;
            }
            let overtaken = newest_sent_at.saturating_duration_since(sent_at) >= window
                || (!self.reordering_seen && self.highest_arrived >= index + 3);
            let deadline = sent_at + self.latest_rtt + window;
            if !overtaken && now < deadline {
                self.reorder_at = Some(deadline.max(now + PACING_TICK));
                break;
            }
            self.transmissions.pop_front();
            if let Some(slot) = self.slot(index) {
                slot.fate = Fate::Lost;
                let bytes = slot.bytes;
                self.pipe -= bytes as usize;
                self.lost_bytes += u64::from(bytes);
                self.lost.insert(index);
            }
        }
        for entry in unreported.into_iter().rev() {
            self.transmissions.push_front(entry);
        }
    }

    /// Everything the SACK said was taken in: finds what it shows lost and moves the controller.
    pub(crate) fn sack_ended(&mut self, cumulative: u32, now: Instant) {
        if self.acked_bytes > 0 {
            self.probe_out = false;
        }
        if let Some(rtt) = self.rtt_sample {
            self.min_rtt.note(now, rtt);
            match self.srtt {
                None => {
                    self.srtt = Some(rtt);
                    self.rttvar = rtt / 2;
                }
                Some(srtt) => {
                    self.rttvar = (self.rttvar * 3 + srtt.abs_diff(rtt)) / 4;
                    self.srtt = Some((srtt * 7 + rtt) / 8);
                }
            }
        }
        self.detect_losses(now);
        while let Some(base) = self.base
            && !sna32gt(base, cumulative)
            && self.slots.pop_front().is_some()
        {
            self.base = Some(base.wrapping_add(1));
            self.base_index += 1;
        }
        let mut rate = None;
        let mut round_ended = false;
        if let Some(sample) = self.sample {
            let sending = sample
                .sent_at
                .saturating_duration_since(sample.first_sent_at);
            let (delivered, since) = sample.sampled_from;
            let arriving = now.saturating_duration_since(since);
            let span = sending.max(arriving);
            if self.min_rtt.get().is_some_and(|least| span >= least) {
                rate = Some((self.delivered - delivered) as f64 / span.as_secs_f64());
            }
            self.first_sent_at = Some(sample.sent_at);
            if sample.delivered >= self.round_ends_at {
                self.round_ends_at = self.delivered;
                round_ended = true;
            }
        }
        if !self.report_cut {
            self.told = Some((self.delivered, now));
        }
        if self.acked_bytes > 0 || self.lost_bytes > 0 {
            let acked = Acked {
                now,
                bytes: self.acked_bytes,
                lost: self.lost_bytes,
                rate,
                app_limited: self.sample.is_none_or(|sample| sample.app_limited),
                rtt: self.rtt_sample,
                round_ended,
                pipe_before: self.pipe_before,
                pipe: self.pipe,
            };
            self.controller.on_ack(&acked, &mut self.min_rtt);
            self.arm_probe(now);
        }
    }

    /// The lowest TSN waiting to be sent again.
    pub(crate) fn first_lost(&self) -> Option<u32> {
        self.lost.first().map(|index| self.tsn(*index))
    }

    /// The probe timer of RFC 8985 §7: a lost tail is found by one more packet, not by T3.
    fn arm_probe(&mut self, now: Instant) {
        self.probe_at = None;
        if self.pipe > 0
            && !self.probe_out
            && !self.peer_is_full()
            && let Some(srtt) = self.srtt
        {
            self.probe_at =
                Some(now + srtt + (self.rttvar * 4).max(srtt / 2).max(PACING_TICK * 10));
        }
    }

    pub(crate) fn next_timeout(&self) -> Option<Instant> {
        [self.release_at, self.reorder_at, self.probe_at]
            .into_iter()
            .flatten()
            .min()
    }

    pub(crate) fn on_timeout(&mut self, now: Instant, nothing_pending: bool) {
        if self.release_at.is_some_and(|at| at <= now) {
            self.release_at = None;
        }
        if self.reorder_at.is_some_and(|at| at <= now) {
            self.sack_started(if self.report_cut { REPORTED_GAPS } else { 0 });
            self.detect_losses(now);
            if self.lost_bytes > 0 {
                let acked = Acked {
                    now,
                    bytes: 0,
                    lost: self.lost_bytes,
                    rate: None,
                    app_limited: true,
                    rtt: None,
                    round_ended: false,
                    pipe_before: self.pipe_before,
                    pipe: self.pipe,
                };
                self.controller.on_ack(&acked, &mut self.min_rtt);
            }
        }
        if self.probe_at.is_some_and(|at| at <= now) {
            self.probe_at = None;
            self.probe_out = true;
            self.probe_due = true;
            if nothing_pending && self.lost.is_empty() {
                // The newest packet goes again. Marked lost only for that: the path is not blamed.
                let last = self
                    .slots
                    .iter()
                    .rposition(|slot| slot.fate == Fate::InFlight);
                if let Some(at) = last {
                    let index = self.base_index + at as u64;
                    let slot = &mut self.slots[at];
                    slot.fate = Fate::Lost;
                    self.pipe -= slot.bytes as usize;
                    self.lost.insert(index);
                }
            }
        }
    }

    /// T3 expired: everything in flight is taken for lost.
    pub(crate) fn on_retransmission_timeout(&mut self) {
        for (at, slot) in self.slots.iter_mut().enumerate() {
            if slot.fate == Fate::InFlight {
                slot.fate = Fate::Lost;
                self.lost.insert(self.base_index + at as u64);
            }
        }
        self.pipe = 0;
        self.transmissions.clear();
        self.reorder_at = None;
        self.probe_at = None;
        self.probe_out = false;
        self.probe_due = false;
        self.controller.on_timeout();
    }
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Phase {
    /// Doubles each round trip until the path delivers no more, or a queue stands.
    Startup,
    /// Below the measured rate until the queue is gone.
    Drain,
    /// At the measured rate, trying a quarter more every few round trips.
    Cruise,
    Probe,
}

/// The highest rate the path was seen to deliver, sent at no more than that, and below it while the
/// round trip shows a standing queue.
#[derive(Debug)]
struct DeliveryRate {
    mtu: f64,
    phase: Phase,
    window: f64,
    /// `(round, bytes per second)`, each lower and later than the one before.
    rates: VecDeque<(u64, f64)>,
    /// When the path last showed that rate: with more waiting to be sent, or by carrying half of it. Set
    /// first by more than small messages, so they do not renew it.
    proven_at: Option<Instant>,
    /// The window a start begins with.
    start_window: f64,
    round: u64,
    phase_round: u64,
    round_min_rtt: Option<Duration>,
    round_rate: f64,
    previous_round_rate: f64,
    round_app_limited: bool,
    round_lost: u64,
    round_bytes: u64,
    full_rate: f64,
    flat_rounds: u32,
    /// The rate when the current probe began.
    probed_from: f64,
    /// No more than the path holds is in flight since some moment of this drain.
    drained: bool,
    /// The last round's shortest round trip in this drain, what was in flight as the last two rounds
    /// ended, and how often the first did not follow the second.
    drain_rtt: Option<Duration>,
    drain_pipes: [f64; 2],
    strikes: u32,
    /// Whether the last round trip showed a standing queue.
    stood: bool,
    /// A queue stood that is not this sender's: until then it takes its share of it.
    contended_until: Option<Instant>,
    contended: bool,
    rate_before_drain: f64,
    timed_out: bool,
    min_rtt: Option<Duration>,
}

/// Doubles the rate each round trip (draft-ietf-ccwg-bbr §5.6).
const STARTUP_GAIN: f64 = 2.77;
const PROBE_GAIN: f64 = 1.25;
const DRAIN_GAIN: f64 = 0.75;
/// Round trips' worth in flight at most: what a probe adds, and beside others twice, so their queue
/// is shared.
const WINDOW_GAIN: f64 = PROBE_GAIN;
const CONTENDED_WINDOW_GAIN: f64 = 2.0;
/// Radio frames and coalesced acknowledgments hold arrivals back: this much more may be out.
const FRAME: Duration = Duration::from_millis(20);
/// How long the highest rate counts, and how long it is held before a probe, in round trips.
const RATE_ROUNDS: u64 = 10;
const CRUISE_ROUNDS: u64 = 6;
/// A round trip longer by a quarter, and by this, over a whole round is a standing queue.
const LEAST_QUEUE: Duration = Duration::from_millis(10);
const CONTENDED_LEAST_QUEUE: Duration = Duration::from_millis(100);
const CONTENDED: Duration = Duration::from_secs(20);
/// Round trips a drain may take before the queue is taken for another's.
const DRAIN_ROUNDS: u64 = 20;
/// One in this many lost over a round, and more than [`LOSSY_PACKETS`], is a full buffer, not the air.
const LOSSY_SHARE: u64 = 10;
const LOSSY_PACKETS: f64 = 8.0;

impl DeliveryRate {
    fn new(mtu: u32) -> Self {
        Self {
            mtu: f64::from(mtu),
            phase: Phase::Startup,
            window: initial_window(f64::from(mtu)),
            rates: VecDeque::new(),
            proven_at: None,
            start_window: initial_window(f64::from(mtu)),
            round: 0,
            phase_round: 0,
            round_min_rtt: None,
            round_rate: 0.0,
            previous_round_rate: 0.0,
            round_app_limited: true,
            round_lost: 0,
            round_bytes: 0,
            full_rate: 0.0,
            flat_rounds: 0,
            probed_from: 0.0,
            drained: false,
            drain_rtt: None,
            drain_pipes: [0.0; 2],
            strikes: 0,
            stood: false,
            contended_until: None,
            contended: false,
            rate_before_drain: 0.0,
            timed_out: false,
            min_rtt: None,
        }
    }

    fn bandwidth(&self) -> f64 {
        self.rates.front().map_or(0.0, |(_, rate)| *rate)
    }

    fn capacity(&self, gain: f64, min_rtt: Option<Duration>) -> f64 {
        let least = self.mtu * f64::from(MIN_WINDOW_PACKETS);
        min_rtt.map_or(least, |rtt| {
            (gain * self.bandwidth() * rtt.as_secs_f64()).max(least)
        })
    }

    fn pacing_rate(&self, srtt: Duration) -> f64 {
        let bandwidth = self.bandwidth();
        if bandwidth == 0.0 {
            return STARTUP_GAIN * self.window / srtt.as_secs_f64().max(0.001);
        }
        let gain = match self.phase {
            // Small messages alone measure next to nothing: a file that follows them starts as any.
            Phase::Startup => {
                let start = self.start_window / srtt.as_secs_f64().max(0.001);
                return STARTUP_GAIN * bandwidth.max(start);
            }
            Phase::Drain if !self.drained => DRAIN_GAIN,
            Phase::Drain | Phase::Cruise => 1.0,
            Phase::Probe => PROBE_GAIN,
        };
        gain * bandwidth
    }

    fn enter(&mut self, phase: Phase) {
        self.phase = phase;
        self.phase_round = self.round;
        self.drain_rtt = None;
        self.drain_pipes = [0.0; 2];
        self.strikes = 0;
        self.drained = false;
        if phase == Phase::Drain {
            self.rate_before_drain = self.bandwidth();
        }
        if phase == Phase::Probe {
            self.probed_from = self.bandwidth();
        }
    }

    fn note_rate(&mut self, rate: f64) {
        while self
            .rates
            .back()
            .is_some_and(|(_, earlier)| *earlier <= rate)
        {
            self.rates.pop_back();
        }
        self.rates.push_back((self.round, rate));
        while self.rates.len() > 1
            && self
                .rates
                .front()
                .is_some_and(|(round, _)| self.round - round > RATE_ROUNDS)
        {
            self.rates.pop_front();
        }
    }

    /// Whether the shortest round trip of the last round still shows a queue.
    fn queue_stands(&self, min_rtt: Duration) -> bool {
        let allowed = if self.contended {
            (min_rtt * 3 / 2).max(CONTENDED_LEAST_QUEUE)
        } else {
            (min_rtt / 4).max(LEAST_QUEUE)
        };
        self.round_min_rtt
            .is_some_and(|rtt| rtt > min_rtt + allowed)
    }

    fn on_ack(&mut self, acked: &Acked, min_rtt: &mut MinRtt) {
        if let Some(rtt) = acked.rtt {
            self.round_min_rtt = Some(self.round_min_rtt.map_or(rtt, |least| least.min(rtt)));
        }
        if let Some(rate) = acked.rate {
            let proven = match self.proven_at {
                Some(_) => rate >= self.bandwidth() / 2.0,
                None => acked.pipe_before as f64 >= self.start_window / 2.0,
            };
            if !acked.app_limited || proven {
                self.proven_at = Some(acked.now);
            }
            // With all in flight that the path is thought to hold, the path set the rate.
            if !acked.app_limited || acked.pipe_before as f64 >= self.capacity(1.0, min_rtt.get()) {
                self.round_rate = self.round_rate.max(rate);
            }
            if !acked.app_limited || rate > self.bandwidth() {
                self.note_rate(rate);
            }
        }
        self.round_app_limited &= acked.app_limited;
        self.round_lost += acked.lost;
        self.round_bytes += acked.bytes + acked.lost;
        self.min_rtt = min_rtt.get();
        let Some(least) = self.min_rtt else { return };

        if acked.round_ended {
            self.round += 1;
            self.end_round(acked, least, min_rtt);
            self.previous_round_rate = self.round_rate;
            self.round_rate = 0.0;
            self.round_min_rtt = None;
            self.round_lost = 0;
            self.round_bytes = 0;
            self.round_app_limited = true;
        }
        if self.phase == Phase::Drain && (acked.pipe as f64) <= self.capacity(1.0, Some(least)) {
            self.drained = true;
            if !self.stood {
                self.leave_drain();
            }
        }

        let gain = if self.contended {
            CONTENDED_WINDOW_GAIN
        } else {
            WINDOW_GAIN
        };
        let target = if self.phase == Phase::Drain {
            self.capacity(1.0, Some(least))
        } else {
            self.capacity(gain, Some(least))
                + self.bandwidth() * FRAME.as_secs_f64()
                + 3.0 * self.mtu
        };
        if self.phase == Phase::Startup || self.timed_out {
            self.window += acked.bytes as f64;
            if self.phase != Phase::Startup && self.window >= target {
                self.timed_out = false;
            }
            if self.phase == Phase::Startup {
                let ceiling = self.capacity(STARTUP_GAIN, Some(least)) + 10.0 * self.mtu;
                self.window = self.window.min(ceiling.max(self.start_window));
            }
        }
        if self.phase != Phase::Startup && !self.timed_out {
            self.window = target;
        }
    }

    fn end_round(&mut self, acked: &Acked, least: Duration, min_rtt: &mut MinRtt) {
        self.contended = self.contended_until.is_some_and(|until| acked.now < until);
        let stands = self.queue_stands(least);
        self.stood = stands;
        let lossy = self.round_lost > self.round_bytes / LOSSY_SHARE
            && self.round_lost as f64 > LOSSY_PACKETS * self.mtu;
        match self.phase {
            Phase::Startup => {
                // A window's worth was sent whether or not the application had more.
                let filled = !self.round_app_limited
                    || acked.pipe_before as f64 >= self.capacity(1.25, Some(least));
                if filled {
                    if self.bandwidth() >= self.full_rate * 1.25 {
                        self.full_rate = self.bandwidth();
                        self.flat_rounds = 0;
                    } else {
                        self.flat_rounds += 1;
                    }
                }
                if self.flat_rounds >= 3 || (stands && self.round > 2) || lossy {
                    self.enter(Phase::Drain);
                }
            }
            Phase::Drain => {
                if !stands {
                    self.leave_drain();
                } else {
                    let rtt = self.round_min_rtt.unwrap_or(least);
                    let (pipe, earlier) = (acked.pipe_before as f64, self.drain_pipes[0]);
                    if let Some(last) = self.drain_rtt
                        && self.drain_pipes[1] < earlier * 0.9
                    {
                        // A round trip after less was put in flight: this sender's own queue is shorter
                        // for it, another's is not.
                        let (queue, earlier) =
                            (rtt.saturating_sub(least), last.saturating_sub(least));
                        if queue * 10 > earlier * 9 {
                            self.strikes += 1;
                        } else {
                            self.strikes = 0;
                        }
                    }
                    self.drain_rtt = Some(rtt);
                    self.drain_pipes = [self.drain_pipes[1], pipe];
                    if self.strikes >= 2 || self.round - self.phase_round > DRAIN_ROUNDS {
                        // The path is longer now, or the queue is someone else's.
                        min_rtt.replace(acked.now, rtt);
                        self.contended_until = Some(acked.now + CONTENDED);
                        self.contended = true;
                        self.rates.clear();
                        self.rates.push_back((self.round, self.rate_before_drain));
                        self.enter(Phase::Cruise);
                    } else {
                        self.settle_rate();
                    }
                }
            }
            Phase::Cruise => {
                if stands {
                    self.contended_until = None;
                    self.contended = false;
                    self.enter(Phase::Drain);
                    self.settle_rate();
                } else if self.round - self.phase_round >= CRUISE_ROUNDS {
                    self.enter(Phase::Probe);
                }
            }
            Phase::Probe => {
                if stands {
                    self.enter(Phase::Drain);
                } else if self.round - self.phase_round >= 2 {
                    if self.bandwidth() > self.probed_from * 1.1 {
                        self.enter(Phase::Probe);
                    } else {
                        self.enter(Phase::Drain);
                    }
                }
            }
        }
    }

    /// A rate settled lower is tried again at once: less may have been the path's for a moment only.
    fn leave_drain(&mut self) {
        let fell = self.bandwidth() < 0.9 * self.rate_before_drain;
        self.enter(if fell { Phase::Probe } else { Phase::Cruise });
    }

    /// The queue says the remembered rate is more than the path has now: only the last rounds count.
    fn settle_rate(&mut self) {
        let recent = self.round_rate.max(self.previous_round_rate);
        if recent > 0.0 && recent < self.bandwidth() {
            self.rates.clear();
            self.rates.push_back((self.round, recent));
        }
    }

    /// The rate was not seen for [`RATE_KEPT`].
    fn resume(&mut self, min_rtt: Option<Duration>) {
        self.start_window = (RESTART_SHARE * self.capacity(1.0, min_rtt))
            .min(RESTART_MOST_PACKETS * self.mtu)
            .max(initial_window(self.mtu));
        // After a timeout the window grows from what that left: the repairs do not go at once.
        if !self.timed_out {
            self.window = self.start_window;
        }
        self.rates.clear();
        self.proven_at = None;
        self.full_rate = 0.0;
        self.flat_rounds = 0;
        self.contended = false;
        self.contended_until = None;
        self.stood = false;
        self.enter(Phase::Startup);
    }

    fn on_timeout(&mut self) {
        self.window = self.mtu * f64::from(MIN_WINDOW_PACKETS);
        self.timed_out = true;
        self.round_min_rtt = None;
    }
}
