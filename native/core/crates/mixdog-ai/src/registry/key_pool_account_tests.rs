//! The pool over an account provider's engines ([`AccountEngines`]): the walk an OAuth provider's send takes.

use std::collections::HashMap;

use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::ProviderState;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;

use super::*;
use crate::accounts::AccountStore;
use crate::oauth::CredentialIo;
use crate::oauth::pace::FakePace;
use crate::providers::compat::profile::CompatProfile;
use crate::providers::compat::profile::CredentialKind;

const PROVIDER: &str = "anthropic-oauth";
const ID_A: &str = "11111111-1111-4111-8111-111111111111";
const ID_B: &str = "22222222-2222-4222-8222-222222222222";

struct NoCodec;
impl WireCodec for NoCodec {
    fn transport(&self) -> mixdog_core_api::domain::keepalive::TransportKind {
        mixdog_core_api::domain::keepalive::TransportKind::Http1
    }
    fn encode(&self, _: &ModelRequest) -> Result<WireRequest, ProviderError> {
        unreachable!()
    }
    fn decoder(&self, _: &ModelRequest) -> Box<dyn WireDecoder> {
        unreachable!()
    }
    fn classify(&self, _: &ErrorResponse) -> ProviderError {
        unreachable!()
    }
}

/// One account's engine: refuses with its scripted error, else answers `text`; keeps what each request carried.
struct Engine {
    id: ProviderId,
    refusal: Option<ProviderError>,
    text: &'static str,
    /// Whether each request it was sent carried the session's provider state.
    states: Mutex<Vec<bool>>,
    /// The provider state each request it was sent carried.
    seen: Mutex<Vec<Option<ProviderState>>>,
    /// The history each request it was sent carried.
    histories: Mutex<Vec<Vec<Message>>>,
    released: Mutex<Vec<String>>,
    loops: Mutex<u32>,
    recovered: Mutex<u32>,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    /// The provider's own listing, when this engine is the provider's own adapter that lists.
    listing: Option<Arc<Live>>,
    /// Held once by the engine and once by each of its answers not yet dropped.
    held: Arc<()>,
}

/// A listing whose credential names no account (an imported Claude CLI login without `identity.id`): it lists live.
#[derive(Default)]
struct Live {
    fetches: std::sync::atomic::AtomicUsize,
}

#[async_trait]
impl ModelListing for Live {
    async fn list_models(&self) -> Result<Vec<mixdog_core_api::domain::provider::ModelRecord>, ProviderError> {
        self.fetches.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(vec![mixdog_core_api::domain::provider::ModelRecord::new("claude-live-model")])
    }
}

fn engine(text: &'static str, refusal: Option<ProviderError>) -> Arc<Engine> {
    Arc::new(Engine {
        id: ProviderId::from(PROVIDER),
        refusal,
        text,
        states: Mutex::default(),
        seen: Mutex::default(),
        histories: Mutex::default(),
        released: Mutex::default(),
        loops: Mutex::default(),
        recovered: Mutex::default(),
        policy: CompatProfile::plain("custom", "http://127.0.0.1/v1", CredentialKind::Keyless).retry_policy(),
        keepalive: KeepaliveSchedule::SPEC,
        listing: None,
        held: Arc::default(),
    })
}

/// An answer's events; `_held` counts the answers of its engine that are not yet dropped.
struct Events {
    events: VecDeque<StreamEvent>,
    _held: Arc<()>,
}

#[async_trait]
impl ModelStream for Events {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        self.events.pop_front().map(Ok)
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _: Arc<dyn Fn() + Send + Sync>) {}
}

#[async_trait]
impl ProviderAdapter for Engine {
    fn release_send(&self, _group: &str) {}
    fn begin_loop(&self) {
        *self.loops.lock().unwrap() += 1;
    }
    fn release_session(&self, session_id: &str) {
        self.released.lock().unwrap().push(session_id.to_owned());
    }
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        &NoCodec
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    fn input_count(&self) -> Option<&dyn InputCount> {
        Some(self)
    }
    fn models(&self) -> Option<&dyn ModelListing> {
        self.listing.as_deref().map(|listing| listing as &dyn ModelListing)
    }
    /// The re-issue after a spent ladder is counted apart and answers, whatever the attempts were refused with.
    async fn recover_spent(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        *self.recovered.lock().unwrap() += 1;
        self.keep(&request);
        Ok(self.answer())
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.keep(&request);
        if let Some(refusal) = &self.refusal {
            return Err(refusal.clone());
        }
        Ok(self.answer())
    }
}

/// Counts as many tokens as its answer has letters.
#[async_trait]
impl InputCount for Engine {
    async fn count_input(&self, _: &ModelRequest) -> Result<u64, ProviderError> {
        Ok(self.text.len() as u64)
    }
}

impl Engine {
    fn keep(&self, request: &ModelRequest) {
        self.states.lock().unwrap().push(request.options.provider_state.is_some());
        self.seen.lock().unwrap().push(request.options.provider_state.clone());
        self.histories.lock().unwrap().push(request.messages.clone());
    }

    fn answer(&self) -> Box<dyn ModelStream> {
        // Every answer reports a state of its own, as a Responses engine reports its slot.
        let state = ProviderState { gemini: None, rest: [("slot".to_owned(), self.text.into())].into_iter().collect() };
        let events = [
            StreamEvent::TextDelta(self.text.into()),
            StreamEvent::ProviderState(state),
            StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None },
        ];
        Box::new(Events { events: events.into(), _held: Arc::clone(&self.held) })
    }
}

/// The accounts' engines as the builder's `OAuthEngines` hands them out, without the credential files.
struct Engines {
    rotation: Option<AccountRotation>,
    by_account: HashMap<String, Arc<Engine>>,
    handed: Mutex<Vec<String>>,
    /// The provider's current account.
    home: Mutex<String>,
    /// The account the roster's selection moves to the moment an engine is handed out: after the pool chose the
    /// request's state, before the engine reads its credential.
    moves_to: Option<String>,
    /// A custom-key pool's rule for a state no row stamped.
    owns_unstamped: bool,
}

fn engines(rotation: Option<AccountRotation>, by_account: &[(&str, &Arc<Engine>)]) -> Arc<Engines> {
    moving(rotation, by_account, None)
}

fn moving(rotation: Option<AccountRotation>, by_account: &[(&str, &Arc<Engine>)], moves_to: Option<&str>) -> Arc<Engines> {
    Arc::new(Engines {
        rotation,
        by_account: by_account.iter().map(|(id, engine)| ((*id).to_owned(), Arc::clone(engine))).collect(),
        handed: Mutex::default(),
        home: Mutex::new(ID_A.to_owned()),
        moves_to: moves_to.map(str::to_owned),
        owns_unstamped: false,
    })
}

