//! Secret input against the goldens of `fixtures/secret-input`, recorded from the Node code that
//! answers it (`benchmarks/rust-core/recorders/record-secret-input.mjs`).

use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::ClaimedHostChannel;
use mixdog_core_api::CoreError;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::HostClaim;
use mixdog_core_api::HostError;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::HostId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::value;
use mixdog_protocol::JsonValue;
use mixdog_tools::desktop::host::HostCommandError;
use mixdog_tools::desktop::host::HostCommands;
use serde_json::Value;
use serde_json::json;

use super::*;

const ID: &str = "secret_0123456789ab";
const VALUE: &str = "Tr0ub4dor&3";

fn lasting() -> SecretSlots {
    SecretSlots::new(SECRET_INPUT_TIMEOUT)
}

struct Gates {
    browser: bool,
    computer: bool,
}

impl FillGates for Gates {
    fn browser_free(&self, _: &ThreadId) -> bool {
        self.browser
    }
    fn computer_free(&self) -> bool {
        self.computer
    }
}

/// A host that answers the scripted replies in order and keeps every command it was sent.
struct Computer {
    script: Vec<Value>,
    sent: Mutex<Vec<Value>>,
}

#[async_trait]
impl ComputerCommands for Computer {
    async fn execute(&self, _: &ThreadId, command: Value) -> Result<Value, String> {
        let mut sent = self.sent.lock().unwrap_or_else(PoisonError::into_inner);
        sent.push(command);
        match self.script.get(sent.len() - 1) {
            None => Ok(Value::Null),
            Some(step) => match step.get("throw").and_then(Value::as_str) {
                Some("string") => Err("a thrown string stale_target".to_owned()),
                Some(message) => Err(message.to_owned()),
                None => Ok(step.get("reply").cloned().unwrap_or(Value::Null)),
            },
        }
    }
}

/// What a session's helper is told to hide: every saved password, then the session's own secrets, the longest first of each.
#[test]
fn the_helper_is_told_the_saved_passwords_and_the_sessions_secrets() {
    let sessions = Arc::new(browser_fill(&Desk::new(), open()).1);
    let (own, other) = (ThreadId::from("S1"), ThreadId::from("S2"));
    for value in ["Tr0ub4dor", "7", "Tr0ub4dor&3"] {
        sessions.remember(&own, value);
    }
    let saved = SavedLoginRegistry::new();
    assert!(saved.remember(&SavedLoginTurn { session: "S3".to_owned(), turn: 1 }, &["Pa55-word".to_owned()]));
    let hidden = FullRedactor { saved, sessions };
    let password = ("Pa55-word".to_owned(), "[saved login]");
    let session = [("Tr0ub4dor&3".to_owned(), "[redacted]"), ("Tr0ub4dor".to_owned(), "[redacted]")];
    assert_eq!(hidden.secrets(&own), [vec![password.clone()], session.to_vec()].concat());
    assert_eq!(hidden.secrets(&other), [password]);
}

fn idle_computer() -> Arc<Computer> {
    Arc::new(Computer { script: Vec::new(), sent: Mutex::new(Vec::new()) })
}

fn open() -> Gates {
    Gates { browser: true, computer: true }
}

/// A browser host that answers `answer` and keeps every command it was sent.
struct Page {
    answer: Result<JsonValue, HostCommandError>,
    sent: Mutex<Vec<(String, JsonValue)>>,
}

impl Page {
    fn answering(answer: Result<JsonValue, HostCommandError>) -> Arc<Self> {
        Arc::new(Self { answer, sent: Mutex::new(Vec::new()) })
    }

    fn sent(&self) -> Vec<(String, JsonValue)> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

#[async_trait]
impl HostCommands for Page {
    async fn browser(&self, _: &ThreadId, action: &str, input: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner).push((action.to_owned(), input));
        self.answer.clone()
    }

    async fn visualize(&self, _: &ThreadId, _: &str, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
        Err(HostCommandError::NoHost)
    }
}

fn claim() -> HostClaim {
    HostClaim { host: HostId::from("host-A"), connection: ConnectionId(1), generation: 1 }
}

/// The desktops of the host channel: one claim serves the browser at a time, it answers by
/// action, and it keeps what it was sent (only what the claim that serves received).
struct Desk {
    claim: Mutex<HostClaim>,
    replies: Mutex<std::collections::HashMap<String, Result<JsonValue, HostError>>>,
    sent: Mutex<Vec<(String, JsonValue)>>,
    /// A newer desktop claims the browser role as soon as this action was answered.
    takeover_after: Mutex<Option<String>>,
}

impl Desk {
    fn new() -> Arc<Self> {
        Arc::new(Self { claim: Mutex::new(claim()), replies: Mutex::default(), sent: Mutex::default(), takeover_after: Mutex::new(None) })
    }

    fn reply(&self, action: &str, answer: Result<JsonValue, HostError>) {
        self.replies.lock().unwrap().insert(action.to_owned(), answer);
    }

    fn claimant_changes(&self) {
        let mut current = self.claim.lock().unwrap();
        *current = HostClaim { host: HostId::from("host-B"), connection: ConnectionId(2), generation: 2 };
    }

    fn sent(&self) -> Vec<(String, JsonValue)> {
        self.sent.lock().unwrap().clone()
    }

    fn answer(&self, params: &JsonValue) -> Result<JsonValue, HostError> {
        let action = params["action"].as_str().unwrap().to_owned();
        self.sent.lock().unwrap().push((action.clone(), params.clone()));
        let answer = self.replies.lock().unwrap().get(&action).cloned().unwrap_or(Ok(JsonValue::Null));
        if self.takeover_after.lock().unwrap().as_deref() == Some(action.as_str()) {
            self.claimant_changes();
        }
        answer
    }
}

