//! The core's takeover owner (Node `takeover-gate.ts`): while a session waits on a `takeover` card (handoff_user) its Browser Use
//! is refused and what is running is stopped, until the card is answered or expires and the session's open requests no longer
//! hold it. [`CoreTakeover`] is the engine's [`TakeoverPort`] over the takeover state the sessions publish
//! ([`TakeoverHolds`]); [`TakeoverReadyService`] is `takeover/ready`, by which a client asks whether the person may act on a
//! takeover it shows (the desktop's `takeoverReady`: the card waits on it).
//!
//! - `begin(session)` is `beginOperation`: refused with Node's text while the session's own takeover is pending (another
//!   session's never refuses), else one running command, counted until its guard drops. The guard's `cancelled()` fires when a
//!   takeover of the session starts meanwhile (`drainOperations` aborting the in-flight commands). The takeover state is read
//!   by polling while a command runs: the sessions publish it into their control cell without a notification.
//! - `ready(session, takeover)` is `ready`: true once the takeover (the one the card names, by the id the card shows) is held and the
//!   session's commands drained (no agent capture lands after it); a screen takeover also waits for the running Computer Use
//!   operations to drain (`withHumanOnlyApproval`'s wait); false when it ends first, or when it is not held within
//!   [`UNSEEN_READY`].
//! - `takeover/state` publishes what the core holds for takeovers and secret slots: the sessions with an open takeover (id, step,
//!   surface), the step of a screen takeover, and which of the secret request ids a client names hold a value (never the value).
//!   The desktop's takeover gate and secret request slots are read-only mirrors of it.
//! - The screen takeover's hold on Computer Use is the human-only lock's own read of the same state, and the hold the core takes
//!   for the cards it raises is `CardHolds`, both in `mixdog_core_session::session::secret_input`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::PoisonError;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_app_protocol::v2::takeover::TakeoverReadyParams;
use mixdog_app_protocol::v2::takeover::TakeoverReadyResult;
use mixdog_app_protocol::v2::takeover_state::HeldTakeover;
use mixdog_app_protocol::v2::takeover_state::TakeoverStateParams;
use mixdog_app_protocol::v2::takeover_state::TakeoverStateResult;
use mixdog_app_protocol::v2::takeover_state::TakeoverSurface;
use mixdog_browser_engine::port::TakeoverPort;
use mixdog_browser_engine::types::TakeoverGuard;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::DomainService;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::service::Admit;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::wrong_method;
use mixdog_core_session::session::secret_input::HumanOnlyLock;
use mixdog_core_session::session::secret_input::SecretSlots;
use mixdog_core_session::session::secret_input::TakeoverHold;
use mixdog_core_session::session::secret_input::TakeoverHolds;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

pub const TAKEOVER_READY: &str = "takeover/ready";
pub const TAKEOVER_STATE: &str = "takeover/state";

/// `UNSEEN_READY_MS`: how long a card may ask about a takeover the core has not seen held yet.
pub const UNSEEN_READY: Duration = Duration::from_secs(30);
/// How often the takeover state is read while a command runs or a readiness is awaited: the sessions publish it without a
/// notification.
const POLL: Duration = Duration::from_millis(50);

#[derive(Default)]
struct State {
    next: u64,
    /// The running Browser Use commands: the session of each and the token its takeover fires.
    operations: HashMap<u64, (String, CancellationToken)>,
    /// Whether a task reads the takeover state for the running commands.
    watching: bool,
}

struct Shared {
    holds: Arc<dyn TakeoverHolds>,
    /// The human-only lock whose running Computer Use operations a screen takeover waits for.
    computer: Option<Arc<HumanOnlyLock>>,
    state: Mutex<State>,
}

impl Shared {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn hold(&self, session: &str) -> TakeoverHold {
        self.holds.hold(&ThreadId::from(session))
    }

    fn held(&self, session: &str) -> bool {
        self.hold(session).held
    }

    fn running(&self, session: &str) -> usize {
        self.state().operations.values().filter(|(owner, _)| owner == session).count()
    }
}

/// The takeover owner of the core.
pub struct CoreTakeover {
    shared: Arc<Shared>,
}

/// Node's `browserRefusal`.
fn refusal(step: Option<String>) -> String {
    let step = step.unwrap_or_else(|| "a step only the user can do".to_owned());
    format!(
        "Browser Use is paused for this session: the user has taken over ({step}) and was shown a card for it. \
         Wait for the handoff_user result (\"done\", \"denied\" or \"expired\"); do not retry or work around it meanwhile."
    )
}

