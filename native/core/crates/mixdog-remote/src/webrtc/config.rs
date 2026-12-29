//! Values shared by the carrier and live-view peers: channel labels, buffer marks, ICE servers,
//! signalled candidates and the failure vocabulary reported to the owner of a connection.

use rtc::peer_connection::transport::RTCIceCandidateInit;

/// Reliable ordered channel carrying MXT kinds 1 and 2.
pub const TRANSPORT_CHANNEL_LABEL: &str = "mixdog-transport";
/// Reliable ordered channel on its own SCTP stream carrying MXT kind 3.
pub const TRANSPORT_CONTROL_CHANNEL_LABEL: &str = "mixdog-transport-control";
/// Phone → desktop live-view input channel (text messages).
pub const INPUT_CHANNEL_LABEL: &str = "mixdog-input";
/// A carrier drain to this many buffered bytes is reported as `Buffered`.
pub const BUFFER_LOW_BYTES: u32 = crate::transport::consts::BUFFER_LOW_BYTES as u32;
/// Messages that arrive before `Open` are held up to this many bytes; the receiver repairs
/// anything beyond it.
pub const BUFFER_HIGH_BYTES: usize = crate::transport::consts::BUFFER_HIGH_BYTES;
/// Longest failure detail forwarded to the owner.
pub const MAX_DETAIL_CHARS: usize = crate::transport::consts::MAX_DETAIL_CHARS;
pub const MAX_ICE_SERVERS: usize = 16;
pub const MAX_ICE_URLS: usize = 16;

/// One STUN/TURN server as signalled to both ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IceServer {
    pub urls: Vec<String>,
    pub username: Option<String>,
    pub credential: Option<String>,
}

/// Everything a peer connection needs besides its role. Both ends gather and try host, srflx,
/// prflx and relay candidates; ICE's pair priorities choose direct before TURN.
#[derive(Clone, Debug)]
pub struct PeerConfig {
    pub ice_servers: Vec<IceServer>,
    /// Local UDP bind addresses; a wildcard binds one socket per usable interface.
    pub udp_bind: Vec<String>,
    /// Gather loopback host candidates (same-machine peers).
    pub include_loopback: bool,
    #[cfg(test)]
    pub(crate) hooks: PeerHooks,
}

/// What a test puts in place of the machine, and what it reads back.
#[cfg(test)]
#[derive(Clone, Debug, Default)]
pub(crate) struct PeerHooks {
    /// The runtime the connection's driver runs on; `None` is the crate's Tokio runtime.
    pub runtime: Option<std::sync::Arc<dyn webrtc::runtime::Runtime>>,
    /// Opens and joins the mDNS socket in place of the machine (`peer::open_mdns_socket`).
    pub mdns_socket: Option<fn() -> std::io::Result<std::net::UdpSocket>>,
    /// The mDNS mode of every build, in order.
    pub builds: std::sync::Arc<std::sync::Mutex<Vec<rtc::ice::mdns::MulticastDnsMode>>>,
    /// Verifies `turns:` servers in place of the machine's roots (`peer::turn_tls`).
    pub turn_tls: Option<std::sync::Arc<rustls::ClientConfig>>,
    /// Initial UDP TURN retransmission interval (`None` keeps the library's 200 ms default).
    pub turn_rto: Option<std::time::Duration>,
    /// Reliable (TCP/TLS) TURN transaction timeout (`None` keeps RFC 8489 Ti, 39.5 s).
    pub turn_reliable_timeout: Option<std::time::Duration>,
    /// Holds the TURN transaction timeouts of the gate's transport kind until released.
    pub turn_timeout_gate: Option<std::sync::Arc<webrtc::peer_connection::TurnTimeoutGate>>,
    /// Receives each TURN gatherer's transport protocol once that gatherer reaches a terminal Allocate outcome.
    pub turn_gatherer_finished: Option<tokio::sync::mpsc::UnboundedSender<rtc::peer_connection::transport::RTCIceServerTransportProtocol>>,
    /// ICE `(disconnected_timeout, failed_timeout, keepalive_interval)` overrides (`Some(Duration::ZERO)` disables a timer).
    pub ice_timeouts: Option<(Option<std::time::Duration>, Option<std::time::Duration>, Option<std::time::Duration>)>,
    /// Gather relay candidates only, so a connection on one machine cannot open over a host pair.
    pub relay_only: bool,
    /// How long a relayed pair that answered is held back from nomination (`None` keeps the stack's 2 s).
    pub relay_acceptance_wait: Option<std::time::Duration>,
    /// How often an open carrier reads its pair's round trip and its SCTP counters (`None` keeps 2 s).
    pub stats_interval: Option<std::time::Duration>,
}

