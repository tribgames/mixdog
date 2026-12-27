//! The call lanes a request is admitted through: control calls never queue; the calls a person waits on queue behind a smaller
//! bound than the rest; one queue per owner, owners served in turn; past a lane's queue (or an owner's fair share) a call is refused
//! with a message naming the lane.

use crate::lanes::CallLanes;
use crate::lanes::Lane;
use crate::lanes::Placed;

fn lane(method: &str) -> Lane {
    crate::server::lane_of(crate::server::method_index().get(method).unwrap_or_else(|| panic!("no method {method}")))
}

/// Dispatches `n` calls of `owner` into `lane`; every one is expected to be seated in the queue.
fn queue(lanes: &mut CallLanes<String>, owner: &str, lane: Lane, label: &str, n: usize) {
    for k in 1..=n {
        let dispatched = lanes.dispatch(owner, lane, format!("{label}{k}"));
        assert!(dispatched.displaced.is_none() && matches!(dispatched.placed, Ok(Placed::Queued)), "{label}{k} is queued");
    }
}

/// Runs the check phases until nothing waits, each started call ending at once: the labels in the order they started.
fn drain(lanes: &mut CallLanes<String>) -> Vec<String> {
    let mut started = Vec::new();
    while lanes.wants_check() {
        for (lane, owner, label) in lanes.check_phase() {
            started.push(label);
            lanes.finished(&owner, lane);
        }
    }
    started
}

#[test]
fn the_critical_lane_queues_nothing_even_past_256_calls() {
    let mut lanes = CallLanes::<String>::new();
    for k in 0..300 {
        let placed = lanes.dispatch("client:1", Lane::Critical, format!("c{k}")).placed;
        assert!(matches!(placed, Ok(Placed::Start(_))), "call {k} starts at once");
    }
    let counters = lanes.counters(Lane::Critical);
    assert_eq!((counters.active, counters.queued), (300, 0));
    assert!(!lanes.wants_check());
}

#[test]
fn a_second_owner_takes_a_seat_in_a_full_lane_from_the_largest_borrower() {
    let mut lanes = CallLanes::<String>::new();
    queue(&mut lanes, "client:a", Lane::Normal, "a", 1024);
    let seated = lanes.dispatch("client:b", Lane::Normal, "b1".to_owned());
    assert!(matches!(seated.placed, Ok(Placed::Queued)));
    let (evicted, refusal) = seated.displaced.expect("the borrower's newest call gives way");
    assert_eq!(evicted, "a1024");
    assert_eq!(refusal.message, "session service call queue rebalanced for another client; retry after running work completes");
    assert_eq!(refusal.status, 503);
    assert_eq!(lanes.counters(Lane::Normal).queued, 1024, "the seat was exchanged, not added");
}

#[test]
fn owners_take_turns_one_call_per_check_phase() {
    let mut lanes = CallLanes::<String>::new();
    queue(&mut lanes, "client:a", Lane::Normal, "a", 3);
    queue(&mut lanes, "client:b", Lane::Normal, "b", 2);
    let phase = lanes.check_phase();
    assert_eq!(phase.len(), 1, "a lane that yields starts one call per turn");
    let (lane, owner, label) = phase.into_iter().next().unwrap();
    assert_eq!(label, "a1");
    lanes.finished(&owner, lane);
    assert_eq!(drain(&mut lanes), ["b1", "a2", "b2", "a3"], "the owners alternate while both wait");
}

#[test]
fn an_abort_and_an_approval_start_at_once_ahead_of_the_reads_queued_before_them() {
    assert_eq!(lane("turn/interrupt"), Lane::Critical);
    assert_eq!(lane("thread/approval/answer"), Lane::Critical);
    assert_eq!(lane("config/read"), Lane::Normal);
    let mut lanes = CallLanes::<String>::new();
    queue(&mut lanes, "client:a", lane("config/read"), "read", 5);
    let abort = lanes.dispatch("client:a", lane("turn/interrupt"), "abort".to_owned()).placed;
    assert!(matches!(abort, Ok(Placed::Start(label)) if label == "abort"), "the abort does not wait for the reads");
    assert_eq!(lanes.counters(Lane::Normal).queued, 5);
}

#[test]
fn closing_the_lanes_refuses_what_waits_and_what_comes_later() {
    let mut lanes = CallLanes::<String>::new();
    queue(&mut lanes, "client:a", Lane::Normal, "n", 2);
    queue(&mut lanes, "client:a", Lane::Interactive, "i", 1);
    let mut refused: Vec<(String, String, u16)> = lanes.close("shutting down").into_iter().map(|(label, r)| (label, r.message, r.status)).collect();
    refused.sort();
    assert_eq!(
        refused,
        [
            ("i1".to_owned(), "shutting down".to_owned(), 503),
            ("n1".to_owned(), "shutting down".to_owned(), 503),
            ("n2".to_owned(), "shutting down".to_owned(), 503)
        ]
    );
    let (_, later) = lanes.dispatch("client:a", Lane::Normal, "late".to_owned()).placed.err().expect("a later call is refused");
    assert_eq!((later.message.as_str(), later.status), ("session service call scheduler is closed", 503));
}
