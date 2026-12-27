use std::collections::VecDeque;
use std::sync::Mutex;

use serde_json::json;
use tokio::sync::mpsc;

use mixdog_core_session::session::testing::{HeldClock, awaiting};

use super::*;

type Published = (SectionName, Option<String>, SectionChange);

/// A publisher the test awaits.
struct Seen(mpsc::UnboundedSender<Published>);

impl StatePublisher for Seen {
    fn publish(&self, section: SectionName, key: Option<String>, change: SectionChange) {
        self.0.send((section, key, change)).unwrap();
    }
}

fn seen() -> (Arc<Seen>, mpsc::UnboundedReceiver<Published>) {
    let (sender, receiver) = mpsc::unbounded_channel();
    (Arc::new(Seen(sender)), receiver)
}

fn inline(published: Published) -> Value {
    inline_of(STATS_KEY, published)
}

fn inline_of(want: &str, published: Published) -> Value {
    let (section, key, change) = published;
    assert_eq!((section, key.as_deref()), (SectionName::Usage, Some(want)));
    let SectionChange::Set(bytes) = change else { panic!("the statistics fit the inline limit") };
    serde_json::from_slice(&bytes).unwrap()
}

/// Reads answered from a script, each stamped with the (virtual) time it began.
struct Scripted {
    began: Instant,
    answers: Mutex<VecDeque<Result<Value, String>>>,
    /// One message per read, sent as it begins.
    reads: mpsc::UnboundedSender<()>,
}

#[async_trait]
impl SectionSource for Scripted {
    async fn read(&self, _: &Clock) -> Result<Value, String> {
        let at = Instant::now() - self.began;
        self.reads.send(()).unwrap();
        let answer = self.answers.lock().unwrap().pop_front().expect("one scripted answer per read");
        answer.map(|mut value| {
            value["at"] = u64::try_from(at.as_millis()).unwrap().into();
            value
        })
    }
}

fn scripted(answers: Vec<Result<Value, String>>) -> (Arc<Scripted>, mpsc::UnboundedReceiver<()>) {
    let (reads, began) = mpsc::unbounded_channel();
    (Arc::new(Scripted { began: Instant::now(), answers: Mutex::new(answers.into()), reads }), began)
}

fn push_into(publisher: Arc<Seen>) -> UsagePush {
    UsagePush::new(publisher, Arc::new(|| 0))
}

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap()
}

/// The next message of `rx` (`what` is what it carries), failing by assertion if the feed that should send it ends first, or if it
/// has not come by the wait's deadline: a feed that stops (or panics) without sending, or that waits for a time nobody advances to,
/// is the test's failure with its output shown, not a wait with no end. The tests hold the clock, so time moves only by their advance.
async fn next<T>(what: &str, rx: &mut mpsc::UnboundedReceiver<T>, feed: &mut tokio::task::JoinHandle<()>) -> T {
    mixdog_core_session::session::testing::awaiting(|| what.to_owned(), async {
        tokio::select! {
            biased;
            message = rx.recv() => message.expect("the channel closed"),
            ended = feed => panic!("the feed ended before {what}: {ended:?}"),
        }
    })
    .await
}

/// How many reads have begun since the last count.
fn began<T>(reads: &mut mpsc::UnboundedReceiver<T>) -> usize {
    let mut count = 0;
    while reads.try_recv().is_ok() {
        count += 1;
    }
    count
}

