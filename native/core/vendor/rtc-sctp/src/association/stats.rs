/// Association statistics
#[derive(Default, Debug, Copy, Clone)]
pub struct AssociationStats {
    n_datas: u64,
    n_sacks: u64,
    n_t3timeouts: u64,
    n_ack_timeouts: u64,
    n_fast_retrans: u64,
    n_retransmits: u64,
}

/// mixdog: what the sender's congestion control holds at one moment.
#[derive(Default, Debug, Copy, Clone, PartialEq, Eq)]
pub struct Congestion {
    /// Congestion window, bytes.
    pub cwnd: u32,
    /// Slow-start threshold, bytes.
    pub ssthresh: u32,
    /// The peer's receive window less what is outstanding, bytes.
    pub rwnd: u32,
    /// Path MTU the association sends to, bytes.
    pub mtu: u32,
    /// Bytes of DATA sent and not yet acknowledged.
    pub bytes_in_flight: usize,
    /// Bytes of DATA queued and not yet sent.
    pub bytes_pending: usize,
    /// Current retransmission timeout, backoff included, milliseconds.
    pub rto_ms: u64,
    /// Smoothed round-trip time, milliseconds (0 before the first measurement).
    pub srtt_ms: u64,
}

impl AssociationStats {
    /// Counts one DATA chunk sent.
    pub fn inc_datas(&mut self) {
        self.n_datas += 1;
    }

    /// The number of DATA chunks sent.
    pub fn get_num_datas(&mut self) -> u64 {
        self.n_datas
    }

    /// Counts one SACK chunk received.
    pub fn inc_sacks(&mut self) {
        self.n_sacks += 1;
    }

    /// The number of SACK chunks received.
    pub fn get_num_sacks(&mut self) -> u64 {
        self.n_sacks
    }

    /// Counts one T3-rtx retransmission timeout.
    pub fn inc_t3timeouts(&mut self) {
        self.n_t3timeouts += 1;
    }

    /// The number of T3-rtx retransmission timeouts, a signal of loss or a stalled path.
    pub fn get_num_t3timeouts(&mut self) -> u64 {
        self.n_t3timeouts
    }

    /// Counts one delayed-acknowledgement timeout.
    pub fn inc_ack_timeouts(&mut self) {
        self.n_ack_timeouts += 1;
    }

    /// The number of delayed-acknowledgement timeouts.
    pub fn get_num_ack_timeouts(&mut self) -> u64 {
        self.n_ack_timeouts
    }

    /// Counts one fast retransmission.
    pub fn inc_fast_retrans(&mut self) {
        self.n_fast_retrans += 1;
    }

    /// The number of fast retransmissions, triggered by SACK gap reports rather than a timeout.
    pub fn get_num_fast_retrans(&mut self) -> u64 {
        self.n_fast_retrans
    }

    /// mixdog: the number of DATA chunks sent again, by fast retransmission or after a T3-rtx
    /// timeout. Counted where `nsent` grows past one.
    pub fn get_num_retransmits(&self) -> u64 {
        self.n_retransmits
    }

    pub(crate) fn inc_retransmits(&mut self) {
        self.n_retransmits += 1;
    }

    /// Zeroes every counter.
    pub fn reset(&mut self) {
        self.n_datas = 0;
        self.n_sacks = 0;
        self.n_t3timeouts = 0;
        self.n_ack_timeouts = 0;
        self.n_fast_retrans = 0;
        self.n_retransmits = 0;
    }
}
