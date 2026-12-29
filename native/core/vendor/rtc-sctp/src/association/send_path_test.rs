//! mixdog: what the measured-rate sender does outside a transfer that runs (`congestion.rs`).

use super::*;
use crate::chunk::chunk_selective_ack::GapAckBlock;
use std::collections::VecDeque;

const RTT: Duration = Duration::from_millis(60);
const OPEN: u32 = 8 * 1024 * 1024;

fn sender() -> Result<Association> {
    let config =
        TransportConfig::default().with_congestion_control(CongestionControl::DeliveryRate);
    let mut a = create_association(config);
    a.control_queue.clear();
    a.timers.stop(Timer::T1Init);
    a.set_state(AssociationState::Established);
    a.rwnd = OPEN;
    a.rto_mgr.set_rto(1000, false);
    a.open_stream(1, PayloadProtocolIdentifier::Binary)?;
    Ok(a)
}

fn write(a: &mut Association, bytes: usize, now: Instant) -> Result<()> {
    for message in vec![1; bytes].chunks(60_000) {
        let data = Bytes::copy_from_slice(message);
        a.stream(1)?
            .write_sctp(now, &data, PayloadProtocolIdentifier::Binary)?;
    }
    Ok(())
}

fn sent(a: &mut Association, now: Instant) -> Vec<u32> {
    let packets = a.gather_outbound(now).0;
    transmitted_data(&packets).iter().map(|c| c.tsn).collect()
}

/// Everything up to `cumulative` arrived, and of what follows `gap` (offsets from it).
fn sack(
    a: &mut Association,
    cumulative: u32,
    gap: Option<(u16, u16)>,
    window: u32,
    now: Instant,
) -> Result<()> {
    let sack = ChunkSelectiveAck {
        cumulative_tsn_ack: cumulative,
        advertised_receiver_window_credit: window,
        gap_ack_blocks: gap
            .into_iter()
            .map(|(start, end)| GapAckBlock { start, end })
            .collect(),
        ..Default::default()
    };
    a.handle_sack(&sack, now)?;
    Ok(())
}

fn run(a: &mut Association, rounds: u32, now: &mut Instant) -> Result<()> {
    run_over(RTT, a, rounds, now)
}

/// Sends for `rounds` round trips over a path that only delays, then takes in what is still out.
fn run_over(rtt: Duration, a: &mut Association, rounds: u32, now: &mut Instant) -> Result<()> {
    let ends = *now + rtt * rounds;
    let mut acks: VecDeque<(Instant, u32)> = sent(a, *now)
        .last()
        .map(|tsn| (*now + rtt, *tsn))
        .into_iter()
        .collect();
    while let Some(at) = acks
        .front()
        .map(|(at, _)| *at)
        .into_iter()
        .chain(a.poll_timeout().filter(|at| *at < ends))
        .min()
    {
        *now = at.max(*now);
        if let Some((_, tsn)) = acks.pop_front_if(|(at, _)| *at <= *now) {
            sack(a, tsn, None, OPEN, *now)?;
        }
        a.handle_timeout(*now);
        if *now < ends
            && let Some(last) = sent(a, *now).last()
        {
            acks.push_back((*now + rtt, *last));
        }
    }
    *now = ends.max(*now);
    Ok(())
}

#[test]
fn a_closed_association_has_no_timer_and_does_nothing() -> Result<()> {
    let mut a = sender()?;
    let mut now = Instant::now();
    write(&mut a, 2_000_000, now)?;
    run(&mut a, 3, &mut now)?;
    assert!(!sent(&mut a, now).is_empty());
    assert!(a.poll_timeout().is_some());

    a.close(AssociationError::LocallyClosed)?;

    assert_eq!(None, a.poll_timeout());
    for _ in 0..5 {
        now += Duration::from_secs(1);
        a.handle_timeout(now);
        assert!(a.poll_transmit(now).is_none());
        assert_eq!(None, a.poll_timeout());
    }
    Ok(())
}

