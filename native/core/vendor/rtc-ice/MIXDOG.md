# rtc-ice 0.21.1, as modified for Mixdog

rtc-ice 0.21.1 as published on crates.io (MIT OR Apache-2.0; the crate ships no licence file, `LICENSE-MIT` and
`LICENSE-APACHE` here are those of `rtc` 0.21.1, the same repository), vendored for three changes in `src/`,
marked `mixdog` in the source. `native/core/Cargo.toml` pins the base (`rtc = "=0.21.1"`, which requires this version)
and patches it in.

## A local candidate can be taken back

The agent could only gain local candidates. When the transport behind one is lost while the others stand (a relayed
address whose TURN allocation went with its TCP or TLS connection), nothing told the agent: a pair selected on it
stayed selected, everything sent on it was lost, and the connection was given up only when consent ran out, 30 s
later.

`Agent::remove_local_candidate(now, candidate_type, addr, gathering)` (new, public) removes the candidate and every pair on it,
and renumbers the pairs that follow (pairs name candidates by index), the selected and nominated pairs included. When
the selected pair was on it, the agent goes back to `Checking` with its failure deadline counted from `now`: a
controlling agent nominates the best pair that still succeeded, as it does before a first selection. With no pair left
that has not failed, it goes to `Failed` at once, unless the caller says it is still `gathering`: another local
candidate may yet arrive, so an empty checklist is not failure and the deadline alone decides. A controlled agent has
no nomination of its own to make and waits for the controlling side's, inside the same deadline; and one that still
has its selected pair keeps it when the other side nominates another, which is why a remote peer following this
side's move is not proven (`../webrtc/MIXDOG.md`). A `SelectedCandidatePairChange` of a pair on the candidate that is
still queued is dropped: read after the removal, it would name a pair that no longer exists. The failure deadline
after a removal runs from the agent's re-entry into `Checking`, not from the end of candidates: a gathering that ends
later with nothing does not fail the agent at that moment.

## A relayed pair is left for a direct one

The controlling agent stopped looking once a pair was selected: it only kept that pair alive. A pair got its checks
within the first 1.5 s or was given up for good, and a check of the peer that arrived on a given-up pair was answered
and nothing more. So a connection whose direct pair opened after a relayed one was nominated (a phone whose network
comes up late, a candidate that arrives late) stayed relayed until it ended.

While a relayed pair is selected, the controlling agent (`Agent::seek_direct_pair`) checks the pairs without a relay and
nominates the first that answers by an ordinary nomination. The selection moves when the peer has answered that
nomination; until then, and if it never does, the relayed pair stays selected. DTLS and SCTP above are not told and lose
nothing. A pair is relayed when either end is a relay candidate, or when the remote address is that of a relay candidate
the peer named (its check can arrive before its candidate does).

Each pair has its own checks (`direct_check_wait`), so a peer that cannot be reached is soon left alone: the first at
once, ten more a second apart, then each after twice the last wait, 17 in all, the last 136 s after the first. A way that
opens within the ten seconds is taken within about a second, a later one before as much time again has passed, and one
that opens after the last check is not looked for. A pair's checks start again once, at its first answer; a new candidate
brings pairs of its own. The peer's own authenticated check on such a pair is answered with one check in return
(`Agent::revive_pair`, RFC 8445 §7.3.1.4), at most one a second, which starts nothing again: where only the peer's
datagrams arrive, its checks would keep this agent checking without end. Before the first selection, that check of the
peer puts a pair that was given up back in the checklist. A nomination is sent only when a
check is answered, so one the peer never answers is repeated no more often and no longer. A pair whose last check went
unanswered counts as failed: when the relayed pair is lost meanwhile, `remove_local_candidate` does not wait for it.

An agent on a direct pair, and a controlled one, behave as before.

## A peer's candidates are limited

`Agent::add_remote_candidate` took any number of remote candidates, and every one is an address the agent then sends
checks to. It ignores those past `MAX_REMOTE_CANDIDATES` (32; the constant's comment says why), learned ones and names
still being looked up included. The connection stands. Nothing else of the agent is changed.

The manifest drops the example and the dev-dependencies (their files are not copied). The crate's tests are not built
here; `mixdog-remote` covers the changes: the first in `src/webrtc/turn_tests.rs`
(`a_connection_lost_under_the_selected_pair_fails_the_path_at_once`,
`a_connection_lost_while_another_transport_still_gathers_does_not_fail_the_path`, and module `removal` for the
queued selection), the others in `src/webrtc/pair_tests.rs`, and the second also in `turn_tests.rs`
(`a_path_opened_over_turn_moves_to_its_direct_pair_and_loses_and_doubles_nothing`).

## When to remove

When the pinned `rtc`/`webrtc` release moves to an rtc-ice whose agent can be told that a local candidate is gone,
whose controlling side leaves a relayed pair for a direct one, and which limits a peer's candidates (check: the tests
above pass against the unpatched crate, with `vendor/rtc` calling its API), delete this directory, its
`[patch.crates-io]` and `exclude` entries and its entry in `../audit-bases.lock`.