#[async_trait]
impl AccountEngines for Engines {
    fn rotation(&self) -> Option<AccountRotation> {
        self.rotation.clone()
    }
    async fn pinned(&self, account: &str) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        self.handed.lock().unwrap().push(account.to_owned());
        if let Some(next) = &self.moves_to {
            next.clone_into(&mut self.home.lock().unwrap());
        }
        Ok(self.by_account[account].clone())
    }
    fn built(&self) -> Vec<Arc<dyn ProviderAdapter>> {
        let handed = self.handed.lock().unwrap();
        self.by_account.iter().filter(|(id, _)| handed.contains(id)).map(|(_, engine)| engine.clone() as Arc<dyn ProviderAdapter>).collect()
    }
    async fn home(&self) -> String {
        self.home.lock().unwrap().clone()
    }
    fn owns_unstamped_state(&self) -> bool {
        self.owns_unstamped
    }
}

fn quota_refusal() -> ProviderError {
    let mut error = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::Accepted);
    error.status = Some(429);
    error.message = "This request would exceed your account's rate limit.".into();
    error
}

fn request() -> Arc<ModelRequest> {
    request_with(Some(stamped(ProviderState::default(), PROVIDER, ID_A)))
}

fn made(text: &str) -> ProviderState {
    ProviderState { gemini: None, rest: [("slot".to_owned(), text.into())].into_iter().collect() }
}

/// The row a state is stamped as.
fn owner(state: &ProviderState) -> Option<&str> {
    state.rest.get(STATE_ACCOUNT)?.as_str()
}

fn request_with(provider_state: Option<ProviderState>) -> Arc<ModelRequest> {
    let options = RequestOptions { session_id: Some("s1".into()), provider_state, ..RequestOptions::default() };
    Arc::new(ModelRequest { model: "claude-haiku-5-5".into(), messages: Vec::new(), tools: Vec::new(), options })
}

async fn drain(mut stream: Box<dyn ModelStream>) -> Vec<StreamEvent> {
    let mut events = Vec::new();
    while let Some(event) = stream.next().await {
        events.push(event.expect("an event"));
    }
    events
}

/// Without a bound rotation the send is the provider's current account's, on the engine pinned to that account: the
/// provider's own engine, which follows the selection at each credential read, sends nothing.
#[tokio::test]
async fn without_a_bound_rotation_the_current_account_sends_on_its_pinned_engine() {
    let (primary, a) = (engine("primary", None), engine("a", None));
    let engines = engines(None, &[(ID_A, &a)]);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary.clone(), engines.clone());
    let events = drain(pool.attempt(request()).await.unwrap()).await;
    assert!(matches!(&events[0], StreamEvent::TextDelta(text) if text == "a"));
    assert_eq!(*engines.handed.lock().unwrap(), [ID_A]);
    assert!(primary.states.lock().unwrap().is_empty());
    assert_eq!(*a.states.lock().unwrap(), [true], "A is sent the state it produced");
}

/// Counts go out where the session's own next send goes out: on the account its history binds it to or the route is pinned
/// to, not on the one selected now. A session that is bound to none, or whose account cannot serve, is counted nowhere.
#[tokio::test]
async fn a_count_goes_out_on_the_account_the_sessions_sends_are_bound_to() {
    use mixdog_core_api::domain::input_count::CountOn;
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Role;
    let (primary, a, b) = (engine("primary", None), engine("a", None), engine("bb", None));
    let dir = tempfile::tempdir().unwrap();
    let (store, rotation) = roster(&dir).await;
    store.change(PROVIDER, crate::accounts::AccountChange { policy: Some(crate::accounts::Policy::Headroom), ..Default::default() }).await.unwrap();
    assert_eq!(store.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_A));
    let engines = engines(Some(rotation), &[(ID_A, &a), (ID_B, &b)]);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, engines.clone());
    let count = pool.input_count().expect("the pool forwards the count");
    let mut bound = (*request()).clone();
    let mut answer = Message::new(Role::Assistant, Content::Text("t".into()));
    answer.account_routing = Some(AccountRouting { provider: PROVIDER.into(), account_id: ID_A.into(), session_account_id: Some(ID_B.into()) });
    bound.messages = vec![answer];
    assert_eq!(count.count_input(&bound).await.unwrap(), 2, "the session is B's");
    let mut pinned = bound.clone();
    pinned.options.account_pin = Some(ID_A.into());
    assert_eq!(count.count_input(&pinned).await.unwrap(), 1, "a pin decides over the history");
    assert!(matches!(count.count_on(&request()).await.unwrap(), CountOn::Nowhere), "nothing says whose the session is");
    pinned.options.account_pin = Some("gone".into());
    assert!(matches!(count.count_on(&pinned).await.unwrap(), CountOn::Nowhere));
    assert_eq!(*engines.handed.lock().unwrap(), [ID_B, ID_A]);

    // The account the session's own send bound it to stands over what its stored history says.
    let mut sent = bound.clone();
    sent.messages[0].account_routing.as_mut().unwrap().session_account_id = Some(ID_A.into());
    drain(pool.attempt(Arc::new(sent)).await.unwrap()).await;
    assert_eq!(count.count_input(&bound).await.unwrap(), 1);
}

/// The current account's send is sent the state that account produced and not another's (`servedBy(providerState) ===
/// row.id`, else none). Outside a roster walk the state it reports carries no stamp, as Node's `account('default').send`.
#[tokio::test]
async fn the_current_account_is_sent_only_its_own_state() {
    let (primary, a) = (engine("primary", None), engine("a", None));
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, engines(None, &[(ID_A, &a)]));

    let events = drain(pool.attempt(request_with(Some(stamped(made("b"), PROVIDER, ID_B)))).await.unwrap()).await;

    assert_eq!(*a.seen.lock().unwrap(), [None], "the current account (A) is not sent B's state");
    let left = reported(&events);
    assert_eq!((slot(&Some(left.clone())), owner(&left)), (Some("a"), None));
}