#[test]
fn a_full_peer_is_asked_with_one_chunk_a_timeout_and_the_file_goes_on_when_it_reads() -> Result<()>
{
    let mut a = sender()?;
    let mut now = Instant::now();
    write(&mut a, 40_000_000, now)?;
    run(&mut a, 6, &mut now)?;
    let rate = a.congestion().delivery_rate;
    let flight = sent(&mut a, now);
    assert!(flight.len() > 40);

    // Four lost ahead of what arrived, and the page stops reading.
    now += RTT;
    let gap = Some((5, flight.len() as u16));
    sack(&mut a, flight[0] - 1, gap, 0, now)?;
    assert_eq!(
        vec![flight[0]],
        sent(&mut a, now),
        "one chunk may be on its way"
    );

    let mut asked = vec![];
    let until = now + Duration::from_secs(12);
    while let Some(at) = a.poll_timeout().filter(|at| *at < until) {
        now = at.max(now);
        let timeouts = a.stats.get_num_t3timeouts();
        a.handle_timeout(now);
        let again = sent(&mut a, now);
        if a.stats.get_num_t3timeouts() == timeouts {
            assert!(again.is_empty(), "{again:?} without a timeout");
        } else {
            assert_eq!(vec![flight[0]], again);
            asked.push(now);
        }
        // The peer has no room for it still.
        sack(
            &mut a,
            flight[0] - 1,
            gap,
            0,
            now + Duration::from_millis(1),
        )?;
        now += Duration::from_millis(1);
    }
    assert!((3..=6).contains(&asked.len()), "{} timeouts", asked.len());
    assert!(
        asked[2] - asked[1] > (asked[1] - asked[0]) * 3 / 2,
        "they back off"
    );

    now += RTT;
    sack(
        &mut a,
        flight[0],
        Some((4, flight.len() as u16 - 1)),
        OPEN,
        now,
    )?;
    let repairs = sent(&mut a, now);
    assert_eq!(
        flight[1..4],
        repairs[..3],
        "the rest of the repairs, at once"
    );
    now += RTT;
    let last = repairs[repairs.len() - 1].max(flight[flight.len() - 1]);
    sack(&mut a, last, None, OPEN, now)?;
    let before = a.congestion().bytes_delivered;
    run(&mut a, 12, &mut now)?;
    let passed = (a.congestion().bytes_delivered - before) as f64 / (RTT * 12).as_secs_f64();
    assert!(
        passed > rate as f64 * 0.5,
        "{passed} of {rate} bytes a second"
    );
    Ok(())
}

#[test]
fn a_full_peer_is_asked_for_the_last_chunk_by_timeouts_alone() -> Result<()> {
    for on_its_way_as_it_filled in [false, true] {
        let mut a = sender()?;
        let mut now = Instant::now();
        write(&mut a, 100, now)?;
        let mut last = sent(&mut a, now);
        let first = last[0];
        if on_its_way_as_it_filled {
            write(&mut a, 100, now)?;
            last = sent(&mut a, now);
        }
        now += RTT;
        sack(&mut a, first, None, 0, now)?;
        if !on_its_way_as_it_filled {
            write(&mut a, 100, now)?;
            last = sent(&mut a, now);
        }
        assert_eq!(1, last.len());
        for timeouts in 1..=4 {
            now = a.poll_timeout().unwrap();
            a.handle_timeout(now);
            assert_eq!(last, sent(&mut a, now));
            assert_eq!(timeouts, a.stats.get_num_t3timeouts());
        }
    }
    Ok(())
}

#[test]
fn a_packet_acknowledged_at_the_instant_it_left_measures_nothing() -> Result<()> {
    let mut a = sender()?;
    let mut now = Instant::now();
    write(&mut a, 2_000_000, now)?;
    let flight = sent(&mut a, now);
    let window = a.congestion().cwnd;

    // Two behind one still missing: three packets are what tells a loss, not the clock.
    sack(&mut a, flight[0] - 1, Some((2, 3)), OPEN, now)?;
    assert_eq!(0, a.congestion().delivery_rate);
    assert!(a.congestion().cwnd <= window);
    let after = sent(&mut a, now);
    assert!(!after.contains(&flight[0]), "taken for lost within no time");

    now += RTT;
    let last = after.last().copied().unwrap_or(flight[flight.len() - 1]);
    sack(&mut a, last, None, OPEN, now)?;
    let all = u64::from(last - flight[0] + 1) * u64::from(a.mtu);
    let rate = a.congestion().delivery_rate;
    assert!(
        rate as f64 <= all as f64 / RTT.as_secs_f64(),
        "{rate} bytes a second"
    );
    assert!(a.congestion().cwnd < 3 * window);
    Ok(())
}

