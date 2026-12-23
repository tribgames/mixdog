//! Which pair the desktop's ICE agent settles on when the direct way to the phone opens late: two agents over a wire under
//! the test's own clock, no socket and no wait. The phone has a relay address besides its own, as one with a TURN allocation.

use std::collections::HashSet;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use bytes::BytesMut;
use rtc::ice::Agent;
use rtc::ice::AgentConfig;
use rtc::ice::Event;
use rtc::ice::candidate::Candidate;
use rtc::ice::candidate::CandidateConfig;
use rtc::ice::candidate::CandidateType;
use rtc::ice::candidate::candidate_host::CandidateHostConfig;
use rtc::ice::candidate::candidate_relay::CandidateRelayConfig;
use rtc::ice::mdns::MulticastDnsMode;
use rtc::ice::state::ConnectionState;
use rtc::sansio::Protocol;
use rtc::shared::TaggedBytesMut;
use rtc::shared::TransportContext;
use rtc::shared::TransportProtocol;
use rtc::stun::attributes::ATTR_USE_CANDIDATE;
use rtc::stun::message::CLASS_REQUEST;
use rtc::stun::message::Message as StunMessage;

const DESKTOP: &str = "192.168.0.2:4000";
const PHONE: &str = "192.168.0.3:5000";
const PHONE_RELAY: &str = "203.0.113.9:6000";
const DESKTOP_RELAY: &str = "203.0.113.8:7000";
/// One way through a relay's host, and on the LAN.
const RELAY_MS: u64 = 150;
const LAN_MS: u64 = 5;
const STEP: Duration = Duration::from_millis(5);

fn address(text: &str) -> SocketAddr {
    text.parse().expect("an address")
}

fn base(text: &str) -> CandidateConfig {
    let addr = address(text);
    CandidateConfig { network: "udp".to_owned(), address: addr.ip().to_string(), port: addr.port(), component: 1, ..Default::default() }
}

fn host(text: &str) -> Candidate {
    CandidateHostConfig { base_config: base(text), ..Default::default() }.new_candidate_host().expect("a host candidate")
}

/// The relayed address `text` that `of` was allocated.
fn relay(text: &str, of: &str) -> Candidate {
    let of = address(of);
    CandidateRelayConfig { base_config: base(text), rel_addr: of.ip().to_string(), rel_port: of.port(), url: None }
        .new_candidate_relay()
        .expect("a relay candidate")
}

struct Datagram {
    arrives: Instant,
    to_phone: bool,
    transport: TransportContext,
    message: BytesMut,
}

struct Link {
    now: Instant,
    started: Instant,
    desktop: Agent,
    phone: Agent,
    wire: Vec<Datagram>,
    /// Whether a datagram between the two hosts arrives.
    direct: bool,
    /// Whether one that nominates the direct pair is lost all the same.
    loses_nominations: bool,
    /// Whether what the desktop sends to the phone's own address is lost all the same, and the phone's own datagrams arrive.
    one_way: bool,
    /// The last check the phone sent from its own address.
    phone_check: Option<BytesMut>,
    /// Checks the desktop sent to an address without a relay on the way, and when.
    direct_checks: Vec<(Duration, SocketAddr)>,
    /// When it nominated such a pair.
    nominations: Vec<Duration>,
    /// The remote candidate of each selection the desktop's agent reported, and when.
    selected: Vec<(CandidateType, SocketAddr, Duration)>,
    states: Vec<ConnectionState>,
}