/// The re-issue after a spent ladder goes out on the row the send's latest attempt went out on, as Node's runs inside
/// that row's `account(row.id).send`, with that row's state: the selection moving after the attempt does not move it,
/// and neither does the current row the roster walk left. Its answer is stamped as that row's inside a roster walk only.
#[tokio::test]
async fn a_recovery_goes_out_on_the_row_the_attempt_went_out_on() {
    let (primary, a, b) = (engine("primary", None), engine("a", None), engine("b", None));
    // The selection moves to B the moment A's engine is handed out.
    let engines = moving(None, &[(ID_A, &a), (ID_B, &b)], Some(ID_B));
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary.clone(), engines.clone());
    let request = request_with(Some(stamped(made("of a"), PROVIDER, ID_A)));
    drain(pool.attempt(request.clone()).await.unwrap()).await;

    let events = drain(pool.recover_spent(request).await.unwrap()).await;

    assert_eq!(*engines.handed.lock().unwrap(), [ID_A, ID_A]);
    assert_eq!((*a.recovered.lock().unwrap(), *b.recovered.lock().unwrap(), primary.states.lock().unwrap().len()), (1, 0, 0));
    assert_eq!(slot(&a.seen.lock().unwrap()[1]), Some("of a"), "A's engine is sent A's state");
    assert_eq!(owner(&reported(&events)), None, "no roster walk: the answer's state carries no stamp");
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::AccountRouting(_))));

    // Inside a roster walk: A is at its limit, B's ladder is spent; the re-issue is B's though A is still the current row.
    // A message without routing was A's for the attempt, and stays A's for the re-issue though the selection moved to B.
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let mut spent = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    spent.message = "the stream ladder is spent".into();
    let (a, b) = (engine("a", Some(quota_refusal())), engine("b", Some(spent)));
    let engines = moving(Some(rotation), &[(ID_A, &a), (ID_B, &b)], None);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, engine("primary", None), engines.clone());
    let mut unstamped = Message::new(mixdog_core_api::domain::provider::Role::Assistant, mixdog_core_api::domain::provider::Content::Text("t".into()));
    unstamped.thinking_blocks = Some(serde_json::json!([{ "type": "thinking", "thinking": "a's", "signature": "sig-a" }]));
    let mut request = (*request_with(Some(stamped(made("of a"), PROVIDER, ID_A)))).clone();
    request.messages = vec![unstamped];
    let request = Arc::new(request);
    if let Ok(mut stream) = pool.attempt(request.clone()).await {
        while let Some(Ok(_)) = stream.next().await {}
    }
    ID_B.clone_into(&mut engines.home.lock().unwrap());

    let events = drain(pool.recover_spent(request).await.unwrap()).await;

    assert_eq!(*engines.handed.lock().unwrap(), [ID_A, ID_B, ID_B]);
    assert_eq!((*a.recovered.lock().unwrap(), *b.recovered.lock().unwrap()), (0, 1));
    assert_eq!(b.seen.lock().unwrap()[1], None, "B is not sent A's state");
    let histories = b.histories.lock().unwrap();
    assert_eq!(
        (histories[0][0].thinking_blocks.as_ref(), histories[1][0].thinking_blocks.as_ref()),
        (None, None),
        "A's thinking reaches neither B's attempt nor its re-issue"
    );
    drop(histories);
    assert_eq!(owner(&reported(&events)), Some(ID_B));
    assert!(events.iter().any(|e| matches!(e, StreamEvent::AccountRouting(routing) if routing.account_id == ID_B)));
}

/// The primary key of a custom provider, as one fixed engine.
struct Own(Arc<Engine>);

#[async_trait]
impl OwnKey for Own {
    async fn pinned(&self) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        Ok(self.0.clone())
    }
    fn built(&self) -> Option<Arc<dyn ProviderAdapter>> {
        Some(self.0.clone())
    }
}

/// A Chat turn another key served goes to the primary key with its `reasoningContent` and the field it goes out as,
/// which the wire needs, and without that key's opaque `reasoningDetails`.
#[tokio::test]
async fn another_keys_chat_replay_keeps_only_its_reasoning_text() {
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Role;
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let primary = engine("primary", None);
    let pool = KeyPoolAdapter::new("custom-x", engine("unused", None), Arc::new(Own(primary.clone())), Vec::new(), rotation);
    let mut turn = Message::new(Role::Assistant, Content::Text("t".into()));
    let owner_id = ProviderId::from("custom-x");
    turn.push_replay(ProviderReplay {
        owner: owner_id.clone(),
        items: serde_json::json!({ "reasoningContent": "why", "reasoningField": "reasoning", "reasoningDetails": [{ "type": "reasoning.encrypted", "data": "of-key-2" }] }),
    });
    turn.account_routing = Some(AccountRouting { provider: "custom-x".into(), account_id: "key-2".into(), session_account_id: None });
    let mut request = (*request_with(None)).clone();
    request.messages = vec![turn];

    drain(pool.attempt(Arc::new(request)).await.unwrap()).await;

    let sent = primary.histories.lock().unwrap()[0][0].provider_replay().to_vec();
    let kept = ProviderReplay { owner: owner_id, items: serde_json::json!({ "reasoningContent": "why", "reasoningField": "reasoning" }) };
    assert_eq!(sent, [Arc::new(kept)]);
}

/// A wrapper that leaves a provider method to the trait's default answers for the provider wrongly (a retry ladder of
/// the default length, a recovery that never runs): every method of the trait is forwarded.
#[test]
fn the_pool_forwards_every_provider_method() {
    let source = include_str!("key_pool.rs");
    let forwarded = source.split("impl ProviderAdapter for KeyPoolAdapter").nth(1).expect("the adapter's impl");
    let api = include_str!("../../../mixdog-core-api/src/domain/provider.rs");
    let methods = api.split("pub trait ProviderAdapter").nth(1).expect("the trait").split("\n}\n").next().unwrap();
    let missing: Vec<&str> = methods
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("async fn ").or_else(|| line.trim_start().strip_prefix("fn ")))
        .filter_map(|rest| rest.split('(').next())
        .filter(|name| !forwarded.contains(&format!("fn {name}(")))
        .collect();
    assert!(missing.is_empty(), "not forwarded: {missing:?}");
}

async fn roster(dir: &tempfile::TempDir) -> (AccountStore, AccountRotation) {
    let tokens = mixdog_rt::testing::tokens();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    store.register(PROVIDER, ID_A, "A", false).await.unwrap();
    store.register(PROVIDER, ID_B, "B", false).await.unwrap();
    let pace = Arc::new(FakePace { now: std::sync::atomic::AtomicU64::new(1_800_000_000_000), ..FakePace::default() });
    (store.clone(), AccountRotation::new(store, Arc::new(NoMeter), pace))
}
#[tokio::test]
async fn an_account_at_its_limit_hands_the_same_request_to_the_next_account() {
    let dir = tempfile::tempdir().unwrap();
    let (store, rotation) = roster(&dir).await;
    let (primary, a, b) = (engine("primary", None), engine("a", Some(quota_refusal())), engine("b", None));
    let engines = engines(Some(rotation), &[(ID_A, &a), (ID_B, &b)]);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary.clone(), engines.clone());

    let events = drain(pool.attempt(request()).await.expect("the next account answers")).await;

    // The selected account was asked first, refused for quota, and the request went on to the other one.
    assert_eq!(*engines.handed.lock().unwrap(), [ID_A, ID_B]);
    assert!(primary.states.lock().unwrap().is_empty(), "the following engine sends nothing once a rotation is bound");
    let texts: Vec<&str> = events.iter().filter_map(|e| if let StreamEvent::TextDelta(text) = e { Some(text.as_str()) } else { None }).collect();
    assert_eq!(texts, ["b"]);
    assert!(
        events
            .iter()
            .any(|e| matches!(e, StreamEvent::AccountStage(AccountStage::Switching { message }) if message.ends_with("switching to the next account"))),
        "the caller is told the pool moves on"
    );
    assert!(
        events.iter().any(|e| matches!(e, StreamEvent::AccountRouting(routing) if routing.provider == PROVIDER && routing.account_id == ID_B)),
        "the answer names the account that served it"
    );
    assert!(matches!(events.last(), Some(StreamEvent::Completed { .. })), "the serving attempt's end comes last");
    // The session's provider state is its own account's: the account that takes over sends without it.
    assert_eq!((a.states.lock().unwrap().clone(), b.states.lock().unwrap().clone()), (vec![true], vec![false]));
    // The fallback is the provider's account from now on, and the spent one is blocked for the model.
    let saved = store.pool(PROVIDER).await.unwrap();
    assert_eq!(saved.selected_id.as_deref(), Some(ID_B));
    assert!(!saved.account(ID_A).unwrap().blocks().is_empty(), "the spent account is blocked");

    // A session's release reaches every account engine that sent for it.
    pool.release_session("s1");
    for served in [&a, &b, &primary] {
        assert_eq!(*served.released.lock().unwrap(), ["s1"]);
    }
}

