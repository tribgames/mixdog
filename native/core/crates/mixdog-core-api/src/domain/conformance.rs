//! Conformance checks every implementation of a domain trait runs in its own
//! tests (with its own fixtures); the mocks in [`super::mock`] pass them here.
//! Each check panics with the violated contract.

use std::sync::Arc;
use std::time::Duration;

use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::MaintenanceIo;

use super::common::AbsPath;
use super::common::EventSource;
use super::ext::ExtCall;
use super::ext::ExtError;
use super::ext::ExtFrame;
use super::ext::ExtPool;
use super::fs::FileService;
use super::fs::FsError;
use super::fs::FsErrorKind;
use super::fs::ReadRange;
use super::fs::SearchClass;
use super::fs::SearchRequest;
use super::fs::WalkRequest;
use super::fs::WritePrecondition;
use super::fs::WriteRequest;
use super::keepalive::KeepaliveSchedule;
use super::keepalive::LinkLiveness;
use super::keepalive::TransportKeepalive;
use super::login::LoginFlow;
use super::login::LoginState;
use super::ownership::Ownership;
use super::provider::DeliveryState;
use super::provider::ErrorKind;
use super::provider::ModelRequest;
use super::provider::ProviderAdapter;
use super::provider::ProviderError;
use super::provider::StreamEvent;
use super::provider::TransportFault;
use super::retry::AdviceCombine;
use super::retry::AdviceRule;
use super::retry::Backoff;
use super::retry::Jitter;
use super::retry::JitterMode;
use super::retry::JitterSamples;
use super::retry::JitterStage;
use super::retry::KindSchedule;
use super::retry::RetryClass;
use super::retry::RetryDecider;
use super::retry::RetryPolicy;
use super::retry::RetryRow;
use super::retry::RetrySchedule;
use super::retry::RetryState;
use super::retry::ScheduleCount;
use super::retry::Verdict;

async fn drain<T: Send>(source: &mut dyn EventSource<T>) -> Vec<T> {
    let mut out = Vec::new();
    while let Some(item) = source.next().await {
        out.push(item);
    }
    out
}

// Provider

fn check_error_delivery(err: &ProviderError, reached: DeliveryState) {
    assert_eq!(err.delivery, reached, "an error reports the delivery state the transport reached");
    if let Some(url) = &err.verification_url {
        assert!(url.starts_with("https://"), "a verification URL is a page");
    }
    if err.status.is_some() {
        assert_eq!(err.delivery, DeliveryState::Accepted, "an error with a response status was accepted");
    }
    if matches!(err.transport, Some(TransportFault::Connect { .. } | TransportFault::Dns)) {
        assert_eq!(err.delivery, DeliveryState::NotSent, "nothing is sent without a connection");
    }
}

pub fn check_keepalive_schedule(schedule: &KeepaliveSchedule) {
    let tcp = schedule.tcp;
    assert!(tcp.idle > Duration::ZERO && tcp.interval > Duration::ZERO && tcp.count > 0, "TCP keepalive on");
    for ping in [schedule.h2, schedule.ws] {
        assert!(ping.interval > Duration::ZERO && ping.timeout > Duration::ZERO, "PING keepalive on");
        assert!(ping.while_idle, "PING keepalive runs while idle");
    }
}

/// `go_half_open` makes the peer stop answering (e.g. drops its packets).
pub fn check_transport_keepalive(conn: &dyn TransportKeepalive, schedule: &KeepaliveSchedule, go_half_open: impl FnOnce()) {
    conn.arm(schedule).expect("arm");
    assert_eq!(conn.liveness(), LinkLiveness::Alive);
    go_half_open();
    assert_eq!(
        conn.liveness(),
        LinkLiveness::Dead(TransportFault::KeepaliveExpired { transport: conn.kind() }),
        "a half-open link becomes a keepalive failure"
    );
}

// Files

#[derive(Clone, Copy, Debug)]
pub struct FsLanes {
    pub interactive: InteractiveIo,
    pub durability: DurabilityIo,
    pub maintenance: MaintenanceIo,
}

// Extension pool