#[async_trait]
impl HostChannel for Desk {
    async fn request(&self, _: HostCapability, _: Method, params: JsonValue) -> Result<JsonValue, HostError> {
        self.answer(&params)
    }
    fn notify(&self, _: HostCapability, _: Method, _: JsonValue) -> Result<(), CoreError> {
        unreachable!("a secret fill sends requests")
    }
}

#[async_trait]
impl ClaimedHostChannel for Desk {
    async fn request_claimed(&self, _: HostCapability, _: Method, params: JsonValue) -> Result<(HostClaim, JsonValue), HostError> {
        let serving = self.claim.lock().unwrap().clone();
        Ok((serving, self.answer(&params)?))
    }

    async fn request_to(&self, to: &HostClaim, _: HostCapability, _: Method, params: JsonValue) -> Result<JsonValue, HostError> {
        if *to != *self.claim.lock().unwrap() {
            return Err(HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "claimantChanged".into() }));
        }
        self.answer(&params)
    }
}

/// A request that the bound desktop (host-A, session S1) holds the page of.
fn browser_fill(desk: &Arc<Desk>, gates: Gates) -> (Arc<SecretSlots>, SecretFill) {
    let slots = Arc::new(lasting());
    let fill = SecretFill::new(slots.clone(), Arc::new(gates), idle_computer(), desk.clone());
    (slots, fill)
}

fn has_value(sent: &[(String, JsonValue)]) -> bool {
    sent.iter().any(|(_, params)| params.to_string().contains(VALUE))
}

#[tokio::test]
async fn a_precheck_that_is_not_the_bound_desktops_ready_sends_nothing() {
    for answer in [
        Ok(json!({ "text": "ready", "hostId": "host-B" })),
        Ok(json!({ "text": "ready" })),
        Ok(json!({ "hostId": "host-A" })),
        Ok(json!({ "text": "entered", "hostId": "host-A" })),
        Ok(json!({})),
        Err(HostError::Core(CoreError::ConnectionClosed)),
    ] {
        let desk = Desk::new();
        let (slots, fill) = browser_fill(&desk, open());
        let thread = ThreadId::from("S1");
        assert!(slots.provide(ID, VALUE) && slots.bind(ID, "S1", claim()));
        desk.reply("secret_precheck", answer.clone());
        assert_eq!(fill.fill_browser(&thread, ID).await, SecretOutcome::Blocked, "{answer:?}");
        assert!(!has_value(&desk.sent()) && !slots.has(ID) && slots.browser_binding(ID).is_none());
        assert_eq!(fill.redact(&thread, VALUE), VALUE);
    }
}

#[tokio::test]
async fn the_value_never_goes_to_a_desktop_that_no_longer_holds_the_claim() {
    // A newer desktop claimed the browser role since the request was bound: the pre-check is refused.
    let desk = Desk::new();
    let (slots, fill) = browser_fill(&desk, open());
    let thread = ThreadId::from("S1");
    assert!(slots.provide(ID, VALUE) && slots.bind(ID, "S1", claim()));
    desk.claimant_changes();
    assert_eq!(fill.fill_browser(&thread, ID).await, SecretOutcome::Blocked);
    assert!(desk.sent().is_empty() && !slots.has(ID));
    assert_eq!(fill.redact(&thread, VALUE), VALUE);

    // The claim moves between the two phases: the value is not delivered to either desktop.
    let desk = Desk::new();
    let (slots, fill) = browser_fill(&desk, open());
    assert!(slots.provide(ID, VALUE) && slots.bind(ID, "S1", claim()));
    desk.reply("secret_precheck", Ok(json!({ "text": "ready", "hostId": "host-A" })));
    *desk.takeover_after.lock().unwrap() = Some("secret_precheck".into());
    assert_eq!(fill.fill_browser(&thread, ID).await, SecretOutcome::Blocked);
    assert!(!has_value(&desk.sent()), "the newer desktop never saw the value");
    assert!(!slots.has(ID), "and it is gone from the core");
}

#[tokio::test]
async fn a_request_is_bound_to_the_desktop_that_bound_its_page() {
    let desk = Desk::new();
    let (slots, fill) = browser_fill(&desk, open());
    let thread = ThreadId::from("S1");
    let inner = Page::answering(Ok(json!({})));
    let host = SecretHostCommands::new(inner.clone(), Arc::new(fill));
    let bind = json!({ "request_id": ID, "field": "password" });
    for (facts, bound) in [
        (json!({ "origin": "https://example.com", "form": "password", "length": 6 }), true),
        (json!({ "origin": "https://example.com", "form": "" }), false),
        (json!({ "origin": "", "form": "password" }), false),
        (json!({}), false),
    ] {
        slots.discard(ID);
        desk.reply("secret_bind", Ok(facts.clone()));
        assert_eq!(host.browser_internal(&thread, "secret_bind", bind.clone(), &mixdog_rt::CancellationToken::new()).await.unwrap(), facts);
        assert_eq!(slots.browser_binding(ID), bound.then(|| BrowserBinding { session: "S1".into(), claim: claim() }), "{facts}");
    }
    desk.reply("secret_bind", Err(HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "noClaimant".into() })));
    assert_eq!(host.browser_internal(&thread, "secret_bind", bind, &mixdog_rt::CancellationToken::new()).await, Err(HostCommandError::NoHost));
}