impl Link {
    /// The desktop as `peer::build` sets it up, the phone checking its pairs for as long as it has none, as a browser does.
    /// `relayed` gives the phone its relay address; `named` are its candidates the desktop has from the start. The hosts do not
    /// reach each other yet.
    fn new(relayed: bool, named: &[Candidate]) -> Self {
        let now = Instant::now();
        let agent = |config: AgentConfig| Agent::new(now, Arc::new(config), rtc::crypto::default_provider().expect("a crypto provider")).expect("an agent");
        let mut desktop = agent(AgentConfig {
            check_interval: Duration::from_millis(50),
            max_binding_requests: Some(40),
            srflx_acceptance_min_wait: Some(Duration::ZERO),
            prflx_acceptance_min_wait: Some(Duration::ZERO),
            ..Default::default()
        });
        let mut phone = agent(AgentConfig { max_binding_requests: Some(u16::MAX), ..Default::default() });
        desktop.add_local_candidate(host(DESKTOP)).unwrap();
        phone.add_local_candidate(host(PHONE)).unwrap();
        if relayed {
            phone.add_local_candidate(relay(PHONE_RELAY, PHONE)).unwrap();
        }
        phone.add_remote_candidate(host(DESKTOP)).unwrap();
        for candidate in named {
            desktop.add_remote_candidate(candidate.clone()).unwrap();
        }
        let (desktops, phones) = (desktop.get_local_credentials().clone(), phone.get_local_credentials().clone());
        desktop.start_connectivity_checks(now, true, phones.ufrag, phones.pwd).unwrap();
        phone.start_connectivity_checks(now, false, desktops.ufrag, desktops.pwd).unwrap();
        Self {
            now,
            started: now,
            desktop,
            phone,
            wire: Vec::new(),
            direct: false,
            loses_nominations: false,
            one_way: false,
            phone_check: None,
            direct_checks: Vec::new(),
            nominations: Vec::new(),
            selected: Vec::new(),
            states: Vec::new(),
        }
    }

    fn step(&mut self) {
        self.now += STEP;
        let now = self.now;
        for sent in self.wire.extract_if(.., |sent| sent.arrives <= now).collect::<Vec<_>>() {
            let agent = if sent.to_phone { &mut self.phone } else { &mut self.desktop };
            let _ = agent.handle_read(TaggedBytesMut { now, transport: sent.transport, message: sent.message });
        }
        for to_phone in [true, false] {
            let agent = if to_phone { &mut self.desktop } else { &mut self.phone };
            if agent.poll_timeout().is_some_and(|due| due <= now) {
                agent.handle_timeout(now).unwrap();
            }
            while let Some(sent) = agent.poll_write() {
                let (from, to) = (sent.transport.local_addr, sent.transport.peer_addr);
                let relayed = [from, to].iter().any(|end| [PHONE_RELAY, DESKTOP_RELAY].map(address).contains(end));
                let mut stun = StunMessage::new();
                stun.raw = sent.message.to_vec();
                stun.decode().expect("a STUN message");
                let mut lost = to_phone && !relayed && self.one_way;
                if to_phone && !relayed && stun.typ.class == CLASS_REQUEST {
                    if stun.contains(ATTR_USE_CANDIDATE) {
                        self.nominations.push(now - self.started);
                        lost |= self.loses_nominations;
                    } else {
                        self.direct_checks.push((now - self.started, to));
                    }
                }
                if !to_phone && !relayed && stun.typ.class == CLASS_REQUEST {
                    self.phone_check = Some(sent.message.clone());
                }
                if relayed || self.direct && !lost && [PHONE, DESKTOP].map(address).contains(&to) {
                    let transport = TransportContext { local_addr: to, peer_addr: from, ecn: None, transport_protocol: TransportProtocol::UDP };
                    let arrives = now + Duration::from_millis(if relayed { RELAY_MS } else { LAN_MS });
                    self.wire.push(Datagram { arrives, to_phone, transport, message: sent.message });
                }
            }
        }
        while let Some(reported) = self.desktop.poll_event() {
            match reported.event {
                Event::SelectedCandidatePairChange(_, remote) => self.selected.push((remote.candidate_type(), remote.addr(), now - self.started)),
                Event::ConnectionStateChange(state) => self.states.push(state),
                _ => {}
            }
        }
    }

    fn run(&mut self, time: Duration) {
        let until = self.now + time;
        while self.now < until {
            self.step();
        }
    }

    /// The remote address of the desktop's selected pair.
    fn on(&self) -> Option<SocketAddr> {
        self.desktop.get_selected_candidate_pair().map(|(_, remote)| remote.addr())
    }

