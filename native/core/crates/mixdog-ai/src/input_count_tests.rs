use std::collections::VecDeque;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::mock::MockProvider;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_protocol::ProviderId;
use tokio::sync::Notify;

use super::*;

const BASE: u64 = 7;
const TOOL_OVERHEAD: u64 = 300;

/// A provider that counts a system text as its words, a tool as the words of its description, and answers `failures` first.
struct Counting {
    inner: MockProvider,
    asked: Mutex<Vec<String>>,
    failures: Mutex<VecDeque<(u16, Option<Duration>)>>,
    /// Text the provider refuses to count.
    refused: Option<&'static str>,
    /// Each call waits here when the count is slow.
    gate: Option<Arc<Notify>>,
    /// The engines of the accounts the counts are placed on, one for each batch; none left places a batch nowhere.
    accounts: Option<Mutex<VecDeque<Arc<Counting>>>>,
    /// What each batch was placed by.
    placed: Mutex<Vec<ModelRequest>>,
}

fn counting() -> Counting {
    Counting {
        inner: MockProvider::new([]),
        asked: Mutex::default(),
        failures: Mutex::default(),
        refused: None,
        gate: None,
        accounts: None,
        placed: Mutex::default(),
    }
}

fn words(text: &str) -> u64 {
    text.split_whitespace().count() as u64
}

#[async_trait]
impl InputCount for Counting {
    async fn count_on(&self, send: &ModelRequest) -> Result<CountOn, ProviderError> {
        self.placed.lock().unwrap().push(send.clone());
        let Some(accounts) = &self.accounts else { return Ok(CountOn::This) };
        Ok(accounts.lock().unwrap().pop_front().map_or(CountOn::Nowhere, |engine| CountOn::Account(engine)))
    }

    async fn count_input(&self, request: &ModelRequest) -> Result<u64, ProviderError> {
        let system: Vec<&str> = request
            .messages
            .iter()
            .filter(|message| message.role == Role::System)
            .map(|message| match &message.content {
                Content::Text(text) => &**text,
                Content::Parts(_) => panic!("a count sends plain text"),
            })
            .collect();
        let tools: Vec<&str> = request.tools.iter().map(|tool| tool.description.as_str()).collect();
        self.asked.lock().unwrap().push(format!("{}|{}", system.join(" "), tools.join(",")));
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        let failure = self.failures.lock().unwrap().pop_front().or_else(|| self.refused.filter(|text| system.contains(text)).map(|_| (400, None)));
        if let Some((status, retry_after)) = failure {
            let mut error = ProviderError::new(ErrorKind::Unknown, DeliveryState::Accepted);
            error.status = Some(status);
            error.retry_after = retry_after;
            return Err(error);
        }
        let overhead = if tools.is_empty() { 0 } else { TOOL_OVERHEAD };
        Ok(BASE + overhead + system.iter().chain(&tools).map(|text| words(text)).sum::<u64>())
    }
}

#[async_trait]
impl ProviderAdapter for Counting {
    fn id(&self) -> &ProviderId {
        self.inner.id()
    }
    fn codec(&self) -> &dyn WireCodec {
        self.inner.codec()
    }
    fn retry_policy(&self) -> &RetryPolicy {
        self.inner.retry_policy()
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        self.inner.keepalive()
    }
    fn release_send(&self, _: &str) {}
    async fn attempt(&self, _: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        unreachable!("a count is no model request")
    }
    fn input_count(&self) -> Option<&dyn InputCount> {
        Some(self)
    }
}

fn over(provider: &Arc<Counting>) -> Arc<PartCounter> {
    while_open(provider, |_| true)
}

fn while_open(provider: &Arc<Counting>, open: impl Fn(&str) -> bool + Send + Sync + 'static) -> Arc<PartCounter> {
    // The counts run on the test executor, which this installs.
    let _ = mixdog_rt::testing::tokens();
    let provider = Arc::clone(provider);
    PartCounter::new(move |_| Some(provider.clone() as Arc<dyn ProviderAdapter>), open, CountWatch::new())
}

