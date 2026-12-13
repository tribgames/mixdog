//! One `RTCPeerConnection` and its event stream, shared by the carrier and the live view.
//!
//! The connection runs on the `webrtc` crate's driver (ICE with consent freshness, DTLS, SCTP,
//! SRTP). Path death is decided by that stack only: a `Failed` connection state (consent
//! expiry, DTLS or SCTP close) ends the connection; no stall timer watches an established path.
//! What is bounded here is the connection's own work: every awaited step of a connection runs
//! under its [`PeerBudget`], and coming up has [`SETUP_BUDGET`].

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use mixdog_rt::Scope;
use mixdog_rt::Scoped;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::peer_connection::configuration::RTCOfferOptions;
use rtc::peer_connection::transport::RTCIceServerTransportProtocol;
use rtc::statistics::stats::ice_candidate_pair::RTCIceCandidatePairStats;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use webrtc::peer_connection::MediaEngine;
use webrtc::peer_connection::PeerConnection;
use webrtc::peer_connection::PeerConnectionBuilder;
use webrtc::peer_connection::PeerConnectionEventHandler;
use webrtc::peer_connection::RTCBundlePolicy;
use webrtc::peer_connection::RTCConfigurationBuilder;
use webrtc::peer_connection::RTCIceCandidateType;
use webrtc::peer_connection::RTCIceConnectionState;
use webrtc::peer_connection::RTCIceServer;
use webrtc::peer_connection::RTCIceTransportPolicy;
use webrtc::peer_connection::RTCPeerConnectionIceEvent;
use webrtc::peer_connection::RTCPeerConnectionState;
use webrtc::peer_connection::RTCSessionDescription;
use webrtc::peer_connection::RTCStatsReport;
use webrtc::peer_connection::RTCStatsReportEntry;
use webrtc::peer_connection::Registry;
use webrtc::peer_connection::SettingEngineBuilder;
use webrtc::peer_connection::StatsSelector;

use super::config::Candidate;
use super::config::CandidatePair;
use super::config::CandidateType;
use super::config::PeerConfig;
use super::config::PeerFailure;
use super::config::PeerFault;
use super::config::RelayProtocol;
use super::config::RemoteCertificate;
use super::config::SctpStats;
use super::config::TransportProtocol;

/// Longest one step of a connection may take: the pong timeout of the keepalive schedule
/// (SPEC §4.9, H3). Each step is local work, so a step that long is a dead driver.
pub(crate) const STEP_BUDGET: Duration = Duration::from_secs(10);
/// Longest a connection may take to come up: the keepalive interval plus the pong timeout
/// (SPEC §4.9, H3).
pub(crate) const SETUP_BUDGET: Duration = Duration::from_secs(40);

/// The one bound on a connection's awaits: its owner dropping the handle (`close`) or
/// [`STEP_BUDGET`], whichever comes first.
#[derive(Clone, Default)]
pub(crate) struct PeerBudget {
    cancel: CancellationToken,
}

impl PeerBudget {
    /// Ends every step under this budget, and the helper tasks watching [`Self::token`].
    pub(crate) fn close(&self) {
        self.cancel.cancel();
    }

    pub(crate) fn token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    /// Runs `work`; when it outlasts the budget or the connection was closed, drops it and
    /// reports a fault naming `what`.
    pub(crate) async fn step<T>(&self, what: &'static str, work: impl Future<Output = T>) -> Result<T, PeerFault> {
        match Scope::new().cancel(&self.cancel).within(STEP_BUDGET).run(work).await {
            Scoped::Done(out) => Ok(out),
            Scoped::Cancelled => Err(PeerFault::new(PeerFailure::PeerHostUnavailable, "connection closed")),
            Scoped::DeadlineExceeded => Err(PeerFault::new(PeerFailure::PeerHostUnavailable, format!("{what} timed out"))),
        }
    }
}

/// Closes the connection. A budget of its own: the connection's is closed by the time this runs.
pub(crate) async fn close(pc: &Arc<dyn PeerConnection>) {
    let _ = PeerBudget::default().step("close", pc.close()).await;
}