impl PeerConfig {
    pub fn new(ice_servers: Vec<IceServer>) -> Self {
        Self {
            ice_servers,
            udp_bind: vec!["0.0.0.0:0".to_owned()],
            include_loopback: false,
            #[cfg(test)]
            hooks: PeerHooks::default(),
        }
    }

    pub(crate) fn validate(&self) -> Result<(), PeerFault> {
        if self.ice_servers.len() > MAX_ICE_SERVERS {
            return Err(PeerFault::new(PeerFailure::ProtocolError, "too many ice servers"));
        }
        for server in &self.ice_servers {
            if server.urls.is_empty() || server.urls.len() > MAX_ICE_URLS {
                return Err(PeerFault::new(PeerFailure::ProtocolError, "ice server url count"));
            }
        }
        Ok(())
    }
}

/// `RTCIceCandidateInit` as it travels; `candidate == ""` is never produced, the end of
/// candidates is `Option::None` at the event level.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub candidate: String,
    pub sdp_mid: Option<String>,
    pub sdp_mline_index: Option<u16>,
    pub username_fragment: Option<String>,
}

impl Candidate {
    pub(crate) fn from_init(init: RTCIceCandidateInit) -> Self {
        Self { candidate: init.candidate, sdp_mid: init.sdp_mid, sdp_mline_index: init.sdp_mline_index, username_fragment: init.username_fragment }
    }