/// A held front reaches no other account than the one that was last sent it: neither the next of a walk, nor the current one
/// a session returns to. Written anew it goes where the pool sends it.
#[tokio::test]
async fn a_held_front_is_sent_to_no_other_account() {
    use mixdog_core_api::domain::cache_tail::TailRefusal;
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let (a, b) = (engine("a", Some(quota_refusal())), engine("b", None));
    let engines_of = |rotation| engines(rotation, &[(ID_A, &a), (ID_B, &b)]);
    let served_by = |account: &str, front_held: bool| {
        let mut request = (*request()).clone();
        let mut answer = Message::new(mixdog_core_api::domain::provider::Role::Assistant, mixdog_core_api::domain::provider::Content::Text("t".into()));
        answer.account_routing = Some(AccountRouting { provider: PROVIDER.into(), account_id: account.into(), session_account_id: None });
        request.messages = vec![answer];
        request.options.front_held = front_held;
        Arc::new(request)
    };
    let refusal = async |pool: &KeyPoolAdapter, request| match pool.attempt(request).await {
        Err(error) => error.tail_refusal,
        Ok(mut stream) => loop {
            match stream.next().await {
                Some(Ok(_)) => {}
                Some(Err(error)) => break error.tail_refusal,
                None => break None,
            }
        },
    };
    let pool = KeyPoolAdapter::with_engines(PROVIDER, engine("primary", None), engines_of(Some(rotation)));
    assert_eq!(refusal(&pool, served_by(ID_A, true)).await, Some(TailRefusal::AccountMoved));
    assert_eq!((a.states.lock().unwrap().len(), b.states.lock().unwrap().len()), (1, 0), "nothing was sent to B");
    assert_eq!(refusal(&pool, served_by(ID_A, false)).await, None);
    assert_eq!(refusal(&pool, served_by(ID_B, true)).await, None);
    assert_eq!(b.states.lock().unwrap().len(), 2);

    let current = KeyPoolAdapter::with_engines(PROVIDER, engine("primary", None), engines_of(None));
    assert_eq!(refusal(&current, served_by(ID_B, true)).await, Some(TailRefusal::AccountMoved), "the return to A");
    assert_eq!(a.states.lock().unwrap().len(), 1);
}

fn reported(events: &[StreamEvent]) -> ProviderState {
    events.iter().find_map(|e| if let StreamEvent::ProviderState(state) = e { Some(state.clone()) } else { None }).expect("the answer's state")
}

/// The local refusal a proven exhaustion makes before the wire keeps the reset the proof found.
#[test]
fn a_local_exhaustion_refusal_keeps_the_proven_reset() {
    use crate::accounts::rotation::{Cause, PoolError, QuotaExhausted};
    let refusal = pool_error(PoolError {
        cause: Cause::AccountsExhausted { use_credits: false },
        quota_exhausted: Some(QuotaExhausted { provider: "p".into(), model: "m".into(), reset_at: Some(1_900_000_000_000), limit_scope: None, hold: None }),
    });
    assert_eq!(refusal.kind, ErrorKind::QuotaExhausted);
    assert_eq!(refusal.delivery, DeliveryState::NotSent);
    assert_eq!(refusal.reset_at, Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000)));
}

/// A custom provider whose last additional key was removed sends on its primary key alone: a route pinned to the
/// removed key is told its account is gone, before the wire and in the hop's verdict, and the primary key sends nothing.
#[tokio::test]
async fn a_pin_to_a_removed_additional_key_is_missing_not_sent_on_the_primary_key() {
    use mixdog_core_api::domain::provider::QuotaHold;
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let primary = engine("primary", None);
    let pool = KeyPoolAdapter::new("custom-x", engine("unused", None), Arc::new(Own(primary.clone())), Vec::new(), rotation);
    let pinned = |account: &str| {
        let mut request = (*request_with(None)).clone();
        request.options.account_pin = Some(account.to_owned());
        Arc::new(request)
    };
    let Err(refused) = pool.attempt(pinned("key-2")).await else { panic!("a pin to a removed key is refused") };
    assert_eq!((refused.kind, refused.quota_hold), (ErrorKind::QuotaExhausted, Some(QuotaHold::PinMissing)));
    assert!(primary.histories.lock().unwrap().is_empty(), "the primary key sends nothing");
    assert_eq!(pool.quota_eligibility("m", Some("key-2")).await, Some(false));
    assert_eq!(pool.quota_exhaustion_info("m", Some("key-2")).await.and_then(|info| info.hold), Some(QuotaHold::PinMissing));
    drain(pool.attempt(pinned("default")).await.expect("a pin to the primary key sends on it")).await;
    assert_eq!(primary.histories.lock().unwrap().len(), 1);
}

/// A provider whose meters do not prove its limits still knows the caps its user set: with every account at its cap the
/// route is not eligible and the hold is the cap, so a ready fallback is taken; with one account under its cap nothing is
/// claimed.
#[tokio::test]
async fn caps_holding_every_account_rule_out_a_provider_whose_meters_prove_nothing() {
    use crate::accounts::AccountChange;
    use crate::accounts::QuotaWindowInput;
    use mixdog_core_api::domain::provider::QuotaHold;
    const GROK: &str = "grok-oauth";
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    let now = 1_800_000_000_000_i64;
    let pace = Arc::new(FakePace { now: std::sync::atomic::AtomicU64::new(now as u64), ..FakePace::default() });
    let reading = |used: f64| vec![QuotaWindowInput { label: "5H".into(), used_pct: Some(used), reset_at: Some(now + 600_000), ..QuotaWindowInput::default() }];
    for id in [ID_A, ID_B] {
        store.register(GROK, id, id, false).await.unwrap();
        store.change(GROK, AccountChange { usage_cap: Some((id.into(), Some(80))), ..AccountChange::default() }).await.unwrap();
        store.record_usage(GROK, id, reading(85.0)).await.unwrap();
    }
    let (a, b) = (engine("a", None), engine("b", None));
    let rotation = AccountRotation::new(store.clone(), Arc::new(NoMeter), pace);
    let pool = KeyPoolAdapter::with_engines(GROK, engine("primary", None), engines(Some(rotation), &[(ID_A, &a), (ID_B, &b)]));
    assert_eq!(pool.quota_eligibility("grok-4", None).await, Some(false));
    assert_eq!(pool.quota_exhaustion_info("grok-4", None).await.and_then(|info| info.hold), Some(QuotaHold::Cap { percent: 80 }));
    store.record_usage(GROK, ID_B, reading(40.0)).await.unwrap();
    assert_eq!(pool.quota_eligibility("grok-4", None).await, None, "an account under its cap leaves the verdict to the send");
}