fn route() -> CountRoute {
    CountRoute { provider: "anthropic".into(), model: "m".into(), account_pin: None, session_id: "s1".into(), bound: None }
}

fn tool(description: &str) -> ToolDefinition {
    ToolDefinition { description: description.into(), ..probe_tool("t") }
}

fn text(text: &str) -> Part {
    Part::Text(text.into())
}

/// Lets the run started by the last read end.
async fn settled(counter: &Arc<PartCounter>) {
    loop {
        let counting = counter.state().counting.values().any(|task| task.strong_count() > 0);
        if !counting {
            return;
        }
        tokio::task::yield_now().await;
    }
}

fn asked(provider: &Counting) -> Vec<String> {
    std::mem::take(&mut *provider.asked.lock().unwrap())
}

#[tokio::test]
async fn each_part_is_what_it_adds_to_a_request_and_the_tool_overhead_is_paid_once() {
    let provider = Arc::new(counting());
    let counter = over(&provider);
    let parts = || {
        vec![
            text("one two three"),
            Part::Tools { tools: vec![tool("a b")], with_overhead: true },
            Part::Tools { tools: vec![tool("c d e f")], with_overhead: false },
        ]
    };
    assert_eq!(counter.counts(&route(), parts()), [None, None, None], "the reader does not wait for a count");
    settled(&counter).await;
    assert_eq!(counter.counts(&route(), parts()), [Some(3), Some(TOOL_OVERHEAD + 2), Some(4)]);
}

#[tokio::test]
async fn only_a_part_whose_content_changed_is_counted_again() {
    let provider = Arc::new(counting());
    let counter = over(&provider);
    counter.counts(&route(), vec![text("kept text"), text("old")]);
    settled(&counter).await;
    asked(&provider);

    assert_eq!(counter.counts(&route(), vec![text("kept text"), text("old")]), [Some(2), Some(1)]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty(), "unchanged parts ask nothing");

    assert_eq!(counter.counts(&route(), vec![text("kept text"), text("new words")]), [Some(2), None]);
    settled(&counter).await;
    assert_eq!(asked(&provider), ["new words|"]);

    counter.counts(&CountRoute { model: "other".into(), ..route() }, vec![text("kept text")]);
    settled(&counter).await;
    assert_eq!(asked(&provider), ["|", "kept text|"], "another model counts for itself");
}

#[tokio::test]
async fn a_slow_count_holds_no_reader_and_is_asked_once() {
    let gate = Arc::new(Notify::new());
    let provider = Arc::new(Counting { gate: Some(gate.clone()), ..counting() });
    let counter = over(&provider);
    for _ in 0..3 {
        assert_eq!(counter.counts(&route(), vec![text("slow")]), [None]);
        tokio::task::yield_now().await;
    }
    assert_eq!(asked(&provider), ["|"], "one call is in flight whatever reads meanwhile");
    gate.notify_one();
    tokio::task::yield_now().await;
    gate.notify_one();
    settled(&counter).await;
    assert_eq!(counter.counts(&route(), vec![text("slow")]), [Some(1)]);
}

#[tokio::test]
async fn a_failed_count_leaves_the_route_alone_for_the_wait_the_provider_names() {
    crate::wall::set(Some(1_000));
    let provider = Arc::new(Counting { failures: Mutex::new([(429, Some(Duration::from_secs(5)))].into()), ..counting() });
    let counter = over(&provider);
    counter.counts(&route(), vec![text("a b")]);
    settled(&counter).await;
    assert_eq!(asked(&provider).len(), 1, "a refused run ends at its first call");
    crate::wall::set(Some(5_999));
    assert_eq!(counter.counts(&route(), vec![text("a b")]), [None]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty());
    crate::wall::set(Some(6_000));
    counter.counts(&route(), vec![text("a b")]);
    settled(&counter).await;
    assert_eq!(counter.counts(&route(), vec![text("a b")]), [Some(2)]);
}