/// `pending_cap` is the pool's global pending cap.
pub async fn check_ext_pool(pool: &dyn ExtPool, call: ExtCall, pending_cap: usize) {
    let mut stream = pool.call(call.clone()).expect("call");
    let frames = drain(stream.as_mut()).await;
    let dones = frames.iter().filter(|f| matches!(f, ExtFrame::Done(_))).count();
    assert_eq!(dones, 1, "exactly one Done");
    assert!(matches!(frames.last(), Some(ExtFrame::Done(_))), "Done is last");
    drop(stream);

    let held: Vec<_> = (0..pending_cap).map(|_| pool.call(call.clone()).expect("within cap")).collect();
    assert!(matches!(pool.call(call.clone()), Err(ExtError::Overloaded)), "beyond the cap");
    drop(held);
    assert!(pool.call(call).is_ok(), "dropping calls frees capacity");
}

// Login and ownership

pub async fn check_login_cancel(flow: &dyn LoginFlow) {
    let session = flow.start().await.expect("start");
    session.cancel();
    let mut last = None;
    while let Some(state) = session.next().await {
        last = Some(state);
    }
    assert_eq!(last, Some(LoginState::Cancelled), "cancel ends the flow as Cancelled");
}

/// `lose` breaks ownership (replaces the lock file, removes the barrier, …).
pub fn check_ownership(ownership: &dyn Ownership, lose: impl FnOnce()) {
    assert!(!ownership.instance_id().is_empty());
    ownership.revalidate().expect("owner");
    ownership.revalidate().expect("revalidation has no side effect");
    lose();
    let reason = ownership.revalidate().expect_err("loss is detected at the next revalidation");
    assert_eq!(ownership.revalidate(), Err(reason), "fencing is sticky");
}

#[cfg(test)]
mod tests {
    use mixdog_protocol::ThreadId;

    use super::*;
    use crate::domain::keepalive::TransportKind;
    use crate::domain::mock::*;
    use crate::domain::ownership::FenceReason;
    use crate::domain::provider::Content;
    use crate::domain::provider::ErrorResponse;
    use crate::domain::provider::Message;
    use crate::domain::provider::ProviderReplay;
    use crate::domain::provider::RequestOptions;
    use crate::domain::provider::Role;
    use mixdog_protocol::ProviderId;

    fn request() -> Arc<ModelRequest> {
        Arc::new(ModelRequest {
            model: "mock-model".into(),
            messages: vec![Message::new(Role::User, Content::Text("hi".into()))],
            tools: Vec::new(),
            options: RequestOptions::default(),
        })
    }

    #[test]
    fn keepalive() {
        check_keepalive_schedule(&KeepaliveSchedule::SPEC);
        assert_eq!(KeepaliveSchedule::SPEC.tcp_detection_bound(), Duration::from_secs(360));
        for kind in [TransportKind::Http1, TransportKind::Http2, TransportKind::WebSocket] {
            let conn = MockKeepalive::new(kind);
            check_transport_keepalive(&conn, &KeepaliveSchedule::SPEC, || conn.go_half_open());
        }
        let ws = MockKeepalive::new(TransportKind::WebSocket);
        ws.arm(&KeepaliveSchedule::SPEC.with_ws_max_age(Duration::from_secs(3600))).expect("arm");
        ws.set_age(Duration::from_secs(3600));
        assert!(!ws.may_start_response(), "no new response at the connection age limit");
    }

    #[test]
    fn replay_is_owner_scoped() {
        let mut message = Message::new(Role::Assistant, Content::Text(String::new().into()));
        let anthropic = ProviderId::from("anthropic");
        let openai = ProviderId::from("openai");
        message.push_replay(ProviderReplay { owner: anthropic.clone(), items: serde_json::json!([1]) });
        assert_eq!(message.replay_for(&anthropic).count(), 1);
        assert_eq!(message.replay_for(&openai).count(), 0);
    }

    #[test]
    fn a_usd_amount_is_counted_in_ticks() {
        use crate::domain::provider::UsdTicks;
        assert_eq!(UsdTicks::from_usd(0.00012), Some(UsdTicks(1_200_000)));
    }

    #[tokio::test]
    async fn ext_pool() {
        let call = ExtCall { thread: ThreadId::from("t"), method: "office.render".into(), params: serde_json::json!({"x": 1}), paths: Vec::new() };
        check_ext_pool(&MockExtPool::new(2), call, 2).await;
    }

    #[test]
    fn ownership() {
        let ownership = MockOwnership::default();
        check_ownership(&ownership, || ownership.lose(FenceReason::LockLost));
    }

