# rtc-sctp 0.21.1, as modified for Mixdog

rtc-sctp 0.21.1 as published on crates.io (MIT OR Apache-2.0; the crate ships no licence file, `LICENSE-MIT` and
`LICENSE-APACHE` here are those of `rtc` 0.21.1, the same repository), vendored for the sender's loss recovery, for
its counters and for its send queue across streams. The changes are marked `mixdog` in the source. `native/core/Cargo.toml` pins the base (`rtc = "=0.21.1"`,
which requires this version) and patches it in. All of it is sender-side: nothing on the wire changes, so the peer
(Chromium's or WebKit's SCTP in a phone's browser or WebView, or an older Mixdog) sees only when and how often DATA
is sent.

The numbers below come from `mixdog-remote`'s bulk bench (`src/webrtc/bulk_bench.rs`, ignored by default): two
data-channel ends over a UDP shim with delay, loss and reordering, 12 s measured after 2 s warm-up, 64 KiB records,
MB/s for Wi-Fi 5 ms 0.5 % / Wi-Fi 5 ms 2 % / cellular 60 ms 1 % / poor cellular 150 ms 3 %. Single runs vary by about
±15 %.

## Counters

`AssociationStats` also counts every retransmitted DATA chunk (`get_num_retransmits`, fast and T3 paths) and
`Association::congestion()` returns `Congestion` (cwnd, ssthresh, rwnd, MTU, bytes in flight and pending, RTO,
smoothed RTT), re-exported from the crate root. `../rtc` and `../webrtc` pass them up (`association_stats`), and the
direct carrier logs them on daemon.log's `direct-closed` and session-end lines (`sctp=`).

## RTO floor 400 ms (`src/association/timer.rs`)

Upstream: RTO = SRTT + 4·RTTVAR clamped to [1 s, 60 s]. On a 5 ms path every lost retransmission or tail loss then
waits a full second (bench: longest gap 1036 ms, RTO pinned at 1000), and each T3 expiry restarts from one MTU.
Now the floor is 400 ms, Chromium dcSCTP's `rto_min`
(<https://webrtc.googlesource.com/src/+/refs/heads/main/net/dcsctp/public/dcsctp_options.h>, line 120: "must be
larger than an expected peer delayed ack timeout", which it sets to 200 ms at line 144) and the selkies copy of this
crate's (`vendor/rtc-sctp/src/association/timer.rs` line 191, `RTO_MIN = 400`); the formula and the backoff on expiry
(doubling to 60 s) are upstream's.

Measured with the queueing below in place (MB/s, control p95 ms, two or three runs): 1 s floor 2.32-3.32 /
0.37-0.63 / 0.37-0.42 / 0.05, Wi-Fi 2 % p95 2201-3093 → 400 ms floor 3.27-3.46 / 0.67-0.71 / 0.39 / 0.05-0.06,
Wi-Fi 2 % p95 430-910.

Not kept, for want of a second reference: dcSCTP's RTT-variance floor (`min_rtt_variance` 220 ms divided by 8,
`net/dcsctp/tx/retransmission_timeout.cc` lines 23-35 and 58-59; a 220 ms floor on 4·RTTVAR with a 220 ms RTO floor
measured 3.93 / 1.03 / 0.43 / 0.06), and a cap on the backoff (below).

Standards: RFC 9260 §6.3.1 rule C7 names RTO.Min as a protocol parameter and §16 only suggests 1 s; RFC 6298 §2.4 says
1 s is conservative and allows less. A spurious timeout costs a retransmitted chunk and a slow-start restart, which
the peer accepts as a duplicate TSN.

## Fair queueing across streams (`src/queue/pending_queue.rs`)

Upstream: every ordered message of every stream waits in one first-in, first-out queue. The direct carrier writes its
bulk on one channel and its acks, repairs, pings and pongs on another, each its own stream, and keeps up to 7 MiB
written ahead of the path: a control message written during a transfer waited for all of it. The bench measured the
association holding 3.7-6.3 MiB unsent on the lossy rows, and the control delay at that over the rate (Wi-Fi 0.5 % p50
753 ms, Wi-Fi 2 % 2.8 s, cellular 1 % 8.5 s with 19 of 48 probes still unarrived 5 s after the run, poor cellular 3 %
none of 48).

Now each stream has its own queue (resets keep their place in their stream's), and the streams share the association
by self-clocked fair queueing over bytes, a whole message at a time: a message's tag is the later of the virtual time
(the tag of the message started last) and its stream's previous tag, plus its length; the stream with the lowest head
tag goes next, and a message once started is finished first. A control message so waits for the rest of the app
message being sent (at most 64 KiB), then for room in the congestion window. Unordered messages still go first, as
upstream. Round robin by message was tried first: the probes, four a second, then queued one per 64 KiB app message
and fell behind on the 150 ms 3 % row (9 of 48 arrived).

Measured with fair queueing and the app-record bound of `mixdog-remote` against neither (control p50/p95 ms, MB/s, two
runs each): LAN 23/50-51, 124-127 → 1/2, 25-31 (the bench's own writer, see below); Wi-Fi 0.5 % 1077-1130/1906-2402,
3.68-3.99 → 14/190-391, 3.27-3.46; Wi-Fi 2 % 5477/9287 with 17 of 48 arrived in one run, 0.70-0.79 → 105-153/430-910,
0.67-0.71; cellular 1 % none of 48, 0.34-0.41 → 106-123/277-394, 0.39; poor cellular 3 % none of 48, 0.05-0.06 →
603-626/1388-1562, 0.05-0.06; lossless cellular 44/92-93, 56-57 → 32/33-34, 84-85. On the LAN row the bench writes
raw 64 KiB messages as fast as the drain signal lets it, and the 64 KiB floor of the bound drains in half a
millisecond at that rate: the real transport (the session rows) measured 11.6-11.8 → 10.5-11.2 MB/s there.
`mixdog-remote` (`src/webrtc/send_queue_tests.rs`) covers the order on two associations driven sans-I/O.

Standards and precedent: RFC 8831 §6.4 has WebRTC data-channel priorities interpreted as the weighted fair queueing
scheduler of RFC 8260 §3.6, here with every stream at the same weight. The selkies copy of this crate schedules the
same way (`vendor/rtc-sctp/src/queue/pending_queue.rs` lines 237-284: self-clocked fair queueing over bytes, the
lowest head tag next, a started message finished first). Chromium dcSCTP schedules streams by the same virtual finish
time (<https://webrtc.googlesource.com/src/+/refs/heads/main/net/dcsctp/tx/stream_scheduler.cc>, lines 116-129): over
bytes when it may interleave messages, one message per turn when it may not (round robin by message measured worse
above). RFC 9260 §6.6
orders a stream's messages by its own SSNs and leaves the order across streams to the sender; fragments of one message
keep consecutive TSNs (§6.9), so no I-DATA (RFC 8260) is needed. The peer sees control messages earlier, between app
messages rather than after them; nothing on the wire changes.

## Loss recovery: what the references do beyond the above

The rest of the loss response is upstream's, and both references do the same: slow start and congestion avoidance by
bytes acknowledged (RFC 9260 §7.2.1-7.2.2; dcSCTP `net/dcsctp/tx/retransmission_queue.cc` lines 117-159, selkies
`vendor/rtc-sctp/src/association/mod.rs` lines 2103-2117 and 2147-2149), on fast retransmit ssthresh = max(cwnd/2,
4·MTU) and cwnd = ssthresh (dcSCTP lines 169-176 with `cwnd_mtus_min` 4, selkies lines 2188-2194), on T3 expiry the same
ssthresh and cwnd = 1·MTU (dcSCTP lines 360-368, selkies lines 3612 and 3631-3632), ssthresh starting at the peer's
window. Neither paces, has a HyStart-like slow-start exit, or changes congestion avoidance; selkies paces only above
SCTP, as `mixdog-remote`'s `PathDrain` does (`crates/selkies-rtc/src/sctp/path.rs` lines 25-32 and 105-108). Two
things one of them does and the other does not were measured (MB/s Wi-Fi 0.5 % / 2 % / cellular 1 % / poor 3 %, two runs;
without them 2.74-3.28 / 0.79-0.87 / 0.37-0.41 / 0.05, LAN 90-117, lossless cellular 80-84):

- A 3 s cap on the doubled RTO, as Chromium's data channels set dcSCTP's `max_timer_backoff_duration`
  (`media/sctp/dcsctp_transport.cc` lines 68-69, applied in `net/dcsctp/timer/timer.cc` lines 36-47; selkies caps at
  1 s instead, `vendor/rtc-sctp/src/association/timer.rs` lines 196 and 250-256): 3.35-3.38 / 0.59-0.75 / 0.34-0.41 /
  0.05. Within noise; not kept. A 1 s cap measured 3.82 / 0.87 / 0.34 / 0.08 earlier, also within noise.
- dcSCTP's `max_burst` 4 (`net/dcsctp/public/dcsctp_options.h` line 200, `net/dcsctp/socket/transmission_control_block.cc`
  line 247: at most four packets per send or SACK), tried as four MTUs of new DATA per write or SACK: 1.29-1.33 /
  0.56-0.60 / 0.19-0.20 / 0.05, LAN 7.0-10.4, lossless cellular 0.43-0.65. Not kept.

Left as they are because the references disagree: the initial RTO (dcSCTP 500 ms, `dcsctp_options.h` line 113; selkies
1 s, `timer.rs` line 186) and the initial window (dcSCTP 10 MTUs, line 168; selkies and upstream min(4·MTU, max(2·MTU,
4380 B)), `mod.rs` line 406), which the bench, measuring after 2 s of warm-up, cannot see either way.

## When to remove

When the pinned `rtc` moves to an rtc-sctp that exposes its association counters and congestion state, whose RTO
floor is configurable and whose send queue schedules streams fairly (or by priority), set the values
above through that API (check: the bench's rows and the send-queue test match), then delete this directory, its
`[patch.crates-io]` and `exclude` entries and its entry in `../audit-bases.lock`.