#[tokio::test]
async fn a_route_without_the_endpoint_is_asked_once_and_refused_content_never_again() {
    crate::wall::set(Some(1_000));
    let provider = Arc::new(Counting { failures: Mutex::new([(404, None)].into()), ..counting() });
    let counter = over(&provider);
    counter.counts(&route(), vec![text("a")]);
    settled(&counter).await;
    asked(&provider);
    crate::wall::set(Some(u64::MAX / 2));
    counter.counts(&route(), vec![text("a")]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty());

    let provider = Arc::new(Counting { refused: Some("bad"), ..counting() });
    let counter = over(&provider);
    counter.counts(&route(), vec![text("bad"), text("good one")]);
    settled(&counter).await;
    asked(&provider);
    assert_eq!(counter.counts(&route(), vec![text("bad"), text("good one")]), [None, Some(2)]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty());
}

#[test]
fn the_oldest_counts_are_dropped_past_the_limit() {
    let mut state = State::default();
    for at in 0..=KEPT_COUNTS {
        state.counts.keep(Term::Text(at.to_string()).key(&route()), Some(1));
    }
    assert_eq!((state.counts.values.len(), state.counts.order.len()), (KEPT_COUNTS, KEPT_COUNTS));
    assert!(state.counts.get(&Term::Text("0".into()).key(&route())).is_none());
}

#[tokio::test]
async fn routes_whose_count_failed_are_bounded_and_a_dropped_one_is_asked_again() {
    crate::wall::set(Some(1_000));
    let provider = Arc::new(Counting { failures: Mutex::new((0..=KEPT_WAITS).map(|_| (404, None)).collect()), ..counting() });
    let counter = over(&provider);
    let of = |at: usize| CountRoute { model: at.to_string(), ..route() };
    for at in 0..=KEPT_WAITS {
        counter.counts(&of(at), vec![text("a")]);
        settled(&counter).await;
    }
    asked(&provider);
    {
        let state = counter.state();
        assert_eq!((state.waits.values.len(), state.waits.order.len(), state.counting.len()), (KEPT_WAITS, KEPT_WAITS, 0));
    }
    counter.counts(&of(KEPT_WAITS), vec![text("a")]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty(), "a kept route is left alone");
    counter.counts(&of(0), vec![text("a")]);
    settled(&counter).await;
    assert_eq!(asked(&provider), ["|", "a|"]);
}

#[tokio::test]
async fn a_batch_goes_whole_to_the_account_its_session_is_placed_on_and_nowhere_without_one() {
    let (first, second) = (Arc::new(counting()), Arc::new(counting()));
    let provider = Arc::new(Counting { accounts: Some(Mutex::new([first.clone(), second.clone()].into())), ..counting() });
    let counter = over(&provider);
    let bound = AccountRouting { provider: "anthropic".into(), account_id: "acct-a".into(), session_account_id: Some("acct-b".into()) };
    let route = CountRoute { account_pin: Some("pin".into()), bound: Some(bound.clone()), ..route() };
    counter.counts(&route, vec![text("one"), text("two words")]);
    settled(&counter).await;
    assert_eq!((asked(&provider).len(), asked(&first), asked(&second).len()), (0, vec!["|".to_owned(), "one|".into(), "two words|".into()], 0));
    let placed = std::mem::take(&mut *provider.placed.lock().unwrap());
    assert_eq!(placed.len(), 1, "the account is resolved once for the batch");
    assert_eq!((placed[0].options.session_id.as_deref(), placed[0].options.account_pin.as_deref()), (Some("s1"), Some("pin")));
    assert_eq!(placed[0].messages.iter().find_map(|message| message.account_routing.clone()), Some(bound));

    counter.counts(&route, vec![text("three")]);
    settled(&counter).await;
    assert_eq!((asked(&first).len(), asked(&second).len()), (0, 1));
    for _ in 0..2 {
        assert_eq!(counter.counts(&route, vec![text("four")]), [None]);
        settled(&counter).await;
    }
    assert_eq!((asked(&provider).len(), asked(&first).len(), asked(&second).len()), (0, 0, 0), "an unplaced session is counted nowhere");
}