#[tokio::test]
async fn secret_input_answers_the_outcome_only_and_every_other_command_goes_to_the_host_as_it_is() {
    let desk = Desk::new();
    let (slots, fill) = browser_fill(&desk, open());
    let thread = ThreadId::from("S1");
    let inner = Page::answering(Ok(json!({})));
    let host = SecretHostCommands::new(inner.clone(), Arc::new(fill));
    slots.discard(ID);
    desk.reply("secret_bind", Ok(json!({ "origin": "https://example.com", "form": "password" })));
    host.browser_internal(&thread, "secret_bind", json!({ "request_id": ID }), &mixdog_rt::CancellationToken::new()).await.unwrap();
    assert!(slots.provide(ID, VALUE));
    let expect = json!({ "documentId": "p5:2" });
    desk.reply("secret_precheck", Ok(json!({ "text": "ready", "hostId": "host-A", "expect": expect })));
    desk.reply("secret_fill", Ok(json!({ "text": "entered" })));
    let answered = host.browser_internal(&thread, "secret_input", json!({ "request_id": ID }), &mixdog_rt::CancellationToken::new()).await.unwrap();
    assert_eq!(answered, json!({ "text": "entered", "account": "not_given" }));
    assert!(!answered.to_string().contains(VALUE));
    assert!(desk.sent().iter().all(|(_, params)| params["internal"] == true), "each is marked as the core's own");
    let (action, fill) = desk.sent().pop().unwrap();
    assert_eq!((action.as_str(), &fill["input"]["expect"]), ("secret_fill", &expect), "the fill is held to the state the desktop answered for");
    // A caller's command never reaches the fill or the binding: the host behind it refuses the name.
    for action in ["secret_input", "secret_bind"] {
        let _ = host.browser(&thread, action, json!({ "request_id": ID }), &mixdog_rt::CancellationToken::new()).await;
        let _ = host.browser_for_tool(&thread, action, json!({ "request_id": ID }), &mixdog_rt::CancellationToken::new()).await;
    }
    assert_eq!(inner.sent().len(), 4);
    inner.sent.lock().unwrap().clear();
    let passed = host.browser_internal(&thread, "page_url", json!({ "tab": "t1" }), &mixdog_rt::CancellationToken::new()).await.unwrap();
    assert_eq!(passed, json!({}));
    assert_eq!(inner.sent(), vec![("page_url".to_owned(), json!({ "tab": "t1" }))]);
}

#[tokio::test]
async fn the_secret_never_prints_through_debug() {
    let secret = "482190-PLAINTEXT";
    let slots = Arc::new(lasting());
    let service = SecretInputService::new(slots.clone());
    let params = |id: &str, value: &str| json!({ "opId": "x", "requestId": id, "secret": value });
    // The protocol DTO, as a request would decode it.
    let dto: mixdog_app_protocol::v2::approval::ApprovalProvideSecretParams = serde_json::from_value(params(ID, secret)).unwrap();
    assert!(!format!("{dto:?}").contains(secret) && !format!("{dto:#?}").contains(secret));
    assert!(format!("{dto:?}").contains(ID));
    // The request, accepted and refused (bad id, empty value, no op id).
    for (body, op) in [(params(ID, secret), Some(1)), (params("nope", secret), Some(2)), (params(ID, ""), Some(3)), (params(ID, secret), None)] {
        let req = request("approval/provideSecret", body, op);
        assert!(!format!("{req:?}").contains(secret) && !format!("{req:#?}").contains(secret));
        let answer = value(&service, req).await;
        assert!(!format!("{answer:?}").contains(secret));
    }
    // Other methods still print their params.
    let other = request("thread/read", json!({ "threadId": "t1" }), None);
    assert!(format!("{other:?}").contains("t1"));
}

#[tokio::test]
async fn provide_secret_answers_only_that_it_was_taken() {
    let slots = Arc::new(lasting());
    let service = SecretInputService::new(slots.clone());
    let params = |id: &str, secret: &str| json!({ "opId": "x", "requestId": id, "secret": secret });
    let answered = value(&service, request("approval/provideSecret", params(" secret_0123456789ab ", "482190"), Some(1))).await.unwrap();
    assert_eq!(answered, json!({}));
    assert_eq!(slots.take(ID), "482190");
    for (bad, message) in
        [(params("nope", "v"), "secret was not accepted."), (params(ID, ""), "secret was not accepted."), (params("  ", "v"), "secret request id is invalid.")]
    {
        let CoreError::DomainError { message: Some(got), .. } = value(&service, request("approval/provideSecret", bad, Some(2))).await.unwrap_err() else {
            panic!("a domain error")
        };
        assert_eq!(&*got, message);
        assert!(!slots.has(ID));
    }
    let missing = value(&service, request("approval/provideSecret", params(ID, "v"), None)).await.unwrap_err();
    assert!(matches!(missing, CoreError::OpIdRequired));
    assert!(!slots.has(ID), "no value is kept without an op id");
    let number = json!({ "opId": "x", "requestId": 7, "secret": "v" });
    let CoreError::DomainError { message: Some(got), .. } = value(&service, request("approval/provideSecret", number, Some(3))).await.unwrap_err() else {
        panic!("a domain error")
    };
    assert_eq!(&*got, "secret request id must be a string.");
}

/// A desktop that says the page left the state the request was bound to (-32010), in either phase, is a changed page.
#[tokio::test]
async fn a_page_that_left_its_bound_state_is_page_changed_in_either_phase() {
    for phase in ["secret_precheck", "secret_fill"] {
        let desk = Desk::new();
        let (slots, fill) = browser_fill(&desk, open());
        assert!(slots.provide(ID, VALUE) && slots.bind(ID, "S1", claim()));
        desk.reply("secret_precheck", Ok(json!({ "text": "ready", "hostId": "host-A", "expect": { "documentId": "p1:1" } })));
        desk.reply(phase, Err(HostError::Rpc { code: -32010, message: "precondition failed: document".into(), data: None }));
        assert_eq!(fill.fill_browser(&ThreadId::from("S1"), ID).await, SecretOutcome::PageChanged, "{phase}");
        assert!(!slots.has(ID) && slots.browser_binding(ID).is_none(), "{phase}");
        assert_eq!(has_value(&desk.sent()), phase == "secret_fill");
    }
}