    /// Until the desktop has a pair, which runs through a relay; when that was, since the start.
    fn until_relayed(&mut self) -> Duration {
        while self.selected.is_empty() {
            assert!(self.now - self.started < Duration::from_secs(5), "no pair");
            self.step();
        }
        let (local, remote) = self.desktop.get_selected_candidate_pair().expect("the pair");
        assert!([local, remote].iter().any(|end| end.candidate_type() == CandidateType::Relay), "{:?}", self.selected);
        self.selected[0].2
    }

    /// How long until the desktop's pair is the one to the phone's own address, within `bound`.
    fn until_direct(&mut self, bound: Duration) -> Duration {
        let from = self.now;
        while self.on() != Some(address(PHONE)) {
            assert!(self.now - from < bound, "after {bound:?} the desktop is on {:?}, selections {:?}", self.on(), self.selected);
            self.step();
        }
        self.now - from
    }

    /// The session came up over TURN and never went down since.
    fn assert_never_interrupted(&self) {
        assert_eq!(self.states, [ConnectionState::Checking, ConnectionState::Connected], "{:?}", self.selected);
    }
}

/// The two could not reach each other while the relayed pair was chosen (the phone's radio was still waking, say), and can since:
/// the desktop leaves the relayed pair for the direct one within about a second, with the connection up all along. The phone does
/// not help: its own agent has a pair and checks no other.
#[test]
fn a_connection_that_came_up_on_turn_moves_to_the_direct_pair_once_it_works() {
    let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
    link.run(Duration::from_secs(5));
    assert_eq!(link.on(), Some(address(PHONE_RELAY)), "only the relayed pair answered");
    assert_eq!(link.states, [ConnectionState::Checking, ConnectionState::Connected]);

    link.direct = true;
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(1_300), "it took {took:?}");
    link.run(Duration::from_secs(60));
    assert_eq!(link.on(), Some(address(PHONE)), "and stays there");
    assert_eq!(link.selected.len(), 2, "one move: {:?}", link.selected);
    link.assert_never_interrupted();
}

/// The phone's own address reaches the desktop only after the relayed pair was chosen (it was signaled behind other traffic):
/// checked at once, chosen as soon as it answers.
#[test]
fn a_candidate_that_comes_after_turn_was_chosen_is_checked_at_once() {
    let mut link = Link::new(true, &[relay(PHONE_RELAY, PHONE)]);
    link.run(Duration::from_secs(4));
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));

    link.direct = true;
    link.desktop.add_remote_candidate(host(PHONE)).unwrap();
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(300), "it took {took:?}");
    link.assert_never_interrupted();
}

/// Two networks with no direct way between them: the connection stays on TURN, on the one selection it made. The desktop looks for a
/// direct way each second for ten seconds, then half as often each time, and after 136 s no more.
#[test]
fn a_phone_that_cannot_be_reached_directly_stays_on_turn_and_is_soon_left_alone() {
    let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
    let chosen = link.until_relayed();
    link.run(Duration::from_secs(600));
    let checks: Vec<Duration> = link.direct_checks.iter().map(|(at, _)| *at).filter(|at| *at >= chosen).collect();
    let seconds: Vec<u64> = checks.iter().map(|at| (*at - checks[0]).as_millis().div_ceil(1_000) as u64).collect();
    assert_eq!(seconds, [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 12, 16, 24, 40, 72, 136]);
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));
    assert_eq!(link.selected.len(), 1, "{:?}", link.selected);
    link.assert_never_interrupted();
}

/// The direct way opens at any time in those 136 s: within about a second while the desktop looks each second, and later at its next
/// look, before as much time again has passed.
#[test]
fn a_direct_way_that_opens_later_is_found_before_as_much_time_again_has_passed() {
    for opens in [1, 9, 13, 25, 41, 73, 135].map(Duration::from_secs) {
        let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
        link.until_relayed();
        link.run(opens);
        link.direct = true;
        let took = link.until_direct(Duration::from_secs(70));
        assert!(took <= opens.max(Duration::from_millis(1_300)), "open after {opens:?}, it took {took:?}");
        link.assert_never_interrupted();
    }
}