    fn root() -> AbsPath {
        AbsPath::new(std::env::temp_dir().join("mixdog-domain-conformance")).expect("absolute temp dir")
    }
    #[tokio::test]
    async fn provider_attempts() {
        let script = [
            (MockAttempt::Body(b"t:a\ndone\n".to_vec()), DeliveryState::Accepted),
            (MockAttempt::Body(b"t:a\n".to_vec()), DeliveryState::Accepted),
            (MockAttempt::Fault { fault: TransportFault::Connect { os_code: None }, reached: DeliveryState::NotSent }, DeliveryState::NotSent),
            (MockAttempt::Fault { fault: TransportFault::Reset, reached: DeliveryState::Ambiguous }, DeliveryState::Ambiguous),
            (MockAttempt::Rejected(ErrorResponse { status: Some(400), headers: Vec::new(), body: Vec::new() }), DeliveryState::Accepted),
            (MockAttempt::Body(b"u:3,5,1200\nt:a\n".to_vec()), DeliveryState::Accepted),
            (MockAttempt::Body(b"t:part\ncont\n".to_vec()), DeliveryState::Accepted),
            (
                MockAttempt::Rejected(ErrorResponse { status: Some(403), headers: Vec::new(), body: b"https://accounts.google.com/signin/continue".to_vec() }),
                DeliveryState::Accepted,
            ),
        ];
        let provider = MockProvider::new(script.iter().map(|(attempt, _)| attempt.clone()));
        for (_, reached) in script {
            check_provider_attempt(&provider, request(), reached).await;
        }
    }
    #[test]
    fn retry() {
        check_retry_policy(&RetryPolicy::codex_default());
        check_retry_decider(&MockRetryDecider);
    }
    #[tokio::test]
    async fn file_service() {
        let tokens = mixdog_rt::testing::tokens();
        let fs = MockFileService::default();
        fs.create_dir(tokens.durability_io, root(), true).await.expect("root");
        let lanes = FsLanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io };
        check_file_service(&fs, lanes, root()).await;
    }
}

