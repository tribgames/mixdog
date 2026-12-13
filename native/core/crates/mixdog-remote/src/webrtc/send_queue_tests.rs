//! The SCTP association's send queue across streams, as the carrier's two channels use it: two associations driven
//! sans-I/O on a virtual clock over a lossless path, so what goes on the wire first is decided by the queue alone.

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use bytes::Bytes;
use rtc::sctp::Association;
use rtc::sctp::AssociationHandle;
use rtc::sctp::ClientConfig;
use rtc::sctp::DatagramEvent;
use rtc::sctp::Endpoint;
use rtc::sctp::EndpointConfig;
use rtc::sctp::Payload;
use rtc::sctp::PayloadProtocolIdentifier;
use rtc::sctp::ServerConfig;
use rtc::sctp::TransportConfig;
use rtc::shared::TransportProtocol;

use crate::transport::consts::MAX_MESSAGE_BYTES;

const ONE_WAY: Duration = Duration::from_millis(20);
const APP: u16 = 0;
const CONTROL: u16 = 1;
/// More virtual-clock steps than any exchange here takes; past it the test fails instead of spinning.
const STEP_BOUND: usize = 100_000;

struct End {
    endpoint: Endpoint,
    addr: SocketAddr,
    association: Option<(AssociationHandle, Association)>,
    /// Datagrams on their way to this end, with the instant each arrives.
    inbound: VecDeque<(Instant, Bytes)>,
}

impl End {
    fn new(addr: SocketAddr, server: Option<Arc<ServerConfig>>) -> Self {
        Self {
            endpoint: Endpoint::new(addr, TransportProtocol::UDP, Arc::new(EndpointConfig::default()), server),
            addr,
            association: None,
            inbound: VecDeque::new(),
        }
    }

    /// Takes what arrived by `now`, fires the timers due and returns the datagrams the association sends.
    fn step(&mut self, now: Instant, remote: SocketAddr) -> Vec<Bytes> {
        while self.inbound.front().is_some_and(|(at, _)| *at <= now) {
            let (at, datagram) = self.inbound.pop_front().unwrap();
            match self.endpoint.handle(at, remote, None, datagram) {
                Some((handle, DatagramEvent::NewAssociation(association))) => self.association = Some((handle, association)),
                Some((_, DatagramEvent::AssociationEvent(event))) => self.association.as_mut().unwrap().1.handle_event(event),
                _ => {}
            }
        }
        let mut sent = Vec::new();
        let Some((handle, association)) = self.association.as_mut() else { return sent };
        if association.poll_timeout().is_some_and(|at| at <= now) {
            association.handle_timeout(now);
        }
        while let Some(event) = association.poll_endpoint_event() {
            self.endpoint.handle_event(*handle, event);
        }
        while let Some(transmit) = association.poll_transmit(now) {
            if let Payload::RawEncode(datagrams) = transmit.message {
                sent.extend(datagrams);
            }
        }
        sent
    }

    fn next_wake(&self) -> Option<Instant> {
        let timer = self.association.as_ref().and_then(|(_, association)| association.poll_timeout());
        [timer, self.inbound.front().map(|(at, _)| *at)].into_iter().flatten().min()
    }

    fn association(&mut self) -> &mut Association {
        &mut self.association.as_mut().expect("the association exists").1
    }
}

struct Pair {
    now: Instant,
    desktop: End,
    phone: End,
}

impl Pair {
    fn connected() -> Self {
        let desktop_addr: SocketAddr = "127.0.0.1:5000".parse().unwrap();
        let phone_addr: SocketAddr = "127.0.0.1:5001".parse().unwrap();
        let mut desktop = End::new(desktop_addr, None);
        let phone = End::new(phone_addr, Some(Arc::new(ServerConfig::new(TransportConfig::default()))));
        let now = Instant::now();
        desktop.association = Some(desktop.endpoint.connect(now, ClientConfig::new(TransportConfig::default()), phone_addr).unwrap());
        let mut pair = Self { now, desktop, phone };
        for _ in 0..STEP_BOUND {
            let established = |end: &End| end.association.as_ref().is_some_and(|(_, association)| !association.is_handshaking());
            if established(&pair.desktop) && established(&pair.phone) {
                return pair;
            }
            pair.step();
        }
        panic!("the associations did not connect");
    }

    fn step(&mut self) {
        let arrive = self.now + ONE_WAY;
        let to_phone = self.desktop.step(self.now, self.phone.addr);
        self.phone.inbound.extend(to_phone.into_iter().map(|datagram| (arrive, datagram)));
        let to_desktop = self.phone.step(self.now, self.desktop.addr);
        self.desktop.inbound.extend(to_desktop.into_iter().map(|datagram| (arrive, datagram)));
        if let Some(next) = [self.desktop.next_wake(), self.phone.next_wake()].into_iter().flatten().min() {
            self.now = self.now.max(next);
        }
    }