/// What a connection reports while it is set up and while it lives.
#[derive(Debug)]
pub(crate) enum PeerEvent {
    /// A local candidate; `None` ends the gathering. `url` is set for relay candidates.
    Candidate {
        candidate: Option<Candidate>,
        relay_protocol: Option<RelayProtocol>,
        url: Option<String>,
    },
    /// DTLS is up. `remote_certificate` is what the transport negotiated.
    Connected {
        remote_certificate: Option<RemoteCertificate>,
    },
    Failed(PeerFault),
}

pub(crate) enum Raw {
    Candidate { candidate: Option<Candidate>, relay_protocol: Option<RelayProtocol>, url: Option<String> },
    State(RTCPeerConnectionState),
}

struct Handler {
    tx: mpsc::UnboundedSender<Raw>,
}

#[async_trait::async_trait]
impl PeerConnectionEventHandler for Handler {
    async fn on_ice_candidate(&self, event: RTCPeerConnectionIceEvent) {
        let Ok(init) = event.candidate.to_json() else {
            return;
        };
        let relay = event.candidate.typ == RTCIceCandidateType::Relay;
        let relay_protocol = if relay {
            Some(match event.candidate.relay_protocol {
                RTCIceServerTransportProtocol::Tcp => Some(RelayProtocol::Tcp),
                RTCIceServerTransportProtocol::Tls => Some(RelayProtocol::Tls),
                RTCIceServerTransportProtocol::Udp => Some(RelayProtocol::Udp),
                _ => None,
            })
        } else {
            None
        };
        let url = relay.then(|| Some(event.url.clone()).filter(|url| !url.is_empty()).or(event.candidate.url.clone())).flatten();
        let _ = self.tx.send(Raw::Candidate { candidate: Some(Candidate::from_init(init)), relay_protocol: relay_protocol.flatten(), url });
    }

    async fn on_ice_gathering_state_change(&self, state: webrtc::peer_connection::RTCIceGatheringState) {
        if state == webrtc::peer_connection::RTCIceGatheringState::Complete {
            let _ = self.tx.send(Raw::Candidate { candidate: None, relay_protocol: None, url: None });
        }
    }

    async fn on_ice_connection_state_change(&self, _state: RTCIceConnectionState) {}

    async fn on_connection_state_change(&self, state: RTCPeerConnectionState) {
        let _ = self.tx.send(Raw::State(state));
    }
}

/// The connection and the stream of its events.
pub(crate) struct Opened {
    pub pc: Arc<dyn PeerConnection>,
    pub events: PeerEvents,
}

pub(crate) struct PeerEvents {
    rx: mpsc::UnboundedReceiver<Raw>,
    pc: Arc<dyn PeerConnection>,
}

impl PeerEvents {
    /// The next raw event; `None` once the connection is gone. Cancel-safe, so it can sit in a
    /// `select!`; [`Self::resolve`] then runs in the branch body.
    pub(crate) async fn recv(&mut self) -> Option<Raw> {
        self.rx.recv().await
    }

    /// The reportable event of a raw one (`None` for states nobody reports).
    pub(crate) async fn resolve(&self, raw: Raw) -> Option<PeerEvent> {
        match raw {
            Raw::Candidate { candidate, relay_protocol, url } => Some(PeerEvent::Candidate { candidate, relay_protocol, url }),
            Raw::State(RTCPeerConnectionState::Connected) => Some(PeerEvent::Connected { remote_certificate: remote_certificate(self.pc.as_ref()).await }),
            Raw::State(RTCPeerConnectionState::Failed) => {
                let reason = if dtls_failed(self.pc.as_ref()).await { PeerFailure::DtlsFailed } else { PeerFailure::IceFailed };
                Some(PeerEvent::Failed(PeerFault::bare(reason)))
            }
            Raw::State(_) => None,
        }
    }
}

/// Media negotiation inputs of a live-view connection.
pub(crate) struct MediaSetup {
    pub engine: MediaEngine,
    pub registry: Registry,
}