/// One attempt ends with exactly one `Completed` or exactly one error,
/// and nothing follows it. `reached` is how far the fixture's transport let
/// this attempt's request get: `NotSent` for a fault before the first request
/// byte, `Ambiguous` for a fault after the write and before a response status
/// (a reset), `Accepted` once a status arrived (an HTTP rejection or a
/// stream). Every delivery state the adapter reports must equal it.
pub async fn check_provider_attempt(adapter: &dyn ProviderAdapter, request: Arc<ModelRequest>, reached: DeliveryState) {
    check_keepalive_schedule(adapter.keepalive());
    check_retry_policy(adapter.retry_policy());
    let mut stream = match adapter.attempt(request).await {
        Ok(stream) => stream,
        Err(err) => {
            check_error_delivery(&err, reached);
            return;
        }
    };
    let mut ended = false;
    let mut usage_seen = None;
    while let Some(item) = stream.next().await {
        assert!(!ended, "nothing after the terminal event or error");
        match item {
            Ok(StreamEvent::Completed { .. }) => ended = true,
            Ok(StreamEvent::Usage(usage)) => usage_seen = Some(usage),
            Err(err) => {
                check_error_delivery(&err, reached);
                if let Some(usage) = &usage_seen {
                    assert_eq!(err.partial_usage.as_deref(), Some(usage), "an error after reported usage carries it, cost included");
                }
                ended = true;
            }
            Ok(_) => {}
        }
    }
    assert!(ended, "a stream ends with Completed or an error, never silently");
    assert_eq!(stream.delivery(), reached, "the stream reports the delivery state the transport reached");
}
pub fn check_retry_policy(policy: &RetryPolicy) {
    assert_ne!(policy.empty_response_reasks, Some(0), "no re-ask is `None`, not a zero bound");
    for class in [RetryClass::Request, RetryClass::Midstream, RetryClass::Transport, RetryClass::Connection, RetryClass::Recovery] {
        let Some(row) = policy.row(class) else {
            continue;
        };
        for (i, entry) in row.by_kind.iter().enumerate() {
            assert!(row.by_kind[..i].iter().all(|other| other.kind != entry.kind), "{class:?}: one schedule per kind ({:?})", entry.kind);
        }
        for schedule in std::iter::once(&row.schedule).chain(row.by_kind.iter().map(|entry| &entry.schedule)) {
            assert!((0.0..=1.0).contains(&schedule.jitter.ratio), "{class:?}: jitter ratio in 0..=1");
            assert!((0.0..=1.0).contains(&schedule.advice.jitter.ratio), "{class:?}: advice jitter ratio in 0..=1");
            match &schedule.backoff {
                Backoff::Ladder(steps) => {
                    assert!(schedule.max_retries == 0 || !steps.is_empty(), "{class:?}: ladder has steps");
                }
                Backoff::Exponential { base } => {
                    assert!(*base > Duration::ZERO, "{class:?}: positive base")
                }
            }
        }
    }
}
pub fn check_retry_decider(decider: &dyn RetryDecider) {
    let policy = RetryPolicy::codex_default();
    let fresh = |class| RetryState::new(class, "m");
    let request = || fresh(RetryClass::Request);
    let transient = |delivery| ProviderError::new(ErrorKind::Transient, delivery);
    let at = |step, advice| JitterSamples { step, advice };
    // Symmetric jitter is zero at 0.5.
    let mid = at(0.5, 0.5);
    let ms = Duration::from_millis;
    let verdict = |err: &ProviderError, state: &RetryState, policy: &RetryPolicy, samples| decider.verdict(err, state, policy, samples).verdict;
    let delay_of = |verdict: Verdict| match verdict {
        Verdict::Retry { delay, .. } => Some(delay),
        _ => None,
    };
    // The state after `retries` retries of `err`, advanced only by the decider.
    let driven = |policy: &RetryPolicy, class, err: &ProviderError, retries: u32| {
        let mut state = fresh(class);
        for _ in 0..retries {
            let decision = decider.verdict(err, &state, policy, mid);
            assert!(matches!(decision.verdict, Verdict::Retry { .. }), "driving retries");
            state = decision.next;
        }
        state
    };

    for kind in [
        ErrorKind::QuotaExhausted,
        ErrorKind::Entitlement,
        ErrorKind::Billing,
        ErrorKind::Auth,
        ErrorKind::Permission,
        ErrorKind::ContextOverflow,
        ErrorKind::RequestTooLarge,
        ErrorKind::Policy,
        ErrorKind::ServiceTierUnavailable,
        ErrorKind::InvalidRequest,
    ] {
        let err = ProviderError::new(kind, DeliveryState::Accepted);
        let decision = decider.verdict(&err, &request(), &policy, mid);
        assert_eq!(decision.verdict, Verdict::Surface, "{kind:?} surfaces");
        assert_eq!(decision.next.count(None), ScheduleCount::default(), "a surfaced failure uses no retry");
    }

    let mut exposed = transient(DeliveryState::Accepted);
    exposed.exposure.text_emitted = true;
    assert_eq!(verdict(&exposed, &request(), &policy, mid), Verdict::Surface, "replay boundary");

    let ambiguous = decider.verdict(&transient(DeliveryState::Ambiguous), &request(), &policy, mid);
    match ambiguous.verdict {
        Verdict::Retry { delivery, delay, .. } => {
            assert_eq!(delivery, DeliveryState::Ambiguous, "delivery state carried");
            assert_eq!(ambiguous.next.count(None), ScheduleCount { retries: 1, waited: delay }, "the decider records the retry");
        }
        other => panic!("an ambiguous transient attempt is retried, got {other:?}"),
    }
    let spent = driven(&policy, RetryClass::Request, &transient(DeliveryState::NotSent), policy.request.schedule.max_retries);
    assert_eq!(verdict(&transient(DeliveryState::NotSent), &spent, &policy, mid), Verdict::Exhausted, "row bounds retries");

    let mut advised = transient(DeliveryState::Accepted);
    advised.retry_after = Some(Duration::from_secs(30));
    assert!(delay_of(verdict(&advised, &request(), &policy, at(1.0, 1.0))).is_some_and(|d| d >= Duration::from_secs(30)), "advice honoured in full");
    let mut capped = policy.clone();
    capped.request.schedule.advice.ceiling = Some(Duration::from_secs(10));
    assert_eq!(verdict(&advised, &request(), &capped, mid), Verdict::Exhausted, "advice beyond the ceiling");

    let mut long = transient(DeliveryState::Ambiguous);
    long.retry_after = Some(Duration::from_secs(45));
    assert_eq!(
        delay_of(verdict(&long, &fresh(RetryClass::Transport), &policy, at(0.0, 0.0))),
        Some(Duration::from_secs(45)),
        "session-level advice replaces the step and is honoured in full"
    );

    // An xai-shaped provider rule: clamped and jittered except on a 429.
    let mut windowed = policy.clone();
    windowed.request.schedule.advice = AdviceRule {
        clamp: Some(Duration::from_secs(30)),
        jitter: Jitter::symmetric(0.2),
        jitter_stage: JitterStage::Advice,
        raw_statuses: vec![429],
        ..AdviceRule::honored_in_full()
    };
    let advised_status = |kind, status| {
        let mut err = ProviderError::new(kind, DeliveryState::Accepted);
        err.status = Some(status);
        err.retry_after = Some(Duration::from_secs(60));
        err
    };
    let xai = |err: &ProviderError, samples| delay_of(verdict(err, &request(), &windowed, samples));
    let unavailable = advised_status(ErrorKind::Transient, 503);
    assert_eq!(xai(&unavailable, mid), Some(Duration::from_secs(30)), "advice clamped");
    assert_eq!(xai(&unavailable, at(0.0, 1.0)), Some(Duration::from_secs(36)), "clamped advice jittered by its own draw");
    let limited = advised_status(ErrorKind::RateLimited, 429);
    assert_eq!(xai(&limited, at(1.0, 1.0)), Some(Duration::from_secs(60)), "raw status keeps its advice");

    // The Gemini request row (`gemini-retry-policy.mjs`): a ±30 % step and
    // positive 0.2 jitter on the floored wait. With step > advice the JS
    // waits `jitter⁺(max(advice, jitter±(step)))` with two `Math.random()`
    // draws: retry 3 has a 20 s step and 5 s of advice. Expected values come
    // from `jitterDelayMs`: step 20 000 + (2s − 1)·6 000, then wait · (1 + 0.2a).
    let mut gemini = policy.clone();
    gemini.request = RetryRow::single(RetrySchedule {
        max_retries: 9,
        backoff: Backoff::Ladder([5, 10, 20, 30].map(Duration::from_secs).to_vec()),
        jitter: Jitter::symmetric(0.3),
        advice: AdviceRule {
            combine: AdviceCombine::Floor,
            ceiling: Some(Duration::from_secs(300)),
            jitter: Jitter { ratio: 0.2, mode: JitterMode::Positive },
            jitter_stage: JitterStage::Wait,
            ..AdviceRule::honored_in_full()
        },
    });
    // The Gemini midstream row: 4 attempts at an unjittered 1 s · 2^n step;
    // `midstreamRetryDelayMs` returns retryable advice unchanged, and advice
    // over 300 s ends recovery on both phases.
    gemini.midstream = RetryRow::single(RetrySchedule {
        max_retries: 3,
        backoff: Backoff::Exponential { base: Duration::from_secs(1) },
        jitter: Jitter::NONE,
        advice: AdviceRule { ceiling: Some(Duration::from_secs(300)), ..AdviceRule::honored_in_full() },
    });
    let mut short_advice = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    short_advice.status = Some(503);
    short_advice.retry_after = Some(Duration::from_secs(5));
    let third = driven(&gemini, RetryClass::Request, &transient(DeliveryState::Accepted), 2);
    let wait = |step, advice| delay_of(verdict(&short_advice, &third, &gemini, at(step, advice)));
    assert_eq!(wait(0.5, 0.0), Some(ms(20_000)), "both jitters zero");
    assert_eq!(wait(1.0, 1.0), Some(ms(31_200)), "both jitters at maximum: 26 000 · 1.2");
    // Distinct draws: each result depends on both, and swapping them changes it.
    assert_eq!(wait(1.0, 0.25), Some(ms(27_300)), "26 000 · 1.05");
    assert_eq!(wait(0.25, 1.0), Some(ms(20_400)), "17 000 · 1.2");

    // Gemini midstream retry 2 (2 s step): advice replaces the step whether
    // it is longer or shorter, with neither draw applied.
    let second = driven(&gemini, RetryClass::Midstream, &transient(DeliveryState::Accepted), 1);
    let mid_wait = |advice_s, samples| {
        let mut err = short_advice.clone();
        err.retry_after = Some(Duration::from_secs(advice_s));
        verdict(&err, &second, &gemini, samples)
    };
    for samples in [at(0.0, 0.0), at(1.0, 1.0), at(0.25, 0.75)] {
        assert_eq!(delay_of(mid_wait(5, samples)), Some(ms(5_000)), "Gemini midstream: longer advice waited unchanged");
        assert_eq!(delay_of(mid_wait(1, samples)), Some(ms(1_000)), "Gemini midstream: shorter advice replaces the step");
    }
    assert_eq!(mid_wait(301, mid), Verdict::Exhausted, "Gemini midstream: advice over 300 s ends recovery");

    check_antigravity(decider, &policy);
}
/// The Antigravity request row (`antigravity-retry-policy.mjs`,
/// `antigravity-transport.mjs`). Expected values by hand from the JS:
/// - the inner `withRetry` (`ANTIGRAVITY_RETRY`, `retry429: false`): 3
///   retries at backoff[n] of [1000, 1000, 2000, 4000], ±10 %, advice in
///   full; every 429 surfaces from it to the outer loop;
/// - capacity (`antigravity429WaitMs` :174-183, a 429, or a 503/529 the inner
///   ladder spent): 3 retries, wait `max(round(min(1000·2^i, 8000)·(0.9 +
///   0.2·rand)), advice)`, surfacing when `waited + advice > 60 000`, where
///   `waited` sums the actual waits;
/// - RPM (:186-189): one retry, `advice ?? 1000` unjittered, surfacing when
///   advice > 60 000;
/// - each outer retry runs a fresh inner `withRetry` (:152-176).
fn check_antigravity(decider: &dyn RetryDecider, base: &RetryPolicy) {
    let at = |step, advice| JitterSamples { step, advice };
    let mid = at(0.5, 0.5);
    let ms = Duration::from_millis;
    let steps = || Backoff::Ladder([1, 2, 4].map(Duration::from_secs).to_vec());
    let mut policy = base.clone();
    policy.status.retry_429 = false;
    policy.request = RetryRow {
        schedule: RetrySchedule { max_retries: 3, backoff: steps(), jitter: Jitter::symmetric(0.1), advice: AdviceRule::honored_in_full() },
        by_kind: vec![
            KindSchedule {
                kind: ErrorKind::Overloaded,
                schedule: RetrySchedule {
                    max_retries: 3,
                    backoff: steps(),
                    jitter: Jitter::symmetric(0.1),
                    advice: AdviceRule { combine: AdviceCombine::Floor, budget: Some(Duration::from_secs(60)), ..AdviceRule::honored_in_full() },
                },
                resets_base: true,
            },
            KindSchedule {
                kind: ErrorKind::RateLimited,
                schedule: RetrySchedule {
                    max_retries: 1,
                    backoff: Backoff::Ladder(vec![Duration::from_secs(1)]),
                    jitter: Jitter::NONE,
                    advice: AdviceRule { ceiling: Some(Duration::from_secs(60)), ..AdviceRule::honored_in_full() },
                },
                resets_base: true,
            },
        ],
    };
    check_retry_policy(&policy);

    let failure = |kind, status, advice_ms: Option<u64>| {
        let mut err = ProviderError::new(kind, DeliveryState::Accepted);
        err.status = Some(status);
        err.retry_after = advice_ms.map(ms);
        err
    };
    let capacity = |advice| failure(ErrorKind::Overloaded, 429, advice);
    let capacity_503 = failure(ErrorKind::Overloaded, 503, None);
    let plain_503 = failure(ErrorKind::Transient, 503, None);
    let rpm = |advice| failure(ErrorKind::RateLimited, 429, advice);
    // One send: the caller only stores the state each decision returns.
    struct Sending<'a> {
        decider: &'a dyn RetryDecider,
        policy: &'a RetryPolicy,
        state: RetryState,
    }
    impl Sending<'_> {
        fn fail(&mut self, err: &ProviderError, samples: JitterSamples) -> Option<Duration> {
            let decision = self.decider.verdict(err, &self.state, self.policy, samples);
            self.state = decision.next;
            match decision.verdict {
                Verdict::Retry { delay, .. } => Some(delay),
                _ => None,
            }
        }
    }
    let send = || Sending { decider, policy: &policy, state: RetryState::new(RetryClass::Request, "m") };
    let count = |send: &Sending<'_>, kind: Option<ErrorKind>| send.state.count(kind);

    // The JS sequence: a capacity 429 bypasses the inner ladder; a capacity
    // 503 runs the inner ladder, then reaches the capacity path, and the next
    // failure starts a fresh inner ladder.
    let mut s = send();
    assert_eq!(s.fail(&capacity(None), mid), Some(ms(1_000)), "429: capacity retry 1");
    assert_eq!(s.fail(&capacity_503, mid), Some(ms(1_000)), "503: inner retry 1");
    assert_eq!(s.fail(&capacity_503, mid), Some(ms(2_000)), "503: inner retry 2");
    assert_eq!(s.fail(&capacity_503, mid), Some(ms(4_000)), "503: inner retry 3");
    assert_eq!(count(&s, None), ScheduleCount { retries: 3, waited: ms(7_000) });
    assert_eq!(s.fail(&capacity_503, mid), Some(ms(2_000)), "spent inner ladder: capacity retry 2");
    assert_eq!(count(&s, Some(ErrorKind::Overloaded)), ScheduleCount { retries: 2, waited: ms(3_000) });
    assert_eq!(count(&s, None), ScheduleCount::default(), "a capacity retry starts a fresh inner ladder");
    assert_eq!(s.fail(&capacity_503, mid), Some(ms(1_000)), "fresh inner retry 1");
    assert_eq!(s.fail(&rpm(None), mid), Some(ms(1_000)), "RPM quick retry");
    assert_eq!(count(&s, None), ScheduleCount::default(), "an RPM retry starts a fresh inner ladder");
    assert_eq!(s.fail(&plain_503, mid), Some(ms(1_000)));
    assert_eq!(s.fail(&plain_503, mid), Some(ms(2_000)));
    assert_eq!(s.fail(&plain_503, mid), Some(ms(4_000)));
    let before = s.state.clone();
    assert_eq!(s.fail(&plain_503, mid), None, "a non-capacity 503 ends with the inner ladder");
    assert_eq!(s.state.count(None), before.count(None), "an unretried failure uses no retry");
    assert_eq!(s.fail(&rpm(None), mid), None, "one RPM retry per send");

    // Capacity ladder: 1 s, 2 s, 4 s at ±10 % (rand 0 → 0.9, 0.5 → 1.0, 1 → 1.1).
    let mut s = send();
    assert_eq!(s.fail(&capacity(None), mid), Some(ms(1_000)));
    assert_eq!(s.fail(&capacity(None), at(1.0, 0.5)), Some(ms(2_200)));
    assert_eq!(s.fail(&capacity(None), at(0.0, 0.5)), Some(ms(3_600)));
    assert_eq!(s.fail(&capacity(None), mid), None, "three capacity retries");
    assert_eq!(s.fail(&rpm(None), mid), Some(ms(1_000)), "spent capacity leaves the RPM retry");
    let mut s = send();
    assert_eq!(s.fail(&rpm(None), at(1.0, 1.0)), Some(ms(1_000)), "RPM wait is unjittered");
    assert_eq!(s.fail(&capacity(None), mid), Some(ms(1_000)), "a spent RPM retry leaves capacity");
    // Capacity advice is a floor and is never jittered.
    assert_eq!(send().fail(&capacity(Some(10)), at(0.5, 1.0)), Some(ms(1_000)));
    assert_eq!(send().fail(&capacity(Some(40_000)), at(1.0, 1.0)), Some(ms(40_000)));
    let mut s = send();
    s.fail(&capacity(None), mid);
    s.fail(&capacity(None), mid);
    assert_eq!(s.fail(&capacity(Some(20_000)), at(1.0, 1.0)), Some(ms(20_000)));
    // Cumulative cap: waited + advice may reach 60 s but not exceed it.
    let mut s = send();
    assert_eq!(s.fail(&capacity(Some(20_000)), mid), Some(ms(20_000)));
    assert_eq!(s.fail(&capacity(Some(40_000)), mid), Some(ms(40_000)), "exactly 60 s");
    let mut s = send();
    assert_eq!(s.fail(&capacity(Some(40_000)), mid), Some(ms(40_000)));
    assert_eq!(s.fail(&capacity(Some(40_000)), mid), None, "80 s exceeds the 60 s cap");
    let mut s = send();
    assert_eq!(s.fail(&capacity(None), at(1.0, 0.5)), Some(ms(1_100)));
    assert_eq!(s.fail(&capacity(Some(58_901)), mid), None, "1 100 + 58 901 exceeds the 60 s cap");

    // RPM quick retry: 1 s or the advice up to 60 s, unjittered.
    assert_eq!(send().fail(&rpm(Some(45_000)), at(0.0, 0.0)), Some(ms(45_000)));
    assert_eq!(send().fail(&rpm(Some(60_000)), mid), Some(ms(60_000)));
    assert_eq!(send().fail(&rpm(Some(60_001)), mid), None, "RPM advice over 60 s");
}
// Tools and approval