/// Moves the held clock to `interval` after `from`, in two steps with the first one tick short of it: nothing may read before the
/// interval has ended (each advance gives the feed its turn before it returns), and the read comes at the end of it.
async fn through<T>(interval: Duration, reads: &mut mpsc::UnboundedReceiver<T>) {
    tokio::time::advance(interval - Duration::from_millis(1)).await;
    assert_eq!(began(reads), 0, "no read before the interval since the previous one began has ended");
    tokio::time::advance(Duration::from_millis(1)).await;
}
#[tokio::test(start_paused = true)]
async fn changes_are_published_at_a_bounded_rate_and_an_unchanged_ledger_is_never_read() {
    let _held = HeldClock::hold();
    let (source, mut reads) = scripted(vec![Ok(json!({})), Ok(json!({})), Ok(json!({}))]);
    let (publisher, mut published) = seen();
    let (changed, changes) = super::changes();
    let mut feed = tokio::spawn(run(Arc::downgrade(&source), STATS_KEY, changes, None, push_into(publisher), REFRESH_INTERVAL));

    // The first value is published at startup, with no change to wait for.
    assert_eq!(inline(next("the startup publication", &mut published, &mut feed).await)["at"], 0);
    assert_eq!(began(&mut reads), 1);

    // A storm of changes inside the interval is one read, when the interval since the previous read began ends.
    for _ in 0..1000 {
        changed.usage_changed();
    }
    through(REFRESH_INTERVAL, &mut reads).await;
    assert_eq!(inline(next("the storm's publication", &mut published, &mut feed).await)["at"], ms(REFRESH_INTERVAL));
    assert_eq!(began(&mut reads), 1, "a thousand changes were one read");

    // Nothing changed for a long time: no read. The next change is read at once, not a whole interval later.
    tokio::time::advance(REFRESH_INTERVAL * 5).await;
    assert_eq!(began(&mut reads), 0, "no change, no read");
    changed.usage_changed();
    assert_eq!(inline(next("the late change's publication", &mut published, &mut feed).await)["at"], ms(REFRESH_INTERVAL * 6));
    assert!(published.try_recv().is_err(), "three reads for three bursts of changes");
}

#[tokio::test(start_paused = true)]
async fn dashboard_feed_bounds_followups_when_upstream_never_clears_elapsed_reset() {
    let _held = HeldClock::hold();
    let started = Instant::now();
    let base_ms: i64 = 1_700_000_000_000;
    let clock: Clock = Arc::new(move || base_ms + i64::try_from((Instant::now() - started).as_millis()).unwrap());

    let stuck = || {
        Ok(json!({
            "rows": [{
                "id": "openai-oauth",
                "windows": [{ "label": "5H", "usedPct": 100, "resetAt": base_ms + 10_000 }]
            }]
        }))
    };
    let answers: Vec<_> = (0..=RESET_FOLLOWUP_DELAYS.len() + 2).map(|_| stuck()).collect();
    let (source, mut reads) = scripted(answers);
    let (publisher, mut published) = seen();
    let (changed, changes) = super::changes();
    let push = UsagePush::new(publisher, clock);
    let mut feed = tokio::spawn(run(Arc::downgrade(&source), DASHBOARD_KEY, changes, None, push, DASHBOARD_INTERVAL));

    // Startup read.
    inline_of(DASHBOARD_KEY, next("startup", &mut published, &mut feed).await);
    assert_eq!(began(&mut reads), 1);

    // Initial post-reset wakeup.
    through(Duration::from_secs(10) + RESET_SETTLE_DELAY, &mut reads).await;
    inline_of(DASHBOARD_KEY, next("post-reset wakeup", &mut published, &mut feed).await);
    assert_eq!(began(&mut reads), 1);

    // Each bounded follow-up runs once.
    for (idx, delay) in RESET_FOLLOWUP_DELAYS.iter().enumerate() {
        through(*delay, &mut reads).await;
        inline_of(DASHBOARD_KEY, next(&format!("follow-up {idx}"), &mut published, &mut feed).await);
        assert_eq!(began(&mut reads), 1);
    }

    // After bounded follow-ups exhaust, no spin loop occurs.
    tokio::time::advance(DASHBOARD_INTERVAL * 10).await;
    assert_eq!(began(&mut reads), 0, "no further reads after bounded follow-ups exhaust");
    assert!(published.try_recv().is_err());

    drop(changed);
    awaiting(|| "the feed to exit cleanly when the writer drops".to_owned(), feed).await.unwrap();
}