    /// Each message the phone reads from `streams`, in the order it can read them, until `count` arrived.
    fn read(&mut self, streams: &[u16], count: usize) -> Vec<(u16, Bytes)> {
        let mut read = Vec::new();
        for _ in 0..STEP_BOUND {
            self.step();
            let phone = self.phone.association();
            while phone.accept_stream().is_some() {}
            for &stream in streams {
                while let Ok(Some(chunks)) = phone.stream(stream).and_then(|mut stream| stream.read_sctp()) {
                    let mut message = vec![0u8; chunks.len()];
                    let n = chunks.read(&mut message).unwrap();
                    message.truncate(n);
                    read.push((stream, Bytes::from(message)));
                }
            }
            if read.len() >= count {
                return read;
            }
        }
        panic!("{} of {count} messages arrived", read.len());
    }
}

fn numbered(index: u64, len: usize) -> Bytes {
    let mut message = vec![0x5a; len];
    message[..8].copy_from_slice(&index.to_be_bytes());
    Bytes::from(message)
}

const BULK: u64 = 16;
const SMALL: u64 = 4;

fn open_streams(pair: &mut Pair) {
    let desktop = pair.desktop.association();
    desktop.open_stream(APP, PayloadProtocolIdentifier::Binary).unwrap();
    desktop.open_stream(CONTROL, PayloadProtocolIdentifier::Binary).unwrap();
}

fn write(pair: &mut Pair, stream: u16, count: u64, len: usize) {
    let now = pair.now;
    for index in 0..count {
        pair.desktop.association().stream(stream).unwrap().write_sctp(now, &numbered(index, len), PayloadProtocolIdentifier::Binary).unwrap();
    }
}

/// Reads every message and checks the last control message arrived behind at most one bulk message, each stream in its own order.
fn assert_controls_waited_for_one_bulk_message(pair: &mut Pair) {
    // The app stream is read first in each step, so a bulk message completing with a control one counts before it.
    let read = pair.read(&[APP, CONTROL], (BULK + SMALL) as usize);
    let last_control = read.iter().rposition(|(stream, _)| *stream == CONTROL).expect("the control messages arrived");
    let bulk_before = read[..last_control].iter().filter(|(stream, _)| *stream == APP).count();
    assert!(bulk_before <= 1, "the last control message arrived behind {bulk_before} bulk messages");
    let order = |of: u16| -> Vec<u64> {
        read.iter().filter(|(stream, _)| *stream == of).map(|(_, message)| u64::from_be_bytes(message[..8].try_into().unwrap())).collect()
    };
    assert_eq!(order(APP), (0..BULK).collect::<Vec<_>>());
    assert_eq!(order(CONTROL), (0..SMALL).collect::<Vec<_>>());
}

/// The direct carrier writes bulk records on the app channel and acks, pings and replies on the control channel, each
/// its own stream. Small control messages written behind megabytes of bulk must wait for the bulk message being sent,
/// not for every bulk message written before them, nor for one more bulk message each: on a path that drains 50 KB/s a
/// 64 KiB message takes over a second.
#[test]
fn control_messages_written_behind_bulk_wait_for_the_bulk_message_being_sent_not_the_whole_queue() {
    let mut pair = Pair::connected();
    open_streams(&mut pair);
    write(&mut pair, APP, BULK, MAX_MESSAGE_BYTES);
    write(&mut pair, CONTROL, SMALL, 8);
    assert_controls_waited_for_one_bulk_message(&mut pair);
}

/// The same with the control messages written while the first bulk message is on the wire: part of it acknowledged, the rest
/// of its fragments still to send. They wait for that rest, not for the bulk queued behind it.
#[test]
fn control_messages_written_during_a_fragmented_bulk_send_wait_for_its_rest_not_the_whole_queue() {
    let mut pair = Pair::connected();
    open_streams(&mut pair);
    write(&mut pair, APP, BULK, MAX_MESSAGE_BYTES);
    let total = BULK as usize * MAX_MESSAGE_BYTES;
    let mut steps = 0;
    loop {
        let buffered = pair.desktop.association().stream(APP).unwrap().buffered_amount().unwrap();
        if buffered < total {
            assert!(buffered > total - MAX_MESSAGE_BYTES, "the first bulk message was acknowledged whole before a step showed it: {buffered} of {total} left");
            break;
        }
        assert!(steps < STEP_BOUND, "nothing of the bulk was acknowledged");
        pair.step();
        steps += 1;
    }
    write(&mut pair, CONTROL, SMALL, 8);
    assert_controls_waited_for_one_bulk_message(&mut pair);
}