#[tokio::test]
async fn openai_oauth_bound_plan_evidence_judges_only_matching_stamped_readings() {
    use crate::accounts::AccountChange;
    use crate::accounts::QuotaWindowInput;
    const OPENAI: &str = "openai-oauth";
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let now = 1_800_000_000_000_i64;
    let reset_at = now + 600_000;
    let pace = Arc::new(FakePace { now: std::sync::atomic::AtomicU64::new(now as u64), ..FakePace::default() });
    let store = AccountStore::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }).with_clock(pace.clone());
    store.register(OPENAI, ID_A, "A", false).await.unwrap();
    store.change(OPENAI, AccountChange { use_credits: Some(true), ..AccountChange::default() }).await.unwrap();
    store
        .credential_file(OPENAI, ID_A)
        .unwrap()
        .save(&serde_json::json!({ "access_token": "tok", "refresh_token": "r", "account_id": "acct-1" }))
        .await
        .unwrap();
    let stamp = store.quota_credential(OPENAI, ID_A).await.expect("codex stamp");
    let window = |used: f64, credential: Option<String>| {
        vec![QuotaWindowInput { label: "7D".into(), used_pct: Some(used), reset_at: Some(reset_at), credential, ..QuotaWindowInput::default() }]
    };
    let a = engine("a", None);
    let rotation = AccountRotation::new(store.clone(), Arc::new(NoMeter), pace);
    let pool = KeyPoolAdapter::with_engines(OPENAI, engine("primary", None), engines(Some(rotation), &[(ID_A, &a)]));

    store.record_usage_with_credits(OPENAI, ID_A, window(100.0, Some(stamp.clone())), Some(false)).await.unwrap();
    assert_eq!(pool.quota_eligibility("gpt-5", None).await, Some(false));
    assert_eq!(pool.quota_exhaustion_info("gpt-5", None).await.and_then(|info| info.reset_at), Some(reset_at as u64));

    for foreign in [None, Some("other-stamp".into())] {
        store.record_usage_with_credits(OPENAI, ID_A, window(100.0, foreign), Some(false)).await.unwrap();
        assert_eq!(pool.quota_eligibility("gpt-5", None).await, None);
    }

    store.record_usage_with_credits(OPENAI, ID_A, window(40.0, Some(stamp)), Some(false)).await.unwrap();
    assert_eq!(pool.quota_eligibility("gpt-5", None).await, Some(true));
}

fn slot(state: &Option<ProviderState>) -> Option<&str> {
    state.as_ref()?.rest.get("slot")?.as_str()
}

/// The account changes inside a send (the first is at its quota): the account that takes over is sent no state of the
/// first's, and the answer's state is the taker's own.
#[tokio::test]
async fn an_account_that_takes_over_inside_a_send_is_not_sent_the_refused_accounts_state() {
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let (primary, a, b) = (engine("primary", None), engine("a", Some(quota_refusal())), engine("b", None));
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, engines(Some(rotation), &[(ID_A, &a), (ID_B, &b)]));

    let events = drain(pool.attempt(request_with(Some(stamped(made("held"), PROVIDER, ID_A)))).await.unwrap()).await;

    assert_eq!(slot(&a.seen.lock().unwrap()[0]), Some("held"), "the account that produced it was asked first, with it");
    assert_eq!(*b.seen.lock().unwrap(), [None]);
    let left = reported(&events);
    assert_eq!((slot(&Some(left.clone())), owner(&left)), (Some("b"), Some(ID_B)));
}

/// A state no row stamped (a pool-less send, an older build) is sent to no row of an OAuth pool (`replayAccount` names
/// none), and in a custom-key pool to `default` alone (`customKeyServedBy`'s `|| 'default'`).
#[tokio::test]
async fn a_state_nobody_stamped_goes_to_no_oauth_row_and_to_the_default_key_only() {
    for custom in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (_, rotation) = roster(&dir).await;
        let (primary, first, b) = (engine("primary", None), engine("first", Some(quota_refusal())), engine("b", None));
        // A stands for the custom pool's `default`: the row its `home` names.
        let rows = Arc::try_unwrap(engines(Some(rotation), &[(ID_A, &first), (ID_B, &b)])).ok().unwrap();
        let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, Arc::new(Engines { owns_unstamped: custom, ..rows }));

        drain(pool.attempt(request_with(Some(made("unstamped")))).await.unwrap()).await;

        let expected = custom.then_some("unstamped");
        assert_eq!(slot(&first.seen.lock().unwrap()[0]), expected, "custom {custom}: the current row");
        assert_eq!(*b.seen.lock().unwrap(), [None], "custom {custom}: another row");
    }
}

/// An assistant turn of a tool loop another row served, its ordered blocks holding signed thinking ahead of the tool
/// call: the row that sends now gets none of that row's thinking in any representation, and the Anthropic request it
/// lowers to rebuilds the turn from its text and tool call, so the tool call still pairs with its result.
#[tokio::test]
async fn another_rows_signed_thinking_reaches_no_representation_and_the_tool_pair_stays() {
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Role;
    use mixdog_core_api::domain::provider::ToolCall;
    let a = engine("a", None);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, engine("primary", None), engines(None, &[(ID_A, &a)]));
    let thinking = serde_json::json!({ "type": "thinking", "thinking": "plan", "signature": "sig-of-b" });
    let mut calling = Message::new(Role::Assistant, Content::Text("checking".into()));
    calling.tool_calls = vec![ToolCall { id: "call-1".into(), name: "read".into(), arguments: serde_json::json!({ "path": "a" }), native_type: None }];
    calling.thinking_blocks = Some(serde_json::json!([thinking.clone()]));
    calling.assistant_blocks = Some(serde_json::json!([
        thinking,
        { "type": "text", "text": "checking" },
        { "type": "tool_use", "id": "call-1", "name": "read", "input": { "path": "a" } },
    ]));
    calling.gemini_metadata = Some(serde_json::json!({ "thoughtParts": [{ "text": "plan", "thought": true, "thoughtSignature": "sig-of-b" }] }));
    calling.push_replay(ProviderReplay { owner: ProviderId::from(PROVIDER), items: serde_json::json!([{ "type": "thinking", "signature": "sig-of-b" }]) });
    calling.account_routing = Some(AccountRouting { provider: PROVIDER.into(), account_id: ID_B.into(), session_account_id: None });
    let mut result = Message::new(Role::Tool, Content::Text("contents".into()));
    result.tool_call_id = Some("call-1".into());
    let mut request = (*request_with(None)).clone();
    request.messages = vec![Message::new(Role::User, Content::Text("q".into())), calling, result];

    drain(pool.attempt(Arc::new(request)).await.unwrap()).await;

    let sent = a.histories.lock().unwrap()[0].clone();
    let turn = &sent[1];
    assert_eq!((&turn.thinking_blocks, &turn.assistant_blocks, &turn.gemini_metadata), (&None, &None, &None));
    assert!(turn.provider_replay().is_empty());
    assert_eq!(turn.tool_calls.len(), 1, "the tool call stays");
    let owner_id = ProviderId::from(PROVIDER);
    let tools = std::collections::HashSet::from(["read".to_owned()]);
    let cx = crate::providers::anthropic::lowering::LowerContext { owner: &owner_id, own_provider: PROVIDER, available_tools: &tools };
    let wire: Vec<serde_json::Value> = crate::providers::anthropic::lowering::lower_messages(&sent, &cx).iter().map(|m| m.to_json()).collect();
    let text = serde_json::to_string(&wire).unwrap();
    assert!(!text.contains("sig-of-b") && !text.contains("\"thinking\""), "no thinking of B's on the wire: {text}");
    assert_eq!(wire[1]["content"][1], serde_json::json!({ "type": "tool_use", "id": "call-1", "name": "read", "input": { "path": "a" } }));
    assert_eq!(wire[2]["content"][0]["tool_use_id"], "call-1", "its result follows it");
}

