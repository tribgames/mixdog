//! Path health (`RemoteTransportPathMonitor`): RFC 9002 RTT estimation, PTO, idle timeout, and
//! stall detection. Demotion is decided on PROGRESS, never on a record's age. Pure: time is
//! passed in.

use super::consts::{GRANULARITY_MS, INITIAL_RTT_MS, MAX_ACK_DELAY_MS, MAX_IDLE_TIMEOUT_MS, TIME_THRESHOLD_DEN, TIME_THRESHOLD_NUM};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stall {
    /// No authenticated inbound for the idle timeout.
    Silent,
    /// Records outstanding, and neither the ack advanced nor the queue drained within the
    /// application-progress bound.
    NoProgress,
}

/// What loss recovery needs from a carrier's RTT state.
pub trait RttEstimate {
    /// kTimeThreshold × max(smoothed_rtt, latest_rtt), at least kGranularity (§6.1.2).
    fn loss_delay_ms(&self) -> f64;
    /// smoothed_rtt + max(4 × rttvar, kGranularity) + max_ack_delay (§6.2.1).
    fn pto_ms(&self) -> f64;
}

pub struct PathMonitor {
    last_inbound: u64,
    last_ack_advance: u64,
    last_drain: u64,
    last_buffered: usize,
    outstanding_since: Option<u64>,
    sampled: bool,
    smoothed_rtt: f64,
    rttvar: f64,
    latest_rtt: f64,
    min_rtt: f64,
}

impl PathMonitor {
    pub fn new(now: u64) -> Self {
        Self {
            last_inbound: now,
            last_ack_advance: now,
            last_drain: now,
            last_buffered: 0,
            outstanding_since: None,
            sampled: false,
            smoothed_rtt: INITIAL_RTT_MS,
            rttvar: INITIAL_RTT_MS / 2.0,
            latest_rtt: 0.0,
            min_rtt: f64::INFINITY,
        }
    }

    /// A new carrier (promotion, demotion, ICE restart): forget everything.
    pub fn reset(&mut self, now: u64) {
        *self = Self::new(now);
    }

    /// The sender's outstanding bytes after every push and ack: the no-progress interval starts
    /// the moment work becomes outstanding, never at an older ack or drain.
    pub fn outstanding(&mut self, bytes: usize, now: u64) {
        if bytes == 0 {
            self.outstanding_since = None;
        } else {
            self.outstanding_since.get_or_insert(now);
        }
    }

    /// Authenticated traffic arrived on this carrier.
    pub fn inbound(&mut self, now: u64) {
        self.last_inbound = now;
    }

    /// An ack released records.
    pub fn ack_advanced(&mut self, now: u64) {
        self.last_ack_advance = now;
    }

    /// A `bufferedAmount` sample of this carrier's channel. Only an actual decrease is drain
    /// progress.
    pub fn buffered(&mut self, amount: usize, now: u64) {
        if amount < self.last_buffered {
            self.last_drain = now;
        }
        self.last_buffered = amount;
    }

    /// One ping/pong round trip, estimated as RFC 9002 §5.3 says (a pong is sent at once, so
    /// its ack_delay is 0).
    pub fn rtt_sample(&mut self, latest_rtt: f64) {
        self.latest_rtt = latest_rtt;
        if !self.sampled {
            self.sampled = true;
            self.min_rtt = latest_rtt;
            self.smoothed_rtt = latest_rtt;
            self.rttvar = latest_rtt / 2.0;
            return;
        }
        self.min_rtt = self.min_rtt.min(latest_rtt);
        let adjusted_rtt = latest_rtt;
        self.rttvar = (3.0 / 4.0) * self.rttvar + (1.0 / 4.0) * (self.smoothed_rtt - adjusted_rtt).abs();
        self.smoothed_rtt = (7.0 / 8.0) * self.smoothed_rtt + (1.0 / 8.0) * adjusted_rtt;
    }