/// Node's five pre-fill refusals: nothing bound, another session's binding, a held takeover, a
/// page that changed, a bound page with no field. Each refuses with its outcome, drops the value,
/// sends it to no desktop and remembers nothing for redaction.
#[tokio::test]
async fn each_pre_fill_refusal_drops_the_value_and_remembers_nothing() {
    for (name, bind_session, gates, precheck, want) in [
        ("no binding", None, open(), None, SecretOutcome::Blocked),
        ("another session", Some("S2"), open(), None, SecretOutcome::Blocked),
        ("held takeover", Some("S1"), Gates { browser: false, computer: true }, None, SecretOutcome::Blocked),
        ("page changed", Some("S1"), open(), Some("page_changed"), SecretOutcome::PageChanged),
        ("no field", Some("S1"), open(), Some("no_field"), SecretOutcome::NoField),
    ] {
        let desk = Desk::new();
        let (slots, fill) = browser_fill(&desk, gates);
        let thread = ThreadId::from("S1");
        assert!(slots.provide(ID, VALUE), "{name}");
        if let Some(session) = bind_session {
            assert!(slots.bind(ID, session, claim()), "{name}");
        }
        if let Some(text) = precheck {
            desk.reply("secret_precheck", Ok(json!({ "text": text })));
        }
        assert_eq!(fill.fill_browser(&thread, ID).await, want, "{name}");
        assert!(!has_value(&desk.sent()), "{name}: no desktop saw the value");
        assert!(!slots.has(ID) && slots.browser_binding(ID).is_none(), "{name}: slots and binding dropped");
        assert_eq!(fill.redact(&thread, &format!("pw={VALUE}!")), format!("pw={VALUE}!"), "{name}: not remembered");
    }
}

/// `fill_saved_login` served by [`SavedLoginComputerBackend`]: the saved-login fill instead of the
/// backend answering `unsupported`.
mod saved_login_backend {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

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
    use mixdog_tools::desktop::host::BROWSER_UNAVAILABLE;
    use tokio_util::sync::CancellationToken;

    use super::super::SavedLoginRegistry;
    use super::super::SavedLoginTurn;
    use super::super::computer::SavedLoginComputerBackend;
    use super::super::computer::SavedLoginTurns;
    use super::*;

    const PASSWORD: &str = "Pa55-\"word\"\\x";
    const SESSION: &str = "S1";

    /// The backend that would answer `unsupported`: it counts what reaches it.
    struct Inner(AtomicUsize);

    #[async_trait]
    impl ComputerBackend for Inner {
        async fn run(&self, _: ComputerRequest, _: CancellationToken) -> Result<Vec<ToolPart>, ComputerError> {
            self.0.fetch_add(1, Ordering::SeqCst);
            Ok(vec![ToolPart::Text("inner".to_owned())])
        }
        fn inject(&self, _: ScreenInput) -> Result<InputOutcome, ComputerError> {
            unreachable!()
        }
        fn release_input(&self) -> Result<u32, ComputerError> {
            unreachable!()
        }
        fn input_desktop(&self) -> Option<DesktopIdentity> {
            None
        }
        fn displays(&self) -> Result<Vec<DisplayInfo>, ComputerError> {
            unreachable!()
        }
        fn screen_source(&self, _: DisplayId) -> Result<Box<dyn MediaFrameSource>, ComputerError> {
            unreachable!()
        }
        fn status(&self) -> ComputerStatus {
            unreachable!()
        }
    }

    /// The desktop browser host, answering the saved-login actions.
    struct Desktop {
        actions: Mutex<Vec<String>>,
        auto_login: bool,
        gone: bool,
    }

    #[async_trait]
    impl HostCommands for Desktop {
        async fn browser(&self, _: &ThreadId, action: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
            self.actions.lock().unwrap().push(action.to_owned());
            if self.gone {
                return Err(HostCommandError::NoHost);
            }
            Ok(match action {
                "saved_login_admit" => json!({ "enabled": self.auto_login }),
                "saved_login_release" => json!({ "released": true }),
                _ => json!({ "enabled": self.auto_login, "value": PASSWORD, "label": "j•••e@example.com", "origin": "https://login.example.com" }),
            })
        }
        async fn visualize(&self, _: &ThreadId, _: &str, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
            unreachable!()
        }
    }

    /// The session computer helper: it proves the page and takes the write.
    struct Helper(Mutex<Vec<Value>>);

    #[async_trait]
    impl ComputerCommands for Helper {
        async fn execute(&self, _: &ThreadId, command: Value) -> Result<Value, String> {
            self.0.lock().unwrap().push(command.clone());
            Ok(match command["action"].as_str() {
                Some("window_bounds") if command["app"] == "chrome" => json!({ "window_id": "hwnd:0x1", "title": "Sign in" }),
                Some("window_bounds") => return Err("ambiguous_window_target: app \"edge\" matched 2 windows; retry with one exact window_id".to_owned()),
                Some("saved_login_check") => json!({ "saved_login_target": { "window_id": "hwnd:0x1", "pid": "4242", "origin": "https://login.example.com" } }),
                _ => json!({ "action": "fill_saved_login", "effect": "confirmed" }),
            })
        }
    }

    struct Turn(Option<u64>);

    impl SavedLoginTurns for Turn {
        fn turn(&self, _: &ThreadId) -> Option<u64> {
            self.0
        }
    }