/// Once the desktop has stopped looking, the phone's own check on the pair is answered with one of the desktop's.
#[test]
fn a_pair_nobody_looks_at_any_more_is_checked_again_when_the_phones_check_arrives_on_it() {
    let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
    link.run(Duration::from_secs(300));
    link.direct = true;
    link.run(Duration::from_secs(60));
    assert_eq!(link.on(), Some(address(PHONE_RELAY)), "nobody looks");

    let desktops = link.desktop.get_local_credentials().clone();
    link.phone.apply_restart(link.now, true).unwrap();
    link.phone.add_remote_candidate(host(DESKTOP)).unwrap();
    link.phone.start_connectivity_checks(link.now, false, desktops.ufrag, desktops.pwd).unwrap();
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(500), "it took {took:?}");
    link.assert_never_interrupted();
}

/// The phone's checks arrive, five a second, and nothing sent back does: the desktop checks the pair in return at most once a second,
/// and once they end it is as done with the pair as before.
#[test]
fn checks_that_cannot_be_answered_bring_at_most_one_a_second_and_start_nothing_again() {
    let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
    link.run(Duration::from_secs(300));
    let check = link.phone_check.clone().expect("the phone checked the pair");
    let transport = TransportContext { local_addr: address(DESKTOP), peer_addr: address(PHONE), ecn: None, transport_protocol: TransportProtocol::UDP };
    (link.direct, link.one_way) = (true, true);
    let before = link.direct_checks.len();
    for _ in 0..300 {
        link.wire.push(Datagram { arrives: link.now, to_phone: false, transport, message: check.clone() });
        link.run(Duration::from_millis(200));
    }
    let returned = link.direct_checks.len() - before;
    assert!((55..=61).contains(&returned), "{returned} checks in a minute");

    link.run(Duration::from_secs(200));
    assert_eq!(link.direct_checks.len() - before, returned, "none once the phone's end");
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));
    link.assert_never_interrupted();
}

/// A new address of the phone is checked too once the desktop has stopped looking, that address alone.
#[test]
fn a_new_address_is_looked_at_and_starts_nothing_again_for_the_others() {
    const GONE: &str = "10.0.0.9:5000";
    let mut link = Link::new(true, &[host(GONE), relay(PHONE_RELAY, PHONE)]);
    link.run(Duration::from_secs(300));
    let to_gone = |link: &Link| link.direct_checks.iter().filter(|(_, to)| *to == address(GONE)).count();
    let before = to_gone(&link);

    link.direct = true;
    link.run(Duration::from_secs(60));
    link.desktop.add_remote_candidate(host(PHONE)).unwrap();
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(300), "it took {took:?}");
    assert_eq!(to_gone(&link), before);
    link.assert_never_interrupted();
}

/// A pair whose checks are answered and whose nomination never is: nominated again only as often as it is checked, and as long.
#[test]
fn a_pair_that_never_answers_its_nomination_is_nominated_no_more_often_than_it_is_checked() {
    let mut link = Link::new(true, &[host(PHONE), relay(PHONE_RELAY, PHONE)]);
    link.until_relayed();
    link.loses_nominations = true;
    link.direct = true;
    let opened = link.now - link.started;
    link.run(Duration::from_secs(600));
    assert!((2..=18).contains(&link.nominations.len()), "{} nominations", link.nominations.len());
    let last = *link.nominations.last().expect("a nomination") - opened;
    assert!(last <= Duration::from_secs(140), "the last after {last:?}");
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));
    assert_eq!(link.selected.len(), 1, "{:?}", link.selected);
    link.assert_never_interrupted();
}