/// A session written by Node 1.4.5, resumed after the upgrade in the middle of a tool loop: its answers are stamped with
/// the roster row that served them (`accountRouting: { provider, accountId, sessionAccountId }`) and its provider state
/// with that row (`providerAccountId`). Sent again on that row, nothing is stripped: the thinking blocks and replay of the
/// assistant turn whose tool result follows, a message older than the pool's stamps, and the state all reach the engine
/// as they were stored. Without a bound rotation and with one.
#[tokio::test]
async fn a_history_node_1_4_5_stamped_is_sent_whole_after_the_upgrade() {
    use mixdog_core_api::domain::provider::Content;
    use mixdog_core_api::domain::provider::Role;
    for bound in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let (_, rotation) = roster(&dir).await;
        let a = engine("a", None);
        let pool = KeyPoolAdapter::with_engines(PROVIDER, engine("primary", None), engines(bound.then_some(rotation), &[(ID_A, &a)]));
        let thinking = serde_json::json!([{ "type": "thinking", "thinking": "plan", "signature": "sig-1" }]);
        let mut unstamped = Message::new(Role::Assistant, Content::Text("before the pool".into()));
        unstamped.thinking_blocks = Some(serde_json::json!([{ "type": "thinking", "thinking": "old", "signature": "sig-0" }]));
        let mut calling = Message::new(Role::Assistant, Content::Text(String::new().into()));
        calling.thinking_blocks = Some(thinking.clone());
        calling.push_replay(ProviderReplay { owner: ProviderId::from(PROVIDER), items: serde_json::json!(["replay-1"]) });
        calling.account_routing = Some(AccountRouting { provider: PROVIDER.into(), account_id: ID_A.into(), session_account_id: Some(ID_A.into()) });
        let mut result = Message::new(Role::Tool, Content::Text("tool output".into()));
        result.tool_call_id = Some("call-1".into());
        let state: ProviderState = serde_json::from_value(serde_json::json!({
            "openaiResponses": { "seenMessageCount": 3 },
            "providerAccountId": ID_A,
            "providerAccountProvider": PROVIDER,
        }))
        .unwrap();
        // Without routing, the row its replay names (`providerReplay.accountId`) owns it.
        let mut replayed_here = unstamped.clone();
        replayed_here.replay_account = Some(ID_A.into());
        let mut replayed_elsewhere = unstamped.clone();
        replayed_elsewhere.replay_account = Some(ID_B.into());
        let mut request = (*request_with(Some(state.clone()))).clone();
        request.messages =
            vec![Message::new(Role::User, Content::Text("q".into())), unstamped.clone(), calling.clone(), result, replayed_here, replayed_elsewhere];

        drain(pool.attempt(Arc::new(request)).await.unwrap()).await;

        let sent = a.histories.lock().unwrap()[0].clone();
        assert_eq!(sent[4].thinking_blocks, unstamped.thinking_blocks, "bound {bound}: the row its replay names is this one");
        assert_eq!(sent[5].thinking_blocks, None, "bound {bound}: another row's replay is not sent");
        assert_eq!(sent[1].thinking_blocks, unstamped.thinking_blocks, "bound {bound}: a message older than the stamps is the current row's");
        assert_eq!(sent[2].thinking_blocks, Some(thinking), "bound {bound}: the tool loop's thinking blocks stay");
        assert_eq!(sent[2].provider_replay(), calling.provider_replay(), "bound {bound}: and its replay");
        assert_eq!(slot_count(&a.seen.lock().unwrap()[0]), Some(3), "bound {bound}: the row is sent the state it produced");
    }
}

fn slot_count(state: &Option<ProviderState>) -> Option<u64> {
    state.as_ref()?.rest.get("openaiResponses")?.get("seenMessageCount")?.as_u64()
}

/// A credential that names no account lists the provider's models live with its own bearer (never the offline floor), on
/// the engine pinned to the current row rather than the provider's own, and its list is kept under that row: the next
/// listing is served from that file.
#[tokio::test]
async fn a_credential_that_names_no_account_lists_live_and_keeps_its_list_under_its_row() {
    let listing = |name: &'static str, live: &Arc<Live>| Arc::new(Engine { listing: Some(live.clone()), ..Arc::try_unwrap(engine(name, None)).ok().unwrap() });
    let (live, own) = (Arc::new(Live::default()), Arc::new(Live::default()));
    let (primary, a) = (listing("primary", &own), listing("a", &live));
    let pool: Arc<dyn ProviderAdapter> = Arc::new(KeyPoolAdapter::with_engines(PROVIDER, primary, engines(None, &[(ID_A, &a)])));
    let dir = tempfile::tempdir().unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let cache = crate::catalog::OauthModelCache::new(dir.path().to_path_buf(), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
    let source = crate::catalog::ModelSource::of_adapter(ProviderId::from(PROVIDER), pool.clone()).unwrap().with_oauth_cache(cache);

    let shown = source.listing().await.unwrap();
    assert_eq!(shown.rows.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), ["claude-live-model"], "the live list, not the floor");
    assert!(shown.complete);
    let identity = pool.models().unwrap().roster_identity().await;
    let key = crate::catalog::roster_key(&identity).expect("the row names the roster");
    assert!(dir.path().join(crate::catalog::Roster::Anthropic.keyed_file(&key)).exists(), "kept under the row");

    source.listing().await.unwrap();
    assert_eq!(live.fetches.load(std::sync::atomic::Ordering::SeqCst), 1, "the kept list answers the next listing");
    assert_eq!(own.fetches.load(std::sync::atomic::Ordering::SeqCst), 0, "the provider's own engine fetches nothing");
}