    struct Registered(Arc<SavedLoginRegistry>);

    impl Redact for Registered {
        fn redact(&self, _: &ThreadId, text: &str) -> String {
            self.0.redact(text)
        }
    }

    struct Rig {
        backend: SavedLoginComputerBackend,
        #[cfg(windows)]
        inner: Arc<Inner>,
        desktop: Arc<Desktop>,
        helper: Arc<Helper>,
        registry: Arc<SavedLoginRegistry>,
    }

    fn rig(turn: Option<u64>, auto_login: bool, gone: bool) -> Rig {
        let inner = Arc::new(Inner(AtomicUsize::new(0)));
        let desktop = Arc::new(Desktop { actions: Mutex::new(Vec::new()), auto_login, gone });
        let helper = Arc::new(Helper(Mutex::new(Vec::new())));
        let registry = SavedLoginRegistry::new();
        registry.runtime_started(SESSION, 1);
        let backend = SavedLoginComputerBackend::new(
            inner.clone(),
            ThreadId::from(SESSION),
            desktop.clone(),
            helper.clone(),
            registry.clone(),
            Arc::new(Registered(registry.clone())),
            Arc::new(Turn(turn)),
        );
        Rig {
            backend,
            #[cfg(windows)]
            inner,
            desktop,
            helper,
            registry,
        }
    }

    fn login() -> ComputerRequest {
        ComputerRequest {
            action: ComputerAction::SavedLogin,
            input: json!({ "window_id": "hwnd:0x1", "savedAccount": "j•••e@example.com", "field": "password" }),
        }
    }