    pub(crate) fn into_init(self) -> RTCIceCandidateInit {
        RTCIceCandidateInit {
            candidate: self.candidate,
            sdp_mid: self.sdp_mid,
            sdp_mline_index: self.sdp_mline_index,
            username_fragment: self.username_fragment,
            ..Default::default()
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidateType {
    Host,
    Srflx,
    Prflx,
    Relay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelayProtocol {
    Udp,
    Tcp,
    Tls,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransportProtocol {
    Udp,
    Tcp,
}

/// Which path the selected pair settled on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CandidatePath {
    Direct,
    Relay,
}

/// The selected candidate pair. Reported only with both types known: a guessed type would
/// misstate the path.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CandidatePair {
    pub local_type: CandidateType,
    pub remote_type: CandidateType,
    /// `None` when the report names a transport that is neither.
    pub protocol: Option<TransportProtocol>,
    pub relay_protocol: Option<RelayProtocol>,
    pub current_round_trip_time_ms: Option<f64>,
    pub available_outgoing_bitrate: Option<f64>,
}

impl CandidatePair {
    /// `Relay` when either end is a TURN relay candidate, `Direct` otherwise.
    pub fn path(&self) -> CandidatePath {
        if self.local_type == CandidateType::Relay || self.remote_type == CandidateType::Relay { CandidatePath::Relay } else { CandidatePath::Direct }
    }
}

/// What the connection's SCTP association counted and its sender's congestion control holds, as last read: the desktop's
/// side of the path, so what it sent (and sent again) toward the phone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SctpStats {
    /// DATA chunks received from the phone.
    pub data_received: u64,
    /// DATA chunks sent again, by fast retransmission or after a retransmission timeout.
    pub retransmits: u64,
    pub fast_retransmits: u64,
    /// Retransmission (T3-rtx) timeouts: each one dropped the congestion window to one MTU.
    pub timeouts: u64,
    pub cwnd: u32,
    pub ssthresh: u32,
    /// The phone's receive window less what is in flight.
    pub rwnd: u32,
    pub rto_ms: u64,
    pub srtt_ms: u64,
    /// Bytes written to the association and not yet sent once.
    pub bytes_pending: usize,
    /// The congestion control the association's sender uses.
    pub control: rtc::sctp::CongestionControl,
    /// Bytes the phone acknowledged, and what the path was last measured to deliver, bytes per second.
    pub bytes_delivered: u64,
    pub delivery_rate: u64,
    /// How long anything was in flight, and how long of that nothing waited although more could have been sent.
    pub busy_ms: u64,
    pub dry_ms: u64,
}

impl SctpStats {
    pub(crate) fn read(stats: rtc::sctp::AssociationStats, congestion: rtc::sctp::Congestion) -> Self {
        let mut stats = stats;
        Self {
            data_received: stats.get_num_datas(),
            retransmits: stats.get_num_retransmits(),
            fast_retransmits: stats.get_num_fast_retrans(),
            timeouts: stats.get_num_t3timeouts(),
            cwnd: congestion.cwnd,
            ssthresh: congestion.ssthresh,
            rwnd: congestion.rwnd,
            rto_ms: congestion.rto_ms,
            srtt_ms: congestion.srtt_ms,
            bytes_pending: congestion.bytes_pending,
            control: congestion.control,
            bytes_delivered: congestion.bytes_delivered,
            delivery_rate: congestion.delivery_rate,
            busy_ms: congestion.busy.as_millis() as u64,
            dry_ms: congestion.dry.as_millis() as u64,
        }
    }

    /// What the sender finds the path to hold in a round trip: the threshold of the one control that measures it.
    pub(crate) fn capacity(&self) -> Option<u32> {
        (self.control == rtc::sctp::CongestionControl::DeliveryRate).then_some(self.ssthresh)
    }

    /// `sctp=rtx:…,fast-rtx:…,t3:…,cwnd:…,ssthresh:…,rwnd:…,rto-ms:…,srtt-ms:…,data-in:…,cc:…,delivered:…,rate:…,busy-ms:…,dry-ms:…`
    /// as a close line names it.
    pub fn field(stats: Option<&Self>) -> String {
        match stats {
            None => "sctp=-".to_owned(),
            Some(s) => format!(
                "sctp=rtx:{},fast-rtx:{},t3:{},cwnd:{},ssthresh:{},rwnd:{},rto-ms:{},srtt-ms:{},data-in:{},cc:{},delivered:{},rate:{},busy-ms:{},dry-ms:{}",
                s.retransmits,
                s.fast_retransmits,
                s.timeouts,
                s.cwnd,
                s.ssthresh,
                s.rwnd,
                s.rto_ms,
                s.srtt_ms,
                s.data_received,
                s.control.name(),
                s.bytes_delivered,
                s.delivery_rate,
                s.busy_ms,
                s.dry_ms
            ),
        }
    }
}

/// The DTLS certificate the transport negotiated; the owner compares it with the signalled
/// fingerprints before it trusts a byte from the peer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteCertificate {
    pub fingerprint: String,
    pub fingerprint_algorithm: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PeerFailure {
    IceFailed,
    DtlsFailed,
    ChannelFailed,
    ProtocolError,
    PeerHostUnavailable,
    /// The live view has no codec the phone can receive.
    Unsupported,
}

impl PeerFailure {
    pub const fn wire_name(self) -> &'static str {
        match self {
            Self::IceFailed => "ice-failed",
            Self::DtlsFailed => "dtls-failed",
            Self::ChannelFailed => "channel-failed",
            Self::ProtocolError => "protocol-error",
            Self::PeerHostUnavailable => "peer-host-unavailable",
            Self::Unsupported => "unsupported",
        }
    }
}

/// A connection ended: the reason and a bounded human detail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PeerFault {
    pub reason: PeerFailure,
    pub detail: Option<String>,
    /// The detail when it is this PC's own words: a log may show it, where any other detail can quote the phone's SDP.
    pub words: Option<&'static str>,
}

impl PeerFault {
    pub fn new(reason: PeerFailure, detail: impl AsRef<str>) -> Self {
        let detail: String = detail.as_ref().chars().take(MAX_DETAIL_CHARS).collect();
        Self { reason, detail: (!detail.is_empty()).then_some(detail), words: None }
    }

    pub fn own(reason: PeerFailure, words: &'static str) -> Self {
        Self { words: Some(words), ..Self::new(reason, words) }
    }

    pub fn bare(reason: PeerFailure) -> Self {
        Self { reason, detail: None, words: None }
    }
}

impl std::fmt::Display for PeerFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.reason.wire_name())?;
        if let Some(detail) = &self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

impl std::error::Error for PeerFault {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ice_server_bounds() {
        let server = IceServer { urls: vec!["stun:a".into()], username: None, credential: None };
        assert!(PeerConfig::new(vec![server.clone(); 16]).validate().is_ok());
        assert!(PeerConfig::new(vec![server.clone(); 17]).validate().is_err());
        let empty = IceServer { urls: vec![], ..server };
        assert!(PeerConfig::new(vec![empty]).validate().is_err());
    }
}