    /// The smoothed RTT once a round trip was measured; `None` while it is still the initial guess.
    pub fn measured_rtt_ms(&self) -> Option<f64> {
        self.sampled.then_some(self.smoothed_rtt)
    }

    /// RFC 9000 §10.1: at least three times the current PTO.
    pub fn idle_timeout_ms(&self) -> f64 {
        MAX_IDLE_TIMEOUT_MS.max(3.0 * self.pto_ms())
    }

    /// When [`Self::stalled`] calls the path silent if nothing more arrives on it.
    pub fn silent_at(&self) -> u64 {
        (self.last_inbound as f64 + self.idle_timeout_ms()).ceil() as u64
    }

    pub fn stalled(&mut self, now: u64, outstanding_bytes: usize) -> Option<Stall> {
        self.outstanding(outstanding_bytes, now);
        if now.saturating_sub(self.last_inbound) as f64 >= self.idle_timeout_ms() {
            return Some(Stall::Silent);
        }
        let since = self.outstanding_since?;
        let progress = since.max(self.last_ack_advance).max(self.last_drain);
        (now.saturating_sub(progress) as f64 >= MAX_IDLE_TIMEOUT_MS).then_some(Stall::NoProgress)
    }
}

impl RttEstimate for PathMonitor {
    fn loss_delay_ms(&self) -> f64 {
        (TIME_THRESHOLD_NUM * self.smoothed_rtt.max(self.latest_rtt) / TIME_THRESHOLD_DEN).max(GRANULARITY_MS)
    }

    fn pto_ms(&self) -> f64 {
        self.smoothed_rtt + (4.0 * self.rttvar).max(GRANULARITY_MS) + MAX_ACK_DELAY_MS as f64
    }
}

/// How long [`PathDrain`] keeps its highest rate sample, so a loss recovery's silence or a pause between transfers does not
/// read as a slower path.
const DRAIN_RATE_WINDOW_MS: f64 = 5_000.0;
/// How long [`PathDrain`] keeps its shortest round trip: the queue a full window builds lengthens the smoothed round trip,
/// which would otherwise feed back into the bound.
const DRAIN_RTT_WINDOW_MS: f64 = 10_000.0;
/// The shortest span a rate sample covers, where the round trip is shorter.
const DRAIN_MIN_SAMPLE_MS: f64 = 20.0;
/// What multiplies a round trip's drain into the bound: a transfer held to the drain it measured would measure that drain
/// again, so twice it lets what may be queued double each round trip until the path, not the bound, sets the rate.
const DRAIN_GAIN: f64 = 2.0;
/// The same over what the sender itself finds the path to hold: that figure rises by the sender's own probes, whose window
/// is a quarter above it, so half a round trip's data waits beside a full window.
const CAPACITY_GAIN: f64 = 1.75;
/// The bound's floor, and the bound before a rate was measured.
pub const DRAIN_FLOOR_BYTES: usize = 64 * 1024;

/// What a direct carrier's path drains in a round trip (`RemoteTransportPathDrain`), measured at the sender: the bytes the
/// peer acknowledged (bytes handed to the channel less its buffered amount) per millisecond, the highest sample of the last
/// [`DRAIN_RATE_WINDOW_MS`], each sample spanning at least the shortest round trip so ack bursts do not read as a faster
/// path; times that shortest round trip. Every record is delivered in sequence order, so a small record sealed now (a
/// streaming delta, a call, a cancel) waits for the bulk sealed ahead of it: [`Self::bound`] keeps that to about a round
/// trip of the path. Pure: time is passed in.
#[derive(Debug, Default)]
pub struct PathDrain {
    /// `(when, bytes acknowledged by then)`, oldest first, reaching back one sample span before the latest.
    readings: std::collections::VecDeque<(f64, u64)>,
    /// `(when, bytes per millisecond)` of the samples within the rate window, oldest first.
    rates: std::collections::VecDeque<(f64, f64)>,
    /// `(when, smoothed round trip)` of the readings that may still become the window's shortest, oldest first and each
    /// longer than the one before: the front is the shortest of the last [`DRAIN_RTT_WINDOW_MS`].
    min_rtts: std::collections::VecDeque<(f64, f64)>,
    /// When the last reading was taken.
    last_ms: Option<f64>,
    /// What the path holds in a round trip as the association's congestion control measured it, where it does.
    capacity: Option<u32>,
}