#[tokio::test]
async fn entering_a_loop_reaches_the_roster_provider_once() {
    let dir = tempfile::tempdir().unwrap();
    let (_, rotation) = roster(&dir).await;
    let primary = engine("primary", None);
    rotation.mark_probed(PROVIDER, ID_A);
    assert!(rotation.probe_paced(PROVIDER, ID_A));
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary.clone(), engines(Some(rotation.clone()), &[]));

    pool.begin_loop();

    assert_eq!(*primary.loops.lock().unwrap(), 1);
    assert!(!rotation.probe_paced(PROVIDER, ID_A), "a new loop measures again");
}

/// The serving account's stream lives as long as the stream the pool handed out, past its last event: a provider that
/// keeps a run open for the batch it handed over ends that run when its stream is dropped, and the turn holds the
/// pool's stream until its next request.
#[tokio::test]
async fn the_serving_accounts_stream_lives_as_long_as_the_pools() {
    let dir = tempfile::tempdir().unwrap();
    let (_store, rotation) = roster(&dir).await;
    let (primary, a) = (engine("primary", None), engine("a", None));
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, engines(Some(rotation), &[(ID_A, &a)]));

    let mut stream = pool.attempt(request()).await.expect("the account answers");
    let mut completed = false;
    while let Some(event) = stream.next().await {
        completed |= matches!(event.expect("an event"), StreamEvent::Completed { .. });
    }
    assert!(completed);
    assert_eq!(Arc::strong_count(&a.held), 2, "the answer is still held after its last event");
    drop(stream);
    assert_eq!(Arc::strong_count(&a.held), 1, "and goes with the pool's stream");
}

#[tokio::test]
async fn an_auth_or_permission_failure_rotates_in_automatic_pool_and_stays_pinned_in_manual() {
    let mut auth_401 = ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted);
    auth_401.status = Some(401);
    auth_401.reauth_required = true;
    auth_401.message = "token revoked".into();

    // Automatic pool: rotates from 401 A to healthy B on the same model, without leaking A's state.
    let dir = tempfile::tempdir().unwrap();
    let (store, rotation) = roster(&dir).await;
    let (primary, a, b) = (engine("primary", None), engine("a", Some(auth_401.clone())), engine("b", None));
    let eng = engines(Some(rotation), &[(ID_A, &a), (ID_B, &b)]);
    let pool = KeyPoolAdapter::with_engines(PROVIDER, primary, eng.clone());

    let events = drain(pool.attempt(request()).await.expect("healthy sibling answers")).await;
    assert_eq!(*eng.handed.lock().unwrap(), [ID_A, ID_B]);
    assert_eq!((a.states.lock().unwrap().clone(), b.states.lock().unwrap().clone()), (vec![true], vec![false]));
    let texts: Vec<&str> = events.iter().filter_map(|e| if let StreamEvent::TextDelta(text) = e { Some(text.as_str()) } else { None }).collect();
    assert_eq!(texts, ["b"]);
    assert_eq!(store.pool(PROVIDER).await.unwrap().selected_id.as_deref(), Some(ID_B));

    let attempt_err = |res: Result<Box<dyn ModelStream>, ProviderError>| async move {
        match res {
            Err(err) => err,
            Ok(mut stream) => loop {
                match stream.next().await.expect("terminal error") {
                    Ok(_) => continue,
                    Err(err) => break err,
                }
            },
        }
    };

    // Manual pool: stays strictly pinned to A and surfaces the 401 Auth error intact.
    let dir_manual = tempfile::tempdir().unwrap();
    let (store_manual, rotation_manual) = roster(&dir_manual).await;
    store_manual.change(PROVIDER, crate::accounts::AccountChange { policy: Some(crate::accounts::Policy::Manual), ..Default::default() }).await.unwrap();
    let (primary_m, a_m, b_m) = (engine("primary", None), engine("a", Some(auth_401.clone())), engine("b", None));
    let eng_m = engines(Some(rotation_manual), &[(ID_A, &a_m), (ID_B, &b_m)]);
    let pool_m = KeyPoolAdapter::with_engines(PROVIDER, primary_m, eng_m.clone());

    let err = attempt_err(pool_m.attempt(request()).await).await;
    assert_eq!(err.kind, ErrorKind::Auth);
    assert_eq!(err.status, Some(401));
    assert_eq!(*eng_m.handed.lock().unwrap(), [ID_A]);

    // All automatic accounts failing 401/403: tries each once and surfaces Permission (never QuotaExhausted or reauth_required).
    let dir_all = tempfile::tempdir().unwrap();
    let (_, rotation_all) = roster(&dir_all).await;
    let mut perm_403 = ProviderError::new(ErrorKind::Permission, DeliveryState::Accepted);
    perm_403.status = Some(403);
    perm_403.code = Some("MODEL_BLOCKED".into());
    perm_403.message = "unentitled".into();
    let (primary_all, a_all, b_all) = (engine("primary", None), engine("a", Some(auth_401)), engine("b", Some(perm_403)));
    let eng_all = engines(Some(rotation_all), &[(ID_A, &a_all), (ID_B, &b_all)]);
    let pool_all = KeyPoolAdapter::with_engines(PROVIDER, primary_all, eng_all.clone());

    let err = attempt_err(pool_all.attempt(request()).await).await;
    assert_eq!(*eng_all.handed.lock().unwrap(), [ID_A, ID_B]);
    assert_eq!(err.kind, ErrorKind::Permission);
    assert_eq!(err.status, Some(403));
    assert!(!err.reauth_required);
}