/// The session ends while a count is on its way: the call in flight is its last, whatever parts are left, and a later read
/// of the ended session asks nothing. Another session on the route still counts.
#[tokio::test]
async fn nothing_more_of_a_session_is_sent_once_it_ended() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering::SeqCst;
    let gate = Arc::new(Notify::new());
    let provider = Arc::new(Counting { gate: Some(gate.clone()), ..counting() });
    let ended = Arc::new(AtomicBool::new(false));
    let over = ended.clone();
    let counter = while_open(&provider, move |session| session != "s1" || !over.load(SeqCst));
    counter.counts(&route(), vec![text("first"), text("second")]);
    while provider.asked.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    ended.store(true, SeqCst);
    gate.notify_one();
    settled(&counter).await;
    assert_eq!(asked(&provider), ["|"], "nothing of the session followed the call in flight");
    counter.counts(&route(), vec![text("first")]);
    settled(&counter).await;
    assert!(asked(&provider).is_empty());

    gate.notify_one();
    counter.counts(&CountRoute { session_id: "s2".into(), ..route() }, vec![text("other")]);
    settled(&counter).await;
    assert_eq!(asked(&provider), ["other|"]);
}

/// A read of another session on the route waits for the count under way, and each session is told on its own that nothing is
/// left to come.
#[tokio::test]
async fn a_session_read_behind_anothers_count_is_counted_after_it() {
    let gate = Arc::new(Notify::new());
    let provider = Arc::new(Counting { gate: Some(gate.clone()), ..counting() });
    let counter = over(&provider);
    let second = CountRoute { session_id: "s2".into(), ..route() };
    counter.counts(&route(), vec![text("first")]);
    counter.counts(&second, vec![text("replaced")]);
    counter.counts(&second, vec![text("other words")]);
    assert!(counter.watch.counting("s1") && counter.watch.counting("s2"));
    while counter.watch.counting("s2") {
        gate.notify_one();
        tokio::task::yield_now().await;
    }
    counter.watch.settled("s1").await;
    assert_eq!(asked(&provider), ["|", "first|", "other words|"], "the newest read of the session that waited");
    assert_eq!(counter.counts(&second, vec![text("other words")]), [Some(2)]);
    assert!(!counter.watch.counting("s2"), "nothing is left to come");
}

#[tokio::test]
async fn a_failed_count_gives_up_the_reads_that_wait_behind_it() {
    crate::wall::set(Some(1_000));
    let provider = Arc::new(Counting { failures: Mutex::new([(429, None)].into()), ..counting() });
    let counter = over(&provider);
    counter.counts(&route(), vec![text("first")]);
    counter.counts(&CountRoute { session_id: "s2".into(), ..route() }, vec![text("other")]);
    counter.watch.settled("s1").await;
    counter.watch.settled("s2").await;
    assert_eq!(asked(&provider).len(), 1);
}

#[test]
fn the_sessions_that_wait_are_bounded_and_a_dropped_one_has_nothing_to_come() {
    let watch = CountWatch::new();
    let mut queue = Queue::default();
    for at in 0..=QUEUED_SESSIONS {
        queue.put(&at.to_string(), watch.begin(&at.to_string()));
    }
    assert!(!watch.counting("0") && watch.counting("1"));
    assert_eq!(std::iter::from_fn(|| queue.next(|_| true)).count(), QUEUED_SESSIONS);
    assert!(!watch.counting("1"));
}