/// A peer that names one address after another: the desktop takes as many as a phone can have and ignores the rest, and the
/// connection stands.
#[test]
fn addresses_past_what_a_phone_can_have_are_ignored() {
    let mut link = Link::new(true, &[relay(PHONE_RELAY, PHONE)]);
    for n in 0..200 {
        link.desktop.add_remote_candidate(host(&format!("10.0.{}.{}:5000", n / 100, n % 100 + 1))).unwrap();
    }
    link.run(Duration::from_secs(10));
    let named: HashSet<SocketAddr> = link.direct_checks.iter().map(|(_, to)| *to).collect();
    assert_eq!(named.len(), 31, "32 with the relay's");
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));
    link.assert_never_interrupted();
}

/// The names it still has to look up count like addresses.
#[test]
fn names_past_what_a_phone_can_have_are_not_looked_up() {
    let now = Instant::now();
    let config = AgentConfig { multicast_dns_mode: MulticastDnsMode::QueryOnly, ..Default::default() };
    let mut desktop = Agent::new(now, Arc::new(config), rtc::crypto::default_provider().expect("a crypto provider")).expect("an agent");
    for n in 0..200 {
        let base_config = CandidateConfig { address: format!("phone-{n}.local"), ..base(PHONE) };
        let named = CandidateHostConfig { base_config, ..Default::default() }.new_candidate_host().expect("a host candidate");
        desktop.add_remote_candidate(named).unwrap();
    }
    desktop.handle_timeout(now).unwrap();
    assert_eq!(std::iter::from_fn(|| desktop.poll_write()).count(), 32);
}

/// The desktop's own TURN connection is lost under the selected pair, with a direct pair that was checked and never answered beside
/// it: nothing is left to try, so the connection fails now and not when the failure deadline runs out (30 s).
#[test]
fn a_lost_turn_connection_fails_at_once_beside_a_direct_pair_that_never_answered() {
    for kept in [Duration::from_millis(300), Duration::from_secs(5), Duration::from_secs(300)] {
        let mut link = Link::new(false, &[host(PHONE)]);
        link.desktop.add_local_candidate(relay(DESKTOP_RELAY, DESKTOP)).unwrap();
        link.until_relayed();
        link.run(kept);
        assert_eq!(link.states, [ConnectionState::Checking, ConnectionState::Connected]);
        assert!(link.desktop.remove_local_candidate(link.now, CandidateType::Relay, address(DESKTOP_RELAY), false), "the candidate is known");
        link.step();
        assert_eq!(link.states.last(), Some(&ConnectionState::Failed), "kept {kept:?}");
    }
}

/// A phone without a relay address, out of reach until after the desktop gave its one pair up: the phone's own check then arrives
/// on that pair, which is checked and chosen instead of only answered.
#[test]
fn a_pair_that_was_given_up_is_checked_again_when_the_phones_check_arrives_on_it() {
    let mut link = Link::new(false, &[host(PHONE)]);
    link.run(Duration::from_secs(4));
    let given_up = link.direct_checks.len();
    link.run(Duration::from_secs(1));
    assert_eq!((link.on(), link.direct_checks.len()), (None, given_up), "the pair is given up");

    link.direct = true;
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(500), "it took {took:?}");
}

/// The phone's check came through its relay before that address was signaled, so the desktop took it for a direct one and chose it
/// at once. Once the phone names it as its relay, the pair is left like any relayed one.
#[test]
fn a_relayed_address_learned_from_the_phones_own_check_is_left_too() {
    let mut link = Link::new(true, &[]);
    link.run(Duration::from_secs(1));
    assert_eq!(link.on(), Some(address(PHONE_RELAY)));
    assert_eq!(link.selected[0].0, CandidateType::PeerReflexive);

    link.desktop.add_remote_candidate(relay(PHONE_RELAY, PHONE)).unwrap();
    link.desktop.add_remote_candidate(host(PHONE)).unwrap();
    link.run(Duration::from_secs(2));
    link.direct = true;
    let took = link.until_direct(Duration::from_secs(3));
    assert!(took <= Duration::from_millis(1_300), "it took {took:?}");
    link.assert_never_interrupted();
}