#[test]
fn a_path_that_died_is_asked_with_a_few_packets_a_timeout() -> Result<()> {
    let mut a = sender()?;
    let mut now = Instant::now();
    write(&mut a, 40_000_000, now)?;
    run(&mut a, 6, &mut now)?;
    assert!(sent(&mut a, now).len() > 40);
    for timeouts in 1..=4 {
        let again = loop {
            now = a.poll_timeout().unwrap().max(now);
            a.handle_timeout(now);
            let again = sent(&mut a, now);
            if a.stats.get_num_t3timeouts() == timeouts {
                break again;
            }
        };
        assert!(
            (1..=5).contains(&again.len()),
            "{} packets after timeout {timeouts}",
            again.len()
        );
    }
    Ok(())
}

/// What a file brings across in each of its first eight round trips.
fn file_starts(a: &mut Association, now: &mut Instant) -> Result<Vec<u64>> {
    write(a, 40_000_000, *now)?;
    let mut brought = vec![];
    for _ in 0..8 {
        let before = a.congestion().bytes_delivered;
        run(a, 1, now)?;
        brought.push(a.congestion().bytes_delivered - before);
    }
    Ok(brought)
}

#[test]
fn a_file_after_quiet_time_starts_neither_at_the_old_rate_nor_slower_than_the_first() -> Result<()>
{
    const WIFI: Duration = Duration::from_millis(10);
    let mut now = Instant::now();
    let fresh = file_starts(&mut sender()?, &mut now)?;
    for quiet in [5, 60] {
        let mut a = sender()?;
        write(&mut a, 3_000_000, now)?;
        while a.buffered_amount() > 0 {
            run_over(WIFI, &mut a, 1, &mut now)?;
        }
        let held = u64::from(a.congestion().ssthresh);
        for _ in 0..quiet / 2 {
            now += Duration::from_secs(2);
            write(&mut a, 100, now)?;
            run_over(WIFI, &mut a, 1, &mut now)?;
        }

        // The phone left the Wi-Fi: nothing told so yet.
        let after = file_starts(&mut a, &mut now)?;
        assert!(after[0] <= held / 2, "{} of {held} bytes", after[0]);
        assert!(after[0] <= 160 * u64::from(a.mtu), "{} bytes", after[0]);
        let (all, first) = (after.iter().sum::<u64>(), fresh.iter().sum::<u64>());
        assert!(
            all * 10 >= first * 9,
            "{after:?} after quiet, {fresh:?} at first"
        );
    }
    Ok(())
}

#[test]
fn small_messages_after_a_timeout_do_not_bring_the_old_rate_back() -> Result<()> {
    const WIFI: Duration = Duration::from_millis(10);
    let mut a = sender()?;
    let mut now = Instant::now();
    write(&mut a, 3_000_000, now)?;
    while a.buffered_amount() > 0 {
        run_over(WIFI, &mut a, 1, &mut now)?;
    }

    // Lost as the phone left the Wi-Fi; its other path brings the repair and then only talk.
    write(&mut a, 100, now)?;
    let _ = sent(&mut a, now);
    while a.stats.get_num_t3timeouts() == 0 {
        now = a.poll_timeout().unwrap();
        a.handle_timeout(now);
        if a.stats.get_num_t3timeouts() == 0 {
            let _ = sent(&mut a, now);
        }
    }
    run(&mut a, 1, &mut now)?;
    for _ in 0..3_000 {
        now += Duration::from_millis(500);
        write(&mut a, 1_000, now)?;
        run(&mut a, 1, &mut now)?;
    }

    let after = file_starts(&mut a, &mut now)?;
    assert!(after[0] <= 160 * u64::from(a.mtu), "{} bytes", after[0]);
    Ok(())
}
