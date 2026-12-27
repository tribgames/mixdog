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
use super::keepalive::TransportKeepalive;
use super::ownership::Ownership;
use super::provider::DeliveryState;
use super::provider::ModelRequest;
use super::provider::ProviderAdapter;
use super::provider::ProviderError;
use super::provider::StreamEvent;
use super::provider::TransportFault;
use super::retry::Backoff;
use super::retry::RetryClass;
use super::retry::RetryPolicy;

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
    use crate::domain::provider::Content;
    use crate::domain::provider::Message;
    use crate::domain::provider::ProviderReplay;
    use crate::domain::provider::Role;
    use mixdog_protocol::ProviderId;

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