#[tokio::test]
async fn a_stream_cut_after_semantic_progress_only_is_retried_while_shown_output_forbids_replay() {
    use mixdog_core_api::domain::provider::Exposure;
    use mixdog_core_api::domain::provider::ProgressKind;
    use mixdog_core_api::domain::provider::ToolCall;
    use mixdog_core_api::domain::provider::TransportFault;
    use mixdog_core_api::domain::provider::Usage;
    use mixdog_core_api::domain::retry::JitterSamples;
    use mixdog_core_api::domain::retry::RetryClass;
    use mixdog_core_api::domain::retry::RetryDecider;
    use mixdog_core_api::domain::retry::RetryReason;
    use mixdog_core_api::domain::retry::RetryState;
    use mixdog_core_api::domain::retry::Verdict;

    struct CutStream {
        events: VecDeque<StreamEvent>,
        fault: Option<ProviderError>,
    }

    #[async_trait]
    impl ModelStream for CutStream {
        async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
            if let Some(event) = self.events.pop_front() {
                return Some(Ok(event));
            }
            self.fault.take().map(Err)
        }
        fn delivery(&self) -> DeliveryState {
            DeliveryState::Accepted
        }
        fn on_wire_left(&mut self, _: Arc<dyn Fn() + Send + Sync>) {}
    }

    struct CutAdapter {
        id: ProviderId,
        events: Vec<StreamEvent>,
        fault: ProviderError,
        policy: RetryPolicy,
        keepalive: KeepaliveSchedule,
    }

    #[async_trait]
    impl ProviderAdapter for CutAdapter {
        fn release_send(&self, _group: &str) {}
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &NoCodec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.policy
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            Ok(Box::new(CutStream { events: self.events.clone().into(), fault: Some(self.fault.clone()) }))
        }
    }

    struct RotatingCutEngines {
        rotation: AccountRotation,
        by_account: HashMap<String, Arc<dyn ProviderAdapter>>,
        handed: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl AccountEngines for RotatingCutEngines {
        fn rotation(&self) -> Option<AccountRotation> {
            Some(self.rotation.clone())
        }
        async fn pinned(&self, account: &str) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
            self.handed.lock().unwrap().push(account.to_owned());
            Ok(Arc::clone(&self.by_account[account]))
        }
        fn built(&self) -> Vec<Arc<dyn ProviderAdapter>> {
            self.by_account.values().cloned().collect()
        }
        async fn home(&self) -> String {
            ID_A.to_owned()
        }
    }

    let policy = crate::providers::anthropic::policy::retry_policy(false);
    let decider = crate::retry::StandardRetryDecider;
    let samples = JitterSamples { step: 0.5, advice: 0.5 };
    let state = RetryState::new(RetryClass::Midstream, "claude-sonnet-4-6");
    let h2_cut = || ProviderError::transport(TransportFault::H2GoAway { code: 11 }, DeliveryState::Accepted);

    let run_rotating = |events: Vec<StreamEvent>, fault: ProviderError| {
        let policy = policy.clone();
        async move {
            let dir = tempfile::tempdir().unwrap();
            let (_store, rotation) = roster(&dir).await;
            let a: Arc<dyn ProviderAdapter> =
                Arc::new(CutAdapter { id: ProviderId::from(PROVIDER), events, fault, policy: policy.clone(), keepalive: KeepaliveSchedule::SPEC });
            let b: Arc<dyn ProviderAdapter> = engine("b", None);
            let engines = Arc::new(RotatingCutEngines {
                rotation,
                by_account: HashMap::from([(ID_A.to_owned(), Arc::clone(&a)), (ID_B.to_owned(), b)]),
                handed: Mutex::default(),
            });
            let pool = KeyPoolAdapter::with_engines(PROVIDER, Arc::clone(&a), engines.clone());
            let mut stream = pool.attempt(request()).await.expect("rotating KeyStream opens");
            let err = loop {
                match stream.next().await.expect("terminal fault") {
                    Ok(_) => continue,
                    Err(err) => break err,
                }
            };
            let handed = engines.handed.lock().unwrap().clone();
            (err, handed)
        }
    };

    // Semantic-only envelope progress through the rotating account pool (`KeySend`/`shows_output`/`KeyStream`): safe to retry.
    let (err, handed) = run_rotating(
        vec![
            StreamEvent::Progress(ProgressKind::Semantic),
            StreamEvent::ServedModel("claude-sonnet-4-6".into()),
            StreamEvent::Usage(Usage { input_tokens: 120, output_tokens: 0, ..Usage::default() }),
        ],
        h2_cut(),
    )
    .await;
    assert_eq!(handed, [ID_A]);
    assert!(!err.unsafe_to_retry, "semantic-only progress through rotating pool must not mark the attempt unsafe to retry");
    let decision = decider.verdict(&err, &state, &policy, samples);
    assert!(
        matches!(decision.verdict, Verdict::Retry { reason: RetryReason::Transport, delivery: DeliveryState::Accepted, .. }),
        "semantic-only stream cut must enter the retry ladder, got {:?}",
        decision.verdict
    );

    // Every irreversible or user-shown event kind still forbids replay through the rotating pool.
    let irreversible = [
        ("shown text", vec![StreamEvent::Progress(ProgressKind::Semantic), StreamEvent::TextDelta("hi".into())]),
        ("shown reasoning", vec![StreamEvent::Progress(ProgressKind::Semantic), StreamEvent::ReasoningDelta("thinking".into())]),
        ("visible text progress", vec![StreamEvent::Progress(ProgressKind::Text)]),
        ("visible reasoning progress", vec![StreamEvent::Progress(ProgressKind::Reasoning)]),
        ("visible tool progress", vec![StreamEvent::Progress(ProgressKind::Tool)]),
        ("started tool call event", vec![StreamEvent::ToolCallStart { id: "call_0".into(), name: "read".into() }]),
        (
            "dispatched tool call",
            vec![
                StreamEvent::Progress(ProgressKind::Semantic),
                StreamEvent::ToolCallDone(ToolCall {
                    id: "call_1".into(),
                    name: "read".into(),
                    arguments: serde_json::json!({ "path": "a.rs" }),
                    native_type: None,
                }),
            ],
        ),
        (
            "server tool block",
            vec![StreamEvent::Progress(ProgressKind::Semantic), StreamEvent::ServerToolBlock(serde_json::json!({ "type": "server_tool_use", "id": "srv_1" }))],
        ),
    ];
    for (label, events) in irreversible {
        let (err, handed) = run_rotating(events, h2_cut()).await;
        assert_eq!(handed, [ID_A], "{label}");
        assert!(err.unsafe_to_retry, "{label} must mark the attempt unsafe to retry through KeySend/KeyStream");
        let decision = decider.verdict(&err, &state, &policy, samples);
        assert_eq!(decision.verdict, Verdict::Surface, "{label} must surface without replay");
    }

    // Cursor started-tool veto: semantic-only stream event + error carrying tool_dispatched forbids both rotation and retry.
    let mut cursor_started_cut = quota_refusal();
    cursor_started_cut.exposure = Exposure { tool_dispatched: true, ..Exposure::default() };
    let (err, handed) = run_rotating(vec![StreamEvent::Progress(ProgressKind::Semantic)], cursor_started_cut).await;
    assert_eq!(handed, [ID_A], "started tool call must not rotate to a second account");
    assert!(err.unsafe_to_retry, "started tool exposure must latch no_replay on KeyStream");
    assert_eq!(decider.verdict(&err, &state, &policy, samples).verdict, Verdict::Surface);

    // Stateful Responses veto: semantic-only stream event + stateful unsafe_to_retry/should_retry=false forbids both rotation and retry.
    let mut stateful_cut = quota_refusal();
    stateful_cut.unsafe_to_retry = true;
    stateful_cut.should_retry = Some(false);
    let (err, handed) = run_rotating(vec![StreamEvent::Progress(ProgressKind::Semantic)], stateful_cut).await;
    assert_eq!(handed, [ID_A], "stateful exchange must not rotate to a second account");
    assert!(err.unsafe_to_retry);
    assert_eq!(err.should_retry, Some(false));
    assert_eq!(decider.verdict(&err, &state, &policy, samples).verdict, Verdict::Surface);
}