/// `root` is an existing, empty directory.
pub async fn check_file_service(fs: &dyn FileService, lanes: FsLanes, root: AbsPath) {
    let a = root.join("a.txt");
    let b = root.join("b.txt");
    let write = |path: &AbsPath, content: &[u8], precondition| WriteRequest { path: path.clone(), content: content.to_vec(), precondition };

    fs.write(lanes.durability, write(&a, b"one\ntwo\n", WritePrecondition::Absent)).await.expect("create");
    let err = fs.write(lanes.durability, write(&a, b"x", WritePrecondition::Absent)).await.expect_err("Absent on an existing file");
    assert_eq!(err.kind, FsErrorKind::PreconditionFailed { actual: Some(b"one\ntwo\n".to_vec()) });
    let err = fs.write(lanes.durability, write(&a, b"x", WritePrecondition::ContentEquals(b"stale".to_vec()))).await.expect_err("compare-and-set mismatch");
    assert!(matches!(err.kind, FsErrorKind::PreconditionFailed { .. }));
    fs.write(lanes.durability, write(&a, b"one\nneedle\n", WritePrecondition::ContentEquals(b"one\ntwo\n".to_vec()))).await.expect("compare-and-set match");

    let read = fs.read(lanes.interactive, a.clone(), ReadRange { offset: 4, max_len: Some(3) }).await.expect("read");
    assert_eq!((read.offset, read.bytes.as_slice(), read.total_len), (4, &b"nee"[..], 11));
    assert_eq!(fs.stat(lanes.interactive, a.clone()).await.expect("stat").len, 11);

    let err = fs
        .write_batch(lanes.durability, vec![write(&b, b"b", WritePrecondition::Absent), write(&a, b"lost", WritePrecondition::Absent)])
        .await
        .expect_err("one failed precondition fails the batch");
    assert!(matches!(err.kind, FsErrorKind::PreconditionFailed { .. }));
    let err = fs.stat(lanes.interactive, b.clone()).await.expect_err("batch wrote nothing");
    assert_eq!(err.kind, FsErrorKind::NotFound);

    let listed = fs.list_dir(lanes.interactive, root.clone()).await.expect("list");
    assert!(listed.iter().any(|e| e.path == a));

    fs.rename(lanes.durability, a.clone(), b.clone(), false).await.expect("rename");
    let walked = drain(
        fs.walk(
            lanes.maintenance,
            WalkRequest {
                root: root.clone(),
                recursive: true,
                include_hidden: false,
                respect_ignore: false,
                require_git: true,
                include_dirs: false,
                prune: Vec::new(),
                descent: Default::default(),
                server: None,
            },
        )
        .as_mut(),
    )
    .await;
    let walked: Vec<_> = walked.into_iter().map(|e| e.expect("walk entry").path).collect();
    assert_eq!(walked, vec![b.clone()]);

    let search = |pattern: &str, regex| SearchRequest {
        root: root.clone(),
        pattern: pattern.into(),
        regex,
        case_sensitive: true,
        include_globs: Vec::new(),
        exclude_globs: Vec::new(),
        include_hidden: false,
        respect_ignore: false,
        multiline: false,
        pcre2: false,
        binary_as_text: false,
        limit: None,
        first_per_file: false,
        only_matching: false,
        deadline: None,
        class: SearchClass::Interactive,
    };
    let found = drain(fs.search_text(lanes.maintenance, search("needle", false)).as_mut()).await;
    let found: Vec<_> = found.into_iter().map(|m| m.expect("match")).collect();
    assert_eq!(found.len(), 1);
    assert_eq!((found[0].line, found[0].column), (2, 1));

    let invalid = drain(fs.search_text(lanes.maintenance, search("(needle", true)).as_mut()).await;
    match invalid.as_slice() {
        [Err(FsError { kind: FsErrorKind::InvalidPattern { message }, .. })] => {
            assert!(message.starts_with("regex parse error"), "the parser's text passes through: {message}")
        }
        other => panic!("an unparsable regex is one InvalidPattern error, got {other:?}"),
    }

    fs.remove(lanes.durability, b.clone(), false).await.expect("remove");
    let err = fs.read(lanes.interactive, b, ReadRange::default()).await.expect_err("removed");
    assert_eq!(err.kind, FsErrorKind::NotFound);
}