/// A candidate the connection refuses (one of an earlier ICE generation) changes nothing; the
/// connection stands. `None` is the peer's end of candidates.
pub(crate) async fn add_candidate(pc: &dyn PeerConnection, candidate: Option<Candidate>) {
    if let Some(candidate) = candidate {
        let _ = pc.add_ice_candidate(candidate.into_init()).await;
    }
}

async fn report(pc: &dyn PeerConnection) -> RTCStatsReport {
    pc.get_stats(Instant::now(), StatsSelector::None).await
}

async fn dtls_failed(pc: &dyn PeerConnection) -> bool {
    use rtc::peer_connection::transport::RTCDtlsTransportState;
    report(pc).await.transport().is_some_and(|t| t.dtls_state == RTCDtlsTransportState::Failed)
}

pub(crate) async fn remote_certificate(pc: &dyn PeerConnection) -> Option<RemoteCertificate> {
    let report = report(pc).await;
    let transport = report.transport()?;
    match report.get(&transport.remote_certificate_id)? {
        RTCStatsReportEntry::Certificate(c) => {
            Some(RemoteCertificate { fingerprint: c.fingerprint.clone(), fingerprint_algorithm: c.fingerprint_algorithm.clone() })
        }
        _ => None,
    }
}

/// The selected candidate pair's entry of a report.
fn selected_entry(report: &RTCStatsReport) -> Option<&RTCIceCandidatePairStats> {
    let transport = report.transport()?;
    match report.get(&transport.selected_candidate_pair_id)? {
        RTCStatsReportEntry::IceCandidatePair(pair) => Some(pair),
        _ => None,
    }
}

/// The selected pair's latest round trip in milliseconds: `None` before a check of it was answered.
pub(crate) async fn selected_pair_rtt_ms(pc: &dyn PeerConnection) -> Option<f64> {
    selected_entry(&report(pc).await).and_then(round_trip_ms)
}

/// The SCTP association's counters and congestion state: `None` before the association exists.
pub(crate) async fn sctp_stats(pc: &dyn PeerConnection) -> Option<SctpStats> {
    let (stats, congestion) = pc.sctp().await?.association_stats().await.ok()??;
    Some(SctpStats::read(stats, congestion))
}

fn round_trip_ms(pair: &RTCIceCandidatePairStats) -> Option<f64> {
    (pair.current_round_trip_time > 0.0).then_some(pair.current_round_trip_time * 1_000.0)
}