/// `takeover/ready` (client -> core): answered once the takeover is ready or never will be; `takeover/state`: what the core holds.
pub struct TakeoverReadyService {
    takeover: Arc<CoreTakeover>,
    slots: Option<Arc<SecretSlots>>,
}

impl TakeoverReadyService {
    pub fn new(takeover: Arc<CoreTakeover>) -> Self {
        Self { takeover, slots: None }
    }

    /// The secret slots `takeover/state` reports the presence of (the one `SecretSlots` of `approval/provideSecret`).
    pub fn with_secret_slots(mut self, slots: Arc<SecretSlots>) -> Self {
        self.slots = Some(slots);
        self
    }
}

#[async_trait]
impl DomainService for TakeoverReadyService {
    fn methods(&self) -> &'static [&'static str] {
        &[TAKEOVER_READY, TAKEOVER_STATE]
    }

    async fn call(&self, request: CoreRequest) -> Result<Reply, CoreError> {
        if request.method.as_str() == TAKEOVER_STATE {
            let TakeoverStateParams { secret_request_ids } = decode(&request)?;
            let mut state = self.takeover.state();
            if let Some(slots) = &self.slots {
                state.secret_slots = secret_request_ids.into_iter().filter(|id| slots.has(id)).collect();
            }
            return Ok(Reply::Value(json!(state)));
        }
        if request.method.as_str() != TAKEOVER_READY {
            return Err(wrong_method("takeover", request.method.as_str()));
        }
        let TakeoverReadyParams { session_id, takeover_id } = decode(&request)?;
        let ready = self.takeover.ready(&session_id, &takeover_id).await;
        Ok(Reply::Value(json!(TakeoverReadyResult { ready })))
    }

    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

impl CoreTakeover {
    pub fn new(holds: Arc<dyn TakeoverHolds>) -> Self {
        Self { shared: Arc::new(Shared { holds, computer: None, state: Mutex::default() }) }
    }

    /// A takeover owner whose screen takeovers also wait for the running operations of `lock` (Computer Use) to drain.
    pub fn with_computer_drain(mut self, lock: Arc<HumanOnlyLock>) -> Self {
        Arc::get_mut(&mut self.shared).expect("the owner is not shared before it is built").computer = Some(lock);
        self
    }

    /// Resolves true once the person may act on takeover `takeover_id` of `session_id`, false when it ends first or is never
    /// seen. Only the session's held takeover answers to its own id: another id is a takeover not seen (`held.get(id) !== id`).
    pub async fn ready(&self, session_id: &str, takeover_id: &str) -> bool {
        let deadline = mixdog_rt::time::Instant::now() + UNSEEN_READY;
        let mut seen = false;
        loop {
            let hold = self.shared.hold(session_id);
            let held = hold.held && hold.id.as_deref() == Some(takeover_id);
            seen |= held;
            if held && self.shared.running(session_id) == 0 {
                match (&self.shared.computer, hold.names_screen) {
                    (Some(lock), true) => {
                        // A takeover whose own surface is the screen waits for Computer Use to drain too; the takeover ending first drops the wait.
                        if mixdog_rt::time::timeout(POLL, lock.drained()).await.is_ok() {
                            return true;
                        }
                        continue;
                    }
                    _ => return true,
                }
            }
            if (!held && seen) || (!seen && mixdog_rt::time::Instant::now() >= deadline) {
                return false;
            }
            mixdog_rt::time::sleep(POLL).await;
        }
    }

    /// The commands of `session` running now.
    pub fn running(&self, session: &str) -> usize {
        self.shared.running(session)
    }