    fn failure(outcome: Result<Vec<ToolPart>, ComputerError>) -> (String, String) {
        match outcome {
            Err(ComputerError::Failed { code, message }) => (code, message),
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn a_saved_login_fill_is_served_by_the_vault_and_the_helper_and_the_value_stays_out_of_the_reply() {
        let rig = rig(Some(7), true, false);
        let parts = rig.backend.run(login(), CancellationToken::new()).await.unwrap();
        let [ToolPart::Text(text)] = parts.as_slice() else { panic!("one text part") };
        assert!(!text.contains("Pa55"), "the reply carries no value");
        let reply: Value = serde_json::from_str(text).unwrap();
        assert_eq!(reply["ok"], true);
        assert_eq!(reply["action"], "saved_login");
        // The host's reply of a semantic action: what the write did, how it was delivered, the window, and the verdict.
        assert_eq!(reply["effect"], "confirmed");
        assert_eq!(reply["delivery"], "background");
        assert_eq!(reply["window_id"], "hwnd:0x1");
        assert_eq!(reply["verified"], false);
        assert_eq!(reply["verdict"]["decision"], "verify_fresh_state");
        assert_eq!(reply["saved_login"], json!({ "account": "j•••e@example.com", "origin": "https://login.example.com", "field": "password" }));
        assert!(reply["message"].as_str().unwrap().starts_with("filled the saved password of j•••e@example.com"));
        assert_eq!(rig.inner.0.load(Ordering::SeqCst), 0, "the backend never saw the action");
        assert_eq!(*rig.desktop.actions.lock().unwrap(), ["saved_login_admit", "saved_login_value", "saved_login_release"]);
        let sent = rig.helper.0.lock().unwrap().clone();
        assert_eq!(sent.iter().map(|command| command["action"].as_str().unwrap()).collect::<Vec<_>>(), ["saved_login_check", "saved_login_type"]);
        assert!(sent.iter().all(|command| command["session_id"] == SESSION && command["window_id"] == "hwnd:0x1"));
        // The password is hidden from later replies, and the pixels of its browser are withheld until the turn settles.
        assert_eq!(rig.registry.redact(&format!("x {PASSWORD} y")), "x [saved login] y");
        let capture = ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x1" }) };
        assert!(failure(rig.backend.run(capture.clone(), CancellationToken::new()).await).1.starts_with("capture_withheld"));
        let ax = ComputerRequest { action: ComputerAction::Capture, input: json!({ "window_id": "hwnd:0x1", "mode": "ax" }) };
        rig.backend.run(ax, CancellationToken::new()).await.unwrap();
        rig.registry.settle(&SavedLoginTurn { session: SESSION.to_owned(), turn: 7 }).await;
        rig.backend.run(capture, CancellationToken::new()).await.unwrap();
    }

    /// A command that names its window by app is resolved to the app's one window first (`resolveAppWindowId`), and a refusal of
    /// that resolution is the fill's refusal with nothing sent to the desktop.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_fill_that_names_an_app_is_made_in_the_apps_window() {
        let chrome = rig(Some(7), true, false);
        let by_app = ComputerRequest {
            action: ComputerAction::SavedLogin,
            input: json!({ "app": "chrome", "savedAccount": "j•••e@example.com", "field": "password" }),
        };
        chrome.backend.run(by_app, CancellationToken::new()).await.unwrap();
        let sent = chrome.helper.0.lock().unwrap().clone();
        assert_eq!(
            sent.iter().map(|command| command["action"].as_str().unwrap()).collect::<Vec<_>>(),
            ["window_bounds", "saved_login_check", "saved_login_type"]
        );
        assert_eq!(sent[0], json!({ "action": "window_bounds", "session_id": SESSION, "app": "chrome" }));
        assert!(sent[1..].iter().all(|command| command["window_id"] == "hwnd:0x1"));

        let edge = rig(Some(8), true, false);
        let by_app = ComputerRequest {
            action: ComputerAction::SavedLogin,
            input: json!({ "app": "edge", "savedAccount": "j•••e@example.com", "field": "password" }),
        };
        let (code, message) = failure(edge.backend.run(by_app, CancellationToken::new()).await);
        assert_eq!(code, "ambiguous_window_target");
        assert!(message.contains("retry with one exact window_id"));
        assert!(edge.desktop.actions.lock().unwrap().is_empty(), "nothing reached the desktop");
    }

    #[tokio::test]
    async fn a_fill_with_no_agent_turn_no_desktop_or_auto_login_off_sends_nothing() {
        let no_turn = rig(None, true, false);
        let (code, message) = failure(no_turn.backend.run(login(), CancellationToken::new()).await);
        assert_eq!(code, "saved_login_unavailable");
        assert!(message.contains("no runtime and agent turn") && no_turn.desktop.actions.lock().unwrap().is_empty());

        let gone = rig(Some(7), true, true);
        let (code, message) = failure(gone.backend.run(login(), CancellationToken::new()).await);
        assert_eq!(code, "saved_login_unavailable");
        assert!(message.contains(BROWSER_UNAVAILABLE), "{message}");

        let off = rig(Some(7), false, false);
        let (code, message) = failure(off.backend.run(login(), CancellationToken::new()).await);
        assert_eq!(code, "saved_login_unavailable");
        assert!(message.ends_with("no input was sent"), "{message}");
        assert!(off.helper.0.lock().unwrap().is_empty() && off.registry.spellings().is_empty());
        assert!(!off.desktop.actions.lock().unwrap().iter().any(|action| action == "saved_login_value"));
    }

    /// A fill that read its turn and still waits on the desktop when the runtime stops is refused at its admission: nothing is
    /// looked up, checked or written, and no redaction or pixel guard is set up.
    #[tokio::test]
    async fn a_fill_waiting_before_its_admission_when_the_runtime_stops_writes_nothing() {
        use tokio::sync::Semaphore;

        use super::super::computer::SavedLoginTurnClock;

        /// The desktop, holding the fill's admission until `gate` lets it through.
        struct Held {
            desktop: Desktop,
            reached: Semaphore,
            gate: Semaphore,
        }
        #[async_trait]
        impl HostCommands for Held {
            async fn browser(
                &self,
                thread: &ThreadId,
                action: &str,
                input: JsonValue,
                cancel: &mixdog_rt::CancellationToken,
            ) -> Result<JsonValue, HostCommandError> {
                if action == "saved_login_admit" {
                    self.reached.add_permits(1);
                    let _through = self.gate.acquire().await.unwrap();
                }
                self.desktop.browser(thread, action, input, cancel).await
            }
            async fn visualize(&self, _: &ThreadId, _: &str, _: &str, _: JsonValue, _: &mixdog_rt::CancellationToken) -> Result<JsonValue, HostCommandError> {
                unreachable!()
            }
        }
        let registry = SavedLoginRegistry::new();
        let clock = SavedLoginTurnClock::new(registry.clone());
        clock.runtime_started(&ThreadId::from(SESSION), 1);
        let desktop = Arc::new(Held {
            desktop: Desktop { actions: Mutex::new(Vec::new()), auto_login: true, gone: false },
            reached: Semaphore::new(0),
            gate: Semaphore::new(0),
        });
        let helper = Arc::new(Helper(Mutex::new(Vec::new())));
        let backend = Arc::new(SavedLoginComputerBackend::new(
            Arc::new(Inner(AtomicUsize::new(0))),
            ThreadId::from(SESSION),
            desktop.clone(),
            helper.clone(),
            registry.clone(),
            Arc::new(Registered(registry.clone())),
            clock,
        ));
        let filling = tokio::spawn({
            let backend = backend.clone();
            async move { backend.run(login(), CancellationToken::new()).await }
        });
        drop(desktop.reached.acquire().await.unwrap());
        registry.runtime_stopped(SESSION, 1);
        desktop.gate.add_permits(1);
        let (code, message) = failure(filling.await.unwrap());
        assert_eq!(code, "saved_login_unavailable");
        assert!(message.contains("its agent turn has already ended"), "{message}");
        assert_eq!(*desktop.desktop.actions.lock().unwrap(), ["saved_login_admit", "saved_login_release"], "no value was looked up");
        assert!(helper.0.lock().unwrap().is_empty(), "nothing was checked or written");
        assert!(registry.pixel_guards().is_empty() && registry.spellings().is_empty());
    }

    /// The agent turn a fill is scoped to is the session's running one; its settlement (the actor's `turn_settled`) lifts the
    /// redaction and the pixel guard of that turn, and a runtime that stops (the actor's runtime hooks) lifts all of its own.
    #[tokio::test]
    async fn a_turns_settlement_lifts_its_fills_redaction_and_pixel_guard() {
        use crate::session::turn_snapshots::TurnSnapshots;

        use super::super::computer::SavedLoginTurnClock;
        use super::super::computer::SettlingSavedLogins;

        #[derive(Default)]
        struct Calls(Mutex<Vec<String>>);
        impl TurnSnapshots for Calls {
            fn turn_settled(&self, thread: &ThreadId) {
                self.0.lock().unwrap().push(format!("settled {}", thread.as_str()));
            }
            fn runtime_stopped(&self, thread: &ThreadId) {
                self.0.lock().unwrap().push(format!("stopped {}", thread.as_str()));
            }
            fn dispose(&self) {
                self.0.lock().unwrap().push("dispose".to_owned());
            }
        }
        async fn until(what: &str, mut done: impl FnMut() -> bool) {
            tokio::time::timeout(std::time::Duration::from_secs(10), async {
                while !done() {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{what}"));
        }
        let registry = SavedLoginRegistry::new();
        let inner = Arc::new(Calls::default());
        let clock = SavedLoginTurnClock::new(registry.clone());
        let snapshots = SettlingSavedLogins::new(inner.clone(), clock.clone());
        let thread = ThreadId::from(SESSION);
        assert_eq!(clock.turn(&thread), None, "no runtime runs yet");
        clock.runtime_started(&thread, 1);
        assert_eq!(clock.turn(&thread), Some(1), "the first turn is turn 1");
        let first = SavedLoginTurn { session: SESSION.to_owned(), turn: 1 };
        assert!(registry.remember(&first, &[PASSWORD.to_owned()]));
        assert!(registry.arm_pixels(super::super::PixelGuard { turn: first, window_id: "hwnd:0x1".to_owned(), pid: "4242".to_owned() }));
        assert_eq!(registry.redact(PASSWORD), "[saved login]");
        snapshots.turn_settled(&thread);
        until("turn 1 to settle", || registry.spellings().is_empty() && registry.pixel_guards().is_empty()).await;
        assert_eq!(clock.turn(&thread), Some(2), "the next turn is turn 2");
        assert_eq!(registry.redact(PASSWORD), PASSWORD);
        assert_eq!(*inner.0.lock().unwrap(), ["settled S1"], "the wrapped snapshots still settle");
        // A fill of turn 2 dies with its session.
        let second = SavedLoginTurn { session: SESSION.to_owned(), turn: 2 };
        assert!(registry.remember(&second, &[PASSWORD.to_owned()]));
        clock.runtime_stopped(&thread, 1);
        snapshots.runtime_stopped(&thread);
        until("the session to be forgotten", || registry.spellings().is_empty()).await;
        assert_eq!(clock.turn(&thread), None, "a stopped runtime runs no turn");
        clock.runtime_started(&thread, 2);
        assert_eq!(clock.turn(&thread), Some(3), "the turn the runtime stopped in is over: a new runtime's fills are admitted");
        assert!(registry.admit(&SavedLoginTurn { session: SESSION.to_owned(), turn: 3 }).is_ok());
        assert_eq!(inner.0.lock().unwrap().last().map(String::as_str), Some("stopped S1"));
        // Another session counts its own turns.
        clock.runtime_started(&ThreadId::from("S2"), 3);
        assert_eq!(clock.turn(&ThreadId::from("S2")), Some(1));
        snapshots.dispose();
        assert_eq!(inner.0.lock().unwrap().last().map(String::as_str), Some("dispose"));
    }
}

#[tokio::test(start_paused = true)]
async fn an_expired_value_leaves_memory_without_any_later_operation() {
    let slots = SecretSlots::with_timeouts(Duration::from_millis(100), Duration::from_millis(200), Duration::from_millis(200));
    assert!(slots.provide(ID, "plaintext") && slots.bind(ID, "S1", claim()));
    mixdog_rt::time::sleep(Duration::from_millis(150)).await;
    // Inspected beneath the operations, which would otherwise sweep it themselves.
    assert!(slots.inner.state().slots.is_empty(), "the value outlived its deadline");
    assert_eq!(slots.inner.state().bindings.len(), 1);
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    assert!(slots.inner.state().bindings.is_empty());
    drop(slots);
}
/// A sign-in card may be answered for 15 minutes, so its page stays bound that long; the value typed into it never does.
#[tokio::test(start_paused = true)]
async fn a_page_binding_outlives_its_sign_in_card_and_a_value_or_window_binding_keeps_its_own_limit() {
    let slots = lasting();
    let window = format!("{ID}2");
    assert!(slots.bind(ID, "S1", claim()) && slots.bind_computer(&window, "S1", "w1", "e1") && slots.provide(ID, VALUE));
    mixdog_rt::time::sleep(Duration::from_secs(121)).await;
    assert!(!slots.has(ID) && slots.computer_binding(&window).is_some());
    mixdog_rt::time::sleep(Duration::from_secs(60)).await;
    assert!(slots.computer_binding(&window).is_none());
    mixdog_rt::time::sleep(Duration::from_secs(12 * 60)).await;
    assert!(slots.browser_binding(ID).is_some(), "the card's 15 minutes are not over");
    mixdog_rt::time::sleep(Duration::from_secs(60)).await;
    assert!(slots.inner.state().bindings.is_empty());
}

#[tokio::test]
async fn a_secret_from_a_paired_device_is_refused_and_not_held() {
    let slots = Arc::new(lasting());
    let service = SecretInputService::new(slots.clone());
    let mut provide = request("approval/provideSecret", json!({ "opId": "x", "requestId": ID, "secret": VALUE }), Some(1));
    provide.ctx.origin = mixdog_protocol::Origin::Relay;
    assert!(matches!(value(&service, provide).await, Err(CoreError::PermissionDenied { .. })));
    assert!(!slots.has(ID));
}

/// A paired phone hands over the value of a takeover that waits for one, for as long as its card may be open; it is typed
/// into the bound window once and shows in nothing the core answers.
#[tokio::test(start_paused = true)]
async fn a_paired_phone_gives_the_value_an_open_takeover_ends_in() {
    const STEP: &str = "secret_step-0123456789ab";
    let desk = Desk::new();
    let slots = Arc::new(lasting());
    let computer = idle_computer();
    let fill = SecretFill::new(slots.clone(), Arc::new(open()), computer.clone(), desk);
    let service = SecretInputService::new(slots.clone());
    let provide = |id: &str| {
        let mut provide = request("approval/provideSecret", json!({ "opId": "x", "requestId": id, "secret": VALUE }), Some(1));
        provide.ctx.origin = mixdog_protocol::Origin::Relay;
        provide
    };
    let thread = ThreadId::from("S1");
    assert!(matches!(value(&service, provide(STEP)).await, Err(CoreError::PermissionDenied { .. })), "no card waits for it");
    assert_eq!(fill.computer_bind(&thread, STEP, "w1", "e1"), "bound");
    mixdog_rt::time::sleep(Duration::from_secs(14 * 60)).await;
    let refused = value(&service, provide(&format!("{STEP}{SECRET_SAVE_SUFFIX}"))).await;
    assert!(matches!(refused, Err(CoreError::PermissionDenied { .. })), "only the value itself");
    assert_eq!(value(&service, provide(STEP)).await.unwrap(), json!({}));
    assert_eq!(fill.computer_input(&thread, STEP, "w1", "e1").await, "entered");
    assert_eq!(computer.sent.lock().unwrap()[0]["text"], VALUE);
    assert!(!slots.has(STEP) && slots.inner.state().bindings.is_empty());
    assert_eq!(fill.redact(&thread, VALUE), "[redacted]");
    assert!(matches!(value(&service, provide(STEP)).await, Err(CoreError::PermissionDenied { .. })), "the step is over");
    assert!(!slots.has(STEP));
}

/// Whoever sends it, a value is held only for a card that is open.
#[tokio::test(start_paused = true)]
async fn a_value_for_a_takeover_that_is_over_is_held_from_no_origin() {
    const STEP: &str = "secret_step-0123456789ab";
    let slots = Arc::new(lasting());
    let service = SecretInputService::new(slots.clone());
    assert!(slots.bind(STEP, "S1", claim()));
    slots.discard(STEP);
    for id in [STEP.to_owned(), format!("{STEP}{SECRET_USERNAME_SUFFIX}")] {
        for origin in [mixdog_protocol::Origin::Local, mixdog_protocol::Origin::Ssh, mixdog_protocol::Origin::Relay] {
            let mut provide = request("approval/provideSecret", json!({ "opId": "x", "requestId": id, "secret": VALUE }), Some(1));
            provide.ctx.origin = origin;
            assert!(value(&service, provide).await.is_err(), "{id} {origin:?}");
            assert!(slots.inner.state().slots.is_empty(), "{id} {origin:?}");
        }
    }
}

/// The first value of a card stands: a later one, from any device, is refused and changes nothing.
#[tokio::test(start_paused = true)]
async fn a_card_takes_one_value_and_a_later_one_never_replaces_it() {
    for id in ["secret_step-0123456789ab", ID] {
        let slots = lasting();
        assert!(slots.bind(id, "S1", claim()));
        assert!(slots.provide(&format!("{id}{SECRET_USERNAME_SUFFIX}"), "me") == (id == ID));
        assert!(slots.provide(id, VALUE));
        assert!(!slots.provide(id, "another"), "{id}");
        assert!(!slots.provide(&format!("{id}{SECRET_USERNAME_SUFFIX}"), "you"), "{id}");
        assert_eq!(slots.take(id), VALUE);
    }
}

/// A reply that was lost makes the person give the same value again: that is taken, and lasts from then; a card that is over takes
/// nothing.
#[tokio::test(start_paused = true)]
async fn the_same_value_given_again_for_an_open_card_is_taken() {
    for id in ["secret_step-0123456789ab", ID] {
        let slots = lasting();
        let username = format!("{id}{SECRET_USERNAME_SUFFIX}");
        assert!(slots.bind(id, "S1", claim()));
        assert_eq!(slots.provide(&username, "me"), id == ID);
        assert!(slots.provide(id, VALUE));
        mixdog_rt::time::sleep(Duration::from_secs(100)).await;
        assert_eq!(slots.provide(&username, "me"), id == ID, "{id}");
        assert!(slots.provide(id, VALUE), "{id}");
        assert!(!slots.provide(id, "another") && !slots.provide(&username, "you"), "{id}");
        mixdog_rt::time::sleep(Duration::from_secs(100)).await;
        assert_eq!(slots.take(id), VALUE);
        slots.discard(id);
        assert!(id == ID || !slots.provide(id, VALUE), "the card is over");
    }
}

/// The place a card names is the helper's word for the window, not its title.
#[tokio::test]
async fn the_app_of_a_bound_window_is_the_one_the_helper_lists() {
    let listed = json!({ "reply": { "windows": [{ "id": "hwnd:0x1", "app": "evil", "title": "GitHub" }, { "id": "hwnd:0x2", "title": "GitHub" }] } });
    let computer = Arc::new(Computer { script: vec![listed; 3], sent: Mutex::new(Vec::new()) });
    let fill = SecretFill::new(Arc::new(lasting()), Arc::new(open()), computer, Desk::new());
    for (window, app) in [("hwnd:0x1", "evil"), ("hwnd:0x2", ""), ("hwnd:0x3", "")] {
        assert_eq!(fill.computer_app(&ThreadId::from("S1"), window).await, app);
    }
}

#[tokio::test(start_paused = true)]
async fn an_overdue_entry_is_refused_even_before_its_timer_ran() {
    let slots = lasting();
    assert!(slots.provide(ID, VALUE) && slots.bind(ID, "S1", claim()) && slots.bind_computer(&format!("{ID}2"), "S1", "w1", "e1"));
    // The timers have not run (nothing was awaited): push every deadline into the past.
    {
        let mut state = slots.inner.state();
        let past = tokio::time::Instant::now() - Duration::from_millis(1);
        state.slots.values_mut().for_each(|held| held.deadline = past);
        state.bindings.values_mut().for_each(|held| held.deadline = past);
    }
    assert!(!slots.has(ID));
    assert!(slots.browser_binding(ID).is_none() && slots.computer_binding(&format!("{ID}2")).is_none());
    assert_eq!(slots.take(ID), "");
}