/// The selected candidate pair, only when both candidate types are known.
pub(crate) async fn selected_pair(pc: &dyn PeerConnection) -> Option<CandidatePair> {
    let report = report(pc).await;
    let pair = selected_entry(&report)?;
    let candidate_type = |t: RTCIceCandidateType| match t {
        RTCIceCandidateType::Host => Some(CandidateType::Host),
        RTCIceCandidateType::Srflx => Some(CandidateType::Srflx),
        RTCIceCandidateType::Prflx => Some(CandidateType::Prflx),
        RTCIceCandidateType::Relay => Some(CandidateType::Relay),
        _ => None,
    };
    let RTCStatsReportEntry::LocalCandidate(local) = report.get(&format!("RTCLocalIceCandidate_{}", pair.local_candidate_id))? else {
        return None;
    };
    // A remote candidate the peer never signalled is absent from the report: the connectivity
    // check itself discovered it, which is a peer-reflexive candidate.
    let remote_type = match report.get(&format!("RTCRemoteIceCandidate_{}", pair.remote_candidate_id)) {
        Some(RTCStatsReportEntry::RemoteCandidate(remote)) => candidate_type(remote.candidate_type)?,
        None => CandidateType::Prflx,
        Some(_) => return None,
    };
    let local_type = candidate_type(local.candidate_type)?;
    Some(CandidatePair {
        local_type,
        remote_type,
        protocol: if local.protocol.eq_ignore_ascii_case("tcp") {
            Some(TransportProtocol::Tcp)
        } else if local.protocol.eq_ignore_ascii_case("udp") {
            Some(TransportProtocol::Udp)
        } else {
            None
        },
        relay_protocol: if local_type == CandidateType::Relay {
            match local.relay_protocol {
                RTCIceServerTransportProtocol::Tcp => Some(RelayProtocol::Tcp),
                RTCIceServerTransportProtocol::Tls => Some(RelayProtocol::Tls),
                RTCIceServerTransportProtocol::Udp => Some(RelayProtocol::Udp),
                _ => None,
            }
        } else {
            None
        },
        current_round_trip_time_ms: round_trip_ms(pair),
        available_outgoing_bitrate: (pair.available_outgoing_bitrate > 0.0).then_some(pair.available_outgoing_bitrate),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The open and join of the mDNS socket on a machine that allows it.
    fn allowed_mdns_join() -> std::io::Result<std::net::UdpSocket> {
        std::net::UdpSocket::bind("127.0.0.1:0")
    }

    #[tokio::test(start_paused = true)]
    async fn a_step_that_finishes_returns_its_value() {
        assert_eq!(PeerBudget::default().step("stats", async { 7 }).await.unwrap(), 7);
    }

    /// A machine that allows the mDNS socket builds the connection with `.local` resolution on.
    /// Only the mode is asserted: whether the driver's own join then succeeds is the machine's
    /// (this PC refuses it at times), so the build's outcome is not part of this test.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_machine_that_allows_the_mdns_socket_builds_with_mdns_resolution_on() {
        let mut config = PeerConfig::new(vec![]);
        config.udp_bind = vec!["127.0.0.1:0".to_owned()];
        config.hooks.mdns_socket = Some(allowed_mdns_join);
        let _built = mixdog_rt::time::timeout(Duration::from_secs(20), open(&config, None)).await.expect("the open answers within the test bound");
        assert_eq!(*config.hooks.builds.lock().unwrap(), vec![MulticastDnsMode::QueryOnly], "one build, with mDNS resolution on");
    }
    #[tokio::test(start_paused = true)]
    async fn a_step_that_never_finishes_ends_at_the_budget() {
        let started = tokio::time::Instant::now();
        let fault = PeerBudget::default().step("create offer", std::future::pending::<()>()).await.unwrap_err();
        assert_eq!(started.elapsed(), STEP_BUDGET);
        assert_eq!(fault.reason, PeerFailure::PeerHostUnavailable);
        assert_eq!(fault.detail.as_deref(), Some("create offer timed out"));
    }
    #[tokio::test(start_paused = true)]
    async fn closing_the_budget_ends_a_pending_step_at_once() {
        let budget = PeerBudget::default();
        budget.close();
        let started = tokio::time::Instant::now();
        let fault = budget.step("apply answer", std::future::pending::<()>()).await.unwrap_err();
        assert_eq!(started.elapsed(), Duration::ZERO);
        assert_eq!(fault.detail.as_deref(), Some("connection closed"));
    }
}

pub(crate) async fn open(config: &PeerConfig, media: Option<MediaSetup>) -> Result<Opened, PeerFault> {
    config.validate()?;
    let mdns = mdns_mode(config);
    #[cfg(test)]
    config.hooks.builds.lock().unwrap().push(mdns);
    let (tx, rx) = mpsc::unbounded_channel();
    let pc = build(config, media, mdns, tx).await.map_err(|e| PeerFault::new(PeerFailure::PeerHostUnavailable, e.to_string()))?;
    Ok(Opened { events: PeerEvents { rx, pc: Arc::clone(&pc) }, pc })
}

/// Whether this machine lets a connection resolve a peer's mDNS `.local` candidates.
///
/// With mDNS on, the crate's driver opens and joins one multicast socket
/// (`MulticastSocket::new().into_std()`: bind `0.0.0.0:5353`, join 224.0.0.251 on the interface
/// the system routes multicast to, rtc-mdns `socket.rs:171-209`) and fails the whole build when
/// the machine refuses it: a Windows whose multicast route leads to an adapter without a usable
/// address answers the join with `WSAEHOSTUNREACH` (os error 10065). That refusal reaches
/// `build` only as `Error::Other(text)` (webrtc `driver.rs:645` `?`, `:741`), the same shape as
/// any other transport failure, so it cannot be told apart there. The same socket is therefore
/// opened and joined here first, with the same options, and closed again before the build;
/// mDNS is left off only when this machine refuses it. Node's peer is Chromium's
/// `RTCPeerConnection` (`remote-transport-peer.ts:728`, `remote-webrtc-sender/main.ts:173-177`),
/// which comes up whatever mDNS can do and only leaves such a name unresolved (Node accepts
/// `.local` candidates, `shared/remote-webrtc.ts:1003-1011`).
fn mdns_mode(config: &PeerConfig) -> MulticastDnsMode {
    match open_mdns_socket(config) {
        // Closed here, before the driver binds the same port.
        Ok(socket) => {
            drop(socket);
            MulticastDnsMode::QueryOnly
        }
        Err(error) => {
            tracing::warn!("mixdog remote: this machine refuses the mDNS socket ({error}); the peer connection runs without resolving .local candidates");
            MulticastDnsMode::Disabled
        }
    }
}
fn open_mdns_socket(config: &PeerConfig) -> std::io::Result<std::net::UdpSocket> {
    #[cfg(test)]
    if let Some(open) = config.hooks.mdns_socket {
        return open();
    }
    let _ = config;
    rtc::mdns::MulticastSocket::new().into_std()
}
/// How often the agent looks at its pairs while it connects: it checks the ones still unanswered and nominates the best
/// answered one. 50 ms is RFC 8445's interval between checks (§14.2); the stack's own tick is 200 ms.
const ICE_CHECK_INTERVAL: Duration = Duration::from_millis(50);
/// Checks of one pair before it is given up: the stack's own 1.4 s of trying (7 checks of 200 ms) at this tick.
const ICE_BINDING_REQUESTS: u16 = 28;
/// A pair is nominated once it answered, whatever kind the phone's address is. The stack holds a pair whose remote
/// address it learned from the phone's own check (before the phone's candidate arrived over the relay) for a second
/// from the answer, and one through the phone's NAT for half a second, in case a better kind answers; the relay
/// carries the session meanwhile. A relayed (TURN) pair keeps its two seconds: it runs through the relay's host and
/// buys nothing over it.
const ICE_REFLEXIVE_ACCEPTANCE_WAIT: Duration = Duration::ZERO;

async fn build(
    config: &PeerConfig,
    media: Option<MediaSetup>,
    mdns: MulticastDnsMode,
    tx: mpsc::UnboundedSender<Raw>,
) -> Result<Arc<dyn PeerConnection>, webrtc::error::Error> {
    let ice_servers = config
        .ice_servers
        .iter()
        .map(|server| RTCIceServer {
            urls: server.urls.clone(),
            username: server.username.clone().unwrap_or_default(),
            credential: server.credential.clone().unwrap_or_default(),
        })
        .collect();
    let policy = RTCIceTransportPolicy::All;
    #[cfg(test)]
    let policy = if config.hooks.relay_only { RTCIceTransportPolicy::Relay } else { policy };
    let rtc_config =
        RTCConfigurationBuilder::new().with_ice_servers(ice_servers).with_ice_transport_policy(policy).with_bundle_policy(RTCBundlePolicy::MaxBundle).build();
    let settings = SettingEngineBuilder::new()
        .with_include_loopback_candidate(config.include_loopback)
        .with_multicast_dns_mode(mdns)
        .with_ice_connection_attempts(Some(ICE_CHECK_INTERVAL), Some(ICE_BINDING_REQUESTS))
        .with_srflx_acceptance_min_wait(Some(ICE_REFLEXIVE_ACCEPTANCE_WAIT))
        .with_prflx_acceptance_min_wait(Some(ICE_REFLEXIVE_ACCEPTANCE_WAIT));
    #[cfg(test)]
    let settings = if let Some((disconnected, failed, keepalive)) = config.hooks.ice_timeouts {
        settings.with_ice_timeouts(disconnected, failed, keepalive)
    } else {
        settings
    };
    let settings = settings.build();
    let mut builder = PeerConnectionBuilder::new()
        .with_configuration(rtc_config)
        .with_setting_engine(settings)
        .with_handler(Arc::new(Handler { tx }))
        .with_udp_addrs(config.udp_bind.clone());
    if let Some(media) = media {
        builder = builder.with_media_engine(media.engine).with_interceptor_registry(media.registry);
    }
    if let Some(tls) = turn_tls(config).await {
        builder = builder.with_turn_tls_config(tls);
    }
    #[cfg(test)]
    if let Some(rto) = config.hooks.turn_rto {
        builder = builder.with_turn_rto(rto);
    }
    #[cfg(test)]
    if let Some(timeout) = config.hooks.turn_reliable_timeout {
        builder = builder.with_turn_reliable_transaction_timeout(timeout);
    }
    #[cfg(test)]
    if let Some(gate) = &config.hooks.turn_timeout_gate {
        builder = builder.with_turn_timeout_gate(Arc::clone(gate));
    }
    #[cfg(test)]
    if let Some(tx) = &config.hooks.turn_gatherer_finished {
        let tx = tx.clone();
        builder = builder.with_on_turn_gatherer_finished(Arc::new(move |protocol| {
            let _ = tx.send(protocol);
        }));
    }
    #[cfg(test)]
    if let Some(runtime) = &config.hooks.runtime {
        builder = builder.with_runtime(Arc::clone(runtime));
    }
    Ok(Arc::new(builder.build().await?))
}

/// How a `turns:` server is verified, when the connection is offered one: against the bundled roots and the system's,
/// as the workspace's other TLS clients, by the url's host name. Read once per process, by the first connection
/// offered such a server.
///
/// Reading the system's roots is blocking work (the store is enumerated and every certificate parsed), so it runs
/// on a thread of its own: one for the process, started by the first caller. Every caller waits for that one
/// thread, under its own step's budget, so a read that stalls holds one thread however many connections are tried
/// meanwhile, and a step that gave up leaves the roots for the next. `None` when the thread could not be started:
/// a `turns:` server is then not reached at all.
async fn turn_tls(config: &PeerConfig) -> Option<Arc<rustls::ClientConfig>> {
    type Loaded = tokio::sync::watch::Receiver<Option<Arc<rustls::ClientConfig>>>;
    static MACHINE: std::sync::OnceLock<Loaded> = std::sync::OnceLock::new();
    if !config.ice_servers.iter().flat_map(|server| &server.urls).any(|url| url.starts_with("turns:")) {
        return None;
    }
    #[cfg(test)]
    if let Some(tls) = &config.hooks.turn_tls {
        return Some(Arc::clone(tls));
    }
    let mut loaded = MACHINE
        .get_or_init(|| {
            let (done, loaded) = tokio::sync::watch::channel(None);
            // A thread that does not start drops `done`, which ends every wait with `None`.
            let _ = std::thread::Builder::new().name("turn-tls-roots".to_owned()).spawn(move || done.send_replace(Some(machine_tls())));
            loaded
        })
        .clone();
    loaded.wait_for(Option::is_some).await.ok().and_then(|tls| tls.clone())
}

fn machine_tls() -> Arc<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    for certificate in rustls_native_certs::load_native_certs().certs {
        // A system certificate this library cannot parse is skipped: the rest still verify.
        let _ = roots.add(certificate);
    }
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("the ring provider supports the default protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    Arc::new(tls)
}
/// The first offer, or an ICE restart on the same connection. Returns the local SDP.
pub(crate) async fn make_offer(pc: &dyn PeerConnection, ice_restart: bool) -> Result<String, PeerFault> {
    let options = ice_restart.then_some(RTCOfferOptions { ice_restart: true });
    let protocol = |e: webrtc::error::Error| PeerFault::new(PeerFailure::ProtocolError, e.to_string());
    let offer = pc.create_offer(options).await.map_err(protocol)?;
    pc.set_local_description(offer.clone()).await.map_err(protocol)?;
    let local = pc.local_description().await;
    Ok(local.map_or(offer.sdp, |description| description.sdp))
}
pub(crate) async fn apply_answer(pc: &dyn PeerConnection, sdp: String) -> Result<(), PeerFault> {
    let protocol = |e: webrtc::error::Error| PeerFault::new(PeerFailure::ProtocolError, e.to_string());
    let answer = RTCSessionDescription::answer(sdp).map_err(protocol)?;
    pc.set_remote_description(answer).await.map_err(protocol)
}