    /// What the sessions' open takeovers hold, in session id order: the part of `takeover/state` the sessions publish.
    pub fn state(&self) -> TakeoverStateResult {
        let mut held: Vec<HeldTakeover> = self
            .shared
            .holds
            .holding()
            .into_iter()
            .filter(|(_, hold)| hold.held)
            .map(|(session, hold)| HeldTakeover {
                session_id: session.as_str().to_owned(),
                takeover_id: hold.id.unwrap_or_default(),
                step: hold.step.unwrap_or_default(),
                surface: if hold.names_screen { TakeoverSurface::Computer } else { TakeoverSurface::Browser },
            })
            .collect();
        held.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        TakeoverStateResult { held, screen: self.shared.holds.screen(), secret_slots: Vec::new() }
    }
}
/// Stops the commands of every session whose takeover started, for as long as any command runs.
fn watch_operations(shared: Arc<Shared>) {
    drop(tokio::spawn(async move {
        loop {
            mixdog_rt::time::sleep(POLL).await;
            let mut state = shared.state();
            if state.operations.is_empty() {
                state.watching = false;
                return;
            }
            let taken: Vec<CancellationToken> = state.operations.values().filter(|(session, _)| shared.held(session)).map(|(_, token)| token.clone()).collect();
            drop(state);
            for token in taken {
                token.cancel();
            }
        }
    }));
}
impl TakeoverPort for CoreTakeover {
    /// Needs a tokio runtime: the command is watched for its session's takeover.
    fn begin(&self, session_id: &str) -> Result<TakeoverGuard, String> {
        let hold = self.shared.holds.hold(&ThreadId::from(session_id));
        if hold.held {
            return Err(refusal(hold.step));
        }
        let token = CancellationToken::new();
        let (id, spawn) = {
            let mut state = self.shared.state();
            state.next += 1;
            let id = state.next;
            state.operations.insert(id, (session_id.to_owned(), token.clone()));
            (id, !std::mem::replace(&mut state.watching, true))
        };
        if spawn {
            watch_operations(self.shared.clone());
        }
        let shared = self.shared.clone();
        Ok(TakeoverGuard::new(token, Some(Box::new(move || drop(shared.state().operations.remove(&id))))))
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::domain::computer::ComputerAction;
    use mixdog_core_api::domain::computer::ComputerBackend;
    use mixdog_core_api::domain::computer::ComputerError;
    use mixdog_core_api::domain::computer::ComputerRequest;
    use mixdog_core_api::domain::computer::ComputerStatus;
    use mixdog_core_api::domain::computer::DesktopIdentity;
    use mixdog_core_api::domain::computer::DisplayId;
    use mixdog_core_api::domain::computer::DisplayInfo;
    use mixdog_core_api::domain::computer::InputOutcome;
    use mixdog_core_api::domain::computer::ScreenInput;
    use mixdog_core_api::domain::media::MediaFrameSource;
    use mixdog_core_api::domain::tool::ToolPart;
    use mixdog_core_base::support::testing::request;
    use mixdog_core_base::support::testing::value;
    use mixdog_core_session::session::secret_input::GatedComputerBackend;

    use super::*;

    #[derive(Default)]
    struct Holds(Mutex<HashMap<String, TakeoverHold>>);

    impl Holds {
        fn take(&self, session: &str, screen: Option<&str>) {
            self.take_with(session, screen, "t1");
        }
        fn take_with(&self, session: &str, screen: Option<&str>, id: &str) {
            let step = screen.unwrap_or("a step only the user can do").to_owned();
            let hold =
                TakeoverHold { held: true, screen: screen.map(str::to_owned), names_screen: screen.is_some(), step: Some(step), id: Some(id.to_owned()) };
            self.0.lock().unwrap().insert(session.to_owned(), hold);
        }
        fn end(&self, session: &str) {
            self.0.lock().unwrap().remove(session);
        }
    }

    impl TakeoverHolds for Holds {
        fn hold(&self, thread: &ThreadId) -> TakeoverHold {
            self.0.lock().unwrap().get(thread.as_str()).cloned().unwrap_or_default()
        }
        fn screen(&self) -> Option<String> {
            self.0.lock().unwrap().values().find_map(|hold| hold.screen.clone())
        }
        fn holding(&self) -> Vec<(ThreadId, TakeoverHold)> {
            self.0.lock().unwrap().iter().map(|(session, hold)| (ThreadId::from(session.as_str()), hold.clone())).collect()
        }
    }

    fn owner() -> (Arc<Holds>, Arc<CoreTakeover>) {
        let holds = Arc::new(Holds::default());
        (holds.clone(), Arc::new(CoreTakeover::new(holds)))
    }

    #[tokio::test(start_paused = true)]
    async fn a_takeover_refuses_its_own_session_only() {
        let (holds, owner) = owner();
        holds.take("s1", Some("sign-in on example.com"));
        let refused = owner.begin("s1").unwrap_err();
        assert!(refused.starts_with("Browser Use is paused for this session: the user has taken over (sign-in on example.com)"), "{refused}");
        assert!(refused.contains("Wait for the handoff_user result"));
        assert!(owner.begin("s2").is_ok(), "another session's takeover never blocks");
        holds.take("s3", None);
        assert!(owner.begin("s3").unwrap_err().contains("(a step only the user can do)"));
        holds.end("s1");
        assert!(owner.begin("s1").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_browser_takeover_is_refused_with_its_own_step() {
        let (holds, owner) = owner();
        holds.take_with("s1", None, "t1");
        holds.0.lock().unwrap().get_mut("s1").unwrap().step = Some("step \"the captcha\"".to_owned());
        let refused = owner.begin("s1").unwrap_err();
        assert!(refused.contains("the user has taken over (step \"the captcha\")"), "{refused}");
    }

    /// A backend that runs one `computer` call until told to finish.
    struct Running(Arc<tokio::sync::Notify>);

    #[async_trait]
    impl ComputerBackend for Running {
        async fn run(&self, _: ComputerRequest, _: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
            self.0.notified().await;
            Ok(Vec::new())
        }
        fn inject(&self, _: ScreenInput) -> Result<InputOutcome, ComputerError> {
            Ok(InputOutcome::Applied)
        }
        fn release_input(&self) -> Result<u32, ComputerError> {
            Ok(0)
        }
        fn input_desktop(&self) -> Option<DesktopIdentity> {
            None
        }
        fn displays(&self) -> Result<Vec<DisplayInfo>, ComputerError> {
            Ok(Vec::new())
        }
        fn screen_source(&self, _: DisplayId) -> Result<Box<dyn MediaFrameSource>, ComputerError> {
            Err(ComputerError::Cancelled)
        }
        fn status(&self) -> ComputerStatus {
            ComputerStatus::default()
        }
    }

    #[tokio::test(start_paused = true)]
    async fn takeover_ready_answers_whether_the_person_may_act() {
        let (holds, owner) = owner();
        holds.take("s1", None);
        let service = TakeoverReadyService::new(owner.clone());
        let answer = value(&service, request(TAKEOVER_READY, json!({ "sessionId": "s1", "takeoverId": "t1" }), None)).await.unwrap();
        assert_eq!(answer, json!({ "ready": true }));
        holds.end("s1");
        let answer = value(&service, request(TAKEOVER_READY, json!({ "sessionId": "s1", "takeoverId": "t1" }), None)).await.unwrap();
        assert_eq!(answer, json!({ "ready": false }), "never seen held within the unseen wait");
        assert!(value(&service, request(TAKEOVER_READY, json!({ "sessionId": "s1" }), None)).await.is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn takeover_state_publishes_the_open_takeovers_and_the_slots_that_hold_a_value() {
        let (holds, owner) = owner();
        holds.take_with("s2", None, "7");
        holds.take_with("s1", Some("sign-in on a.com"), "4");
        let slots = Arc::new(SecretSlots::new(Duration::from_secs(120)));
        assert!(slots.provide("secret_abcdefgh1234", "hunter2"));
        let service = TakeoverReadyService::new(owner).with_secret_slots(slots);
        let params = json!({ "secretRequestIds": ["secret_abcdefgh1234", "secret_zzzzzzzz9999"] });
        let answer = value(&service, request(TAKEOVER_STATE, params, None)).await.unwrap();
        assert_eq!(
            answer,
            json!({
                "held": [
                    { "sessionId": "s1", "takeoverId": "4", "step": "sign-in on a.com", "surface": "computer" },
                    { "sessionId": "s2", "takeoverId": "7", "step": "a step only the user can do", "surface": "browser" },
                ],
                "screen": "sign-in on a.com",
                "secretSlots": ["secret_abcdefgh1234"],
            })
        );
        assert!(!answer.to_string().contains("hunter2"), "the value never leaves the slot");
        holds.end("s1");
        holds.end("s2");
        let empty = value(&service, request(TAKEOVER_STATE, json!({}), None)).await.unwrap();
        assert_eq!(empty, json!({ "held": [], "secretSlots": [] }));
    }

    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn a_takeover_starting_stops_the_running_command_of_its_session_only() {
        let (holds, owner) = owner();
        let (mine, other) = (owner.begin("s1").unwrap(), owner.begin("s2").unwrap());
        assert_eq!(owner.running("s1"), 1);
        holds.take("s1", None);
        tokio::time::timeout(Duration::from_secs(1), mine.cancelled().cancelled()).await.expect("the takeover stops the running command");
        assert!(!other.cancelled().is_cancelled());
        drop(mine);
        assert_eq!(owner.running("s1"), 0, "the guard releases the command");
        assert_eq!(owner.running("s2"), 1);
        drop(other);
        assert_eq!(owner.running("s2"), 0);
    }
    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn ready_waits_for_the_commands_of_the_session_to_drain() {
        let (holds, owner) = owner();
        let running = owner.begin("s1").unwrap();
        holds.take("s1", None);
        let waiting = tokio::spawn({
            let owner = owner.clone();
            async move { owner.ready("s1", "t1").await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!waiting.is_finished(), "a command of the session is still draining");
        drop(running);
        assert!(waiting.await.unwrap());
    }
    #[tokio::test(start_paused = true)]
    async fn ready_answers_only_for_the_takeover_that_is_held() {
        let (holds, owner) = owner();
        holds.take_with("s1", None, "t2");
        assert!(owner.ready("s1", "t2").await);
        let started = tokio::time::Instant::now();
        assert!(!owner.ready("s1", "t1").await, "an earlier takeover of the session is not the held one");
        assert!(started.elapsed() >= UNSEEN_READY);
    }
    /// A secret being taken over holds the browser before its takeover card is open: no card is ready on that hold.
    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn a_hold_without_a_card_yet_makes_no_takeover_ready() {
        let (holds, owner) = owner();
        holds.0.lock().unwrap().insert("s1".into(), TakeoverHold { held: true, ..TakeoverHold::default() });
        let waiting = tokio::spawn({
            let owner = owner.clone();
            async move { owner.ready("s1", "t1").await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!waiting.is_finished(), "the card is not open yet");
        holds.take("s1", None);
        assert!(waiting.await.unwrap());
    }
    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn a_screen_takeover_is_ready_once_computer_use_drained() {
        let holds = Arc::new(Holds::default());
        let lock = Arc::new(HumanOnlyLock::new(holds.clone()));
        let owner = Arc::new(CoreTakeover::new(holds.clone()).with_computer_drain(lock.clone()));
        let finish = Arc::new(tokio::sync::Notify::new());
        let backend = Arc::new(GatedComputerBackend::new(Arc::new(Running(finish.clone())), lock));
        let call =
            tokio::spawn(async move { backend.run(ComputerRequest { action: ComputerAction::Capture, input: json!({}) }, CancellationToken::new()).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        holds.take("s1", Some("step \"x\""));
        let waiting = tokio::spawn({
            let owner = owner.clone();
            async move { owner.ready("s1", "t1").await }
        });
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert!(!waiting.is_finished(), "a Computer Use operation is still running");
        finish.notify_one();
        call.await.unwrap().unwrap();
        assert!(waiting.await.unwrap());
        // A browser takeover never waits on Computer Use.
        holds.take("s2", None);
        assert!(owner.ready("s2", "t1").await);
    }
    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn the_drain_is_chosen_by_the_surface_of_the_takeover_that_is_held() {
        let holds = Arc::new(Holds::default());
        let lock = Arc::new(HumanOnlyLock::new(holds.clone()));
        let owner = Arc::new(CoreTakeover::new(holds.clone()).with_computer_drain(lock.clone()));
        let finish = Arc::new(tokio::sync::Notify::new());
        let backend = Arc::new(GatedComputerBackend::new(Arc::new(Running(finish.clone())), lock));
        let call =
            tokio::spawn(async move { backend.run(ComputerRequest { action: ComputerAction::Capture, input: json!({}) }, CancellationToken::new()).await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        // A browser takeover is the one held; a later screen takeover of the session does not make it wait.
        let hold = TakeoverHold { held: true, screen: Some("later".into()), names_screen: false, step: Some("s".into()), id: Some("t1".into()) };
        holds.0.lock().unwrap().insert("s1".into(), hold);
        assert!(owner.ready("s1", "t1").await);
        finish.notify_one();
        call.await.unwrap().unwrap();
    }
    #[tokio::test(start_paused = true)]
    #[allow(clippy::disallowed_methods, reason = "Test-only explicit Tokio watchdog or fixture clock; keep it independent of the product replay-time adapter.")]
    async fn ready_is_false_when_the_takeover_ends_or_is_never_seen() {
        let (holds, owner) = owner();
        holds.take("s1", None);
        assert!(owner.ready("s1", "t1").await, "held and nothing of the session runs: ready at once");
        let other = owner.begin("s2").unwrap();
        holds.take("s2", None);
        let ends = tokio::spawn({
            let owner = owner.clone();
            async move { owner.ready("s2", "t1").await }
        });
        tokio::time::sleep(Duration::from_millis(200)).await;
        holds.end("s2");
        assert!(!ends.await.unwrap(), "the takeover ended before its command drained");
        drop(other);
        // Never held: the answer comes at the end of the unseen wait.
        let started = tokio::time::Instant::now();
        assert!(!owner.ready("s3", "t3").await);
        assert!(started.elapsed() >= UNSEEN_READY);
    }
}