impl PathDrain {
    /// Whether a reading now could add to the samples: none was taken within [`DRAIN_MIN_SAMPLE_MS`], the finest span a
    /// sample covers.
    pub fn due(&self, now_ms: f64) -> bool {
        self.last_ms.is_none_or(|last| now_ms - last >= DRAIN_MIN_SAMPLE_MS)
    }

    /// One reading: the bytes acknowledged so far, the path's smoothed round trip (`None` before its first sample) and what
    /// the association's congestion control finds the path to hold (`None` from one that does not measure it).
    pub fn note(&mut self, now_ms: f64, acknowledged: u64, rtt_ms: Option<f64>, capacity: Option<u32>) {
        self.last_ms = Some(now_ms);
        self.capacity = capacity;
        if let Some(rtt) = rtt_ms {
            // A reading no shorter than one taken later can never be the shortest again.
            while self.min_rtts.back().is_some_and(|(_, earlier)| *earlier >= rtt) {
                self.min_rtts.pop_back();
            }
            self.min_rtts.push_back((now_ms, rtt));
        }
        while self.min_rtts.front().is_some_and(|(then, _)| now_ms - then > DRAIN_RTT_WINDOW_MS) {
            self.min_rtts.pop_front();
        }
        if self.readings.back().is_some_and(|(_, last)| *last == acknowledged) {
            return;
        }
        let span = self.min_rtt().map_or(DRAIN_MIN_SAMPLE_MS, |rtt| rtt.max(DRAIN_MIN_SAMPLE_MS));
        if let Some(&(then, before)) = self.readings.iter().rev().find(|(then, _)| now_ms - then >= span) {
            self.rates.push_back((now_ms, acknowledged.saturating_sub(before) as f64 / (now_ms - then)));
        }
        self.readings.push_back((now_ms, acknowledged));
        // A sample reaches back one span at most; older readings only cost memory.
        while self.readings.get(1).is_some_and(|(then, _)| now_ms - then > span) {
            self.readings.pop_front();
        }
        while self.rates.front().is_some_and(|(then, _)| now_ms - then > DRAIN_RATE_WINDOW_MS) {
            self.rates.pop_front();
        }
    }

    /// What bulk may leave in the carrier's queue at `now_ms`: [`CAPACITY_GAIN`] times what the path holds, or [`DRAIN_GAIN`]
    /// round trips of the drain, so the next round trip's data is ready when this one's acks open the window, and at least
    /// [`DRAIN_FLOOR_BYTES`].
    pub fn bound(&self, now_ms: f64) -> usize {
        if let Some(capacity) = self.capacity {
            return ((CAPACITY_GAIN * f64::from(capacity)) as usize).max(DRAIN_FLOOR_BYTES);
        }
        let rate = self.rates.iter().filter(|(then, _)| now_ms - then <= DRAIN_RATE_WINDOW_MS).map(|(_, rate)| *rate).fold(0.0, f64::max);
        let per_round_trip = self.min_rtt().map_or(0.0, |rtt| rate * rtt);
        ((DRAIN_GAIN * per_round_trip) as usize).max(DRAIN_FLOOR_BYTES)
    }

    /// The shortest round trip read within the last [`DRAIN_RTT_WINDOW_MS`] of the latest reading.
    fn min_rtt(&self) -> Option<f64> {
        self.min_rtts.front().map(|(_, rtt)| *rtt)
    }
}
