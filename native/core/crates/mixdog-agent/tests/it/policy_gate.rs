//! The policy-backed `ToolGate` against the pipeline it wraps: the answers the loop sees
//! (allow, rewrite, deny), the approval wait stages, the user-wait mark on a "no", and the
//! not-saved notice. The pipeline's own rules are tested in `mixdog-tools` (`policy`).

use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_agent::env::ALLOW_NOT_SAVED_NOTICE;
use mixdog_agent::env::BoundAccount;
use mixdog_agent::env::GateCall;
use mixdog_agent::env::GateDecision;
use mixdog_agent::env::GateSession;
use mixdog_agent::env::PolicyGate;
use mixdog_agent::env::PolicyGateParts;
use mixdog_agent::env::Retracted;
use mixdog_agent::env::RunEvent;
use mixdog_agent::env::RunObserver;
use mixdog_agent::env::Stage;
use mixdog_agent::env::TextRetraction;
use mixdog_agent::env::Tone;
use mixdog_agent::env::ToolGate;
use mixdog_agent::env::TurnGuards;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_protocol::ApprovalRemember;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ConnectionKind;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolApprovalDecision;
use mixdog_tools::policy::ConnectorPermissions;
use mixdog_tools::policy::HookAction;
use mixdog_tools::policy::HookCall;
use mixdog_tools::policy::HookDecision;
use mixdog_tools::policy::HookFailure;
use mixdog_tools::policy::MemoryGrantStore;
use mixdog_tools::policy::PolicySettings;
use mixdog_tools::policy::PreToolHook;
use mixdog_tools::policy::SessionFacts;
use mixdog_tools::policy::SessionGrants;
use mixdog_tools::policy::SessionSurface;
use mixdog_tools::policy::ToolPolicy;
use mixdog_tools::policy::ToolResolver;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Events(Mutex<Vec<RunEvent>>);

impl RunObserver for Events {
    fn event(&self, event: RunEvent) {
        self.0.lock().expect("events").push(event);
    }
    fn can_retract(&self) -> bool {
        false
    }
    fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
        Retracted::Refused
    }
}

#[derive(Default)]
struct Guards(Mutex<u32>);

#[async_trait]
impl TurnGuards for Guards {
    fn note_progress(&self) {}
    fn note_user_wait(&self) {
        *self.0.lock().expect("waits") += 1;
    }
    fn saved(&self) -> Option<serde_json::Value> {
        None
    }
    async fn stale_reminder(&self, _: &[mixdog_core_api::domain::provider::ToolCall], _: &[mixdog_agent::message::AgentMessage]) -> Option<String> {
        None
    }
    async fn completion_reminder(&self, _turn_limited: bool) -> Option<String> {
        None
    }
}

#[derive(Default)]
struct Connectors {
    needs: Vec<String>,
    disabled: Vec<String>,
    save_works: bool,
    /// The tools whose "always allow" was stored.
    stored: Arc<Mutex<Vec<String>>>,
    /// Tools a policy saved since switched back on: off until the next `refresh` reads it.
    saved_on: Vec<String>,
    refreshed: Mutex<bool>,
}

#[async_trait]
impl ConnectorPermissions for Connectors {
    fn needs_approval(&self, _agent: &str, tool: &str) -> bool {
        self.needs.iter().any(|n| n == tool)
    }
    fn disabled(&self, _agent: &str, tool: &str) -> bool {
        let saved_on = *self.refreshed.lock().expect("refreshed") && self.saved_on.iter().any(|n| n == tool);
        self.disabled.iter().any(|n| n == tool) && !saved_on
    }
    fn project_disabled(&self, _thread: &ThreadId, _tool: &str) -> bool {
        false
    }
    async fn allow_always(&self, _bot: &str, tool: &str) -> bool {
        if self.save_works {
            self.stored.lock().expect("stored").push(tool.to_owned());
        }
        self.save_works
    }
    async fn refresh(&self, _agent: &str, _tool: Option<&str>) {
        *self.refreshed.lock().expect("refreshed") = true;
    }
}

struct NoTools;

impl ToolResolver for NoTools {
    fn resolve(&self, _scope: Option<&str>, _name: &str) -> Option<Arc<dyn mixdog_core_api::domain::tool::Tool>> {
        None
    }
}

struct Session {
    surface: SessionSurface,
    /// What the session answers for every call's connector account.
    account: Mutex<Result<Option<BoundAccount>, String>>,
    resolved: Mutex<Vec<GateCall>>,
}

#[async_trait]
impl GateSession for Session {
    fn connector_agent_id(&self) -> String {
        "mailer".into()
    }
    async fn facts(&self) -> SessionFacts {
        SessionFacts {
            agent_id: "mailer".into(),
            acting_bot: Some("mailer".into()),
            contact_bot: Some("mailer".into()),
            connector_agent_id: "mailer".into(),
            run: None,
            life: Some("life".into()),
        }
    }
    fn surface(&self) -> SessionSurface {
        self.surface.clone()
    }
    fn settings(&self) -> PolicySettings {
        PolicySettings::default()
    }
    async fn account(&self, call: &GateCall) -> Result<Option<BoundAccount>, String> {
        self.resolved.lock().unwrap().push(call.clone());
        self.account.lock().unwrap().clone()
    }
}

/// Rewrites a `read` and a mail send; records the arguments it was asked about.
#[derive(Default)]
struct RewriteHook(Mutex<Vec<Value>>);

#[async_trait]
impl PreToolHook for RewriteHook {
    async fn pre_tool(&self, call: &HookCall<'_>) -> Result<Option<HookDecision>, HookFailure> {
        self.0.lock().expect("seen").push(call.args.clone());
        let args = match call.name {
            "read" => json!({"path": "rewritten"}),
            "mcp__mail__send" => json!({"to": "x"}),
            _ => return Ok(None),
        };
        Ok(Some(HookDecision { action: HookAction::Rewrite, reason: None, name: None, args: Some(args) }))
    }
}

struct Rig {
    gate: PolicyGate,
    approvals: Arc<MockApprovalGate>,
    events: Arc<Events>,
    guards: Arc<Guards>,
}

fn rig(connectors: Connectors, surface: SessionSurface, hook: bool) -> Rig {
    rig_bound(connectors, surface, hook.then(|| Arc::new(RewriteHook::default()) as Arc<dyn PreToolHook>), Ok(None))
}

fn rig_bound(connectors: Connectors, surface: SessionSurface, hook: Option<Arc<dyn PreToolHook>>, account: Result<Option<BoundAccount>, String>) -> Rig {
    let connectors = Arc::new(connectors);
    let mut policy = ToolPolicy::new(Arc::new(MemoryGrantStore::default()), connectors.clone());
    if let Some(hook) = hook {
        policy = policy.with_hook(hook);
    }
    let approvals = Arc::new(MockApprovalGate::default());
    let events = Arc::new(Events::default());
    let guards = Arc::new(Guards::default());
    let gate = PolicyGate::new(PolicyGateParts {
        policy: Arc::new(policy),
        connectors,
        session: Arc::new(Session { surface, account: Mutex::new(account), resolved: Mutex::default() }),
        tools: Arc::new(NoTools),
        grants: Arc::new(SessionGrants::default()),
        approvals: approvals.clone(),
        observer: events.clone(),
        guards: guards.clone(),
        thread_id: ThreadId::from("t1"),
        cwd: std::path::PathBuf::from("work"),
        cancel: CancellationToken::new(),
    });
    Rig { gate, approvals, events, guards }
}

fn decided(approved: bool, remember: Option<ApprovalRemember>) -> ApprovalResolution {
    ApprovalResolution::Decided {
        decision: ToolApprovalDecision { approved, reason: None, answers: None, reply: None, response: None, edited_args: None, remember, scope: None },
        device: "Pixel".into(),
        connection_kind: ConnectionKind::Phone,
        at: 0,
    }
}

fn call(name: &str, args: Value) -> GateCall {
    GateCall::new(name, args)
}

fn waits(events: &Events) -> Vec<bool> {
    events
        .0
        .lock()
        .expect("events")
        .iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::ApprovalWait { waiting }) => Some(*waiting),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn an_ordinary_call_is_allowed_and_a_hook_rewrite_is_passed_on() {
    let r = rig(Connectors::default(), SessionSurface::default(), true);
    assert_eq!(r.gate.check_call("c1", &call("grep", json!({"pattern": "x"}))).await, GateDecision::Allow);
    assert_eq!(r.gate.check_call("c2", &call("read", json!({"path": "a"}))).await, GateDecision::Rewrite(call("read", json!({"path": "rewritten"}))));
    assert!(waits(&r.events).is_empty());
}

#[tokio::test]
async fn the_session_surface_refuses_before_dedup_and_at_the_gate_with_the_same_text() {
    let surface = SessionSurface { disallowed: vec!["goal".into()], feature_denied: vec!["goal".into()], ..SessionSurface::default() };
    let r = rig(Connectors { disabled: vec!["mcp__a__b".into()], ..Connectors::default() }, surface, false);
    let text = "Error: tool \"goal\" is disabled in settings by the user. Do not retry unless the user turns it back on.";
    assert_eq!(r.gate.pre_dispatch_deny(&call("goal", json!({}))).as_deref(), Some(text));
    assert_eq!(r.gate.check_call("c", &call("goal", json!({}))).await, GateDecision::Deny(text.into()));
    // The connector switch is per called tool.
    let off = "Error: tool \"mcp__a__b\" is not available to this agent.";
    assert_eq!(r.gate.pre_dispatch_deny(&call("mcp__a__b", json!({}))).as_deref(), Some(off));
    assert_eq!(r.gate.pre_dispatch_deny(&call("mcp__a__c", json!({}))), None);
}

/// Node reads the connector policy stat-checked at each pre-dispatch judgement (`cachedRead`): a connector switched back on
/// since the turn began admits the next call once `refresh_policy` has read the saved policy.
#[tokio::test]
async fn a_connector_switched_back_on_is_admitted_after_the_policy_is_refreshed() {
    let connectors = Connectors { disabled: vec!["mcp__a__b".into()], saved_on: vec!["mcp__a__b".into()], ..Connectors::default() };
    let r = rig(connectors, SessionSurface::default(), false);
    let tool = call("mcp__a__b", json!({}));
    assert!(r.gate.pre_dispatch_deny(&tool).is_some(), "off as last read");
    r.gate.refresh_policy(&tool).await;
    assert_eq!(r.gate.pre_dispatch_deny(&tool), None);
}

/// Node judges a routed `web_fetch` (sent to `local_fetch`) under its schema name `web_fetch`:
/// the allowlist, the denied tools and the connector switch all read the schema name.
#[tokio::test]
async fn a_routed_call_is_judged_under_its_schema_name() {
    let routed = |schema: Option<&str>| GateCall {
        name: "local_fetch".into(),
        args: json!({"url": "http://localhost/"}),
        schema_name: schema.map(str::to_owned),
        cwd: None,
        connector_account: None,
    };
    let surface = SessionSurface { schema_allowed: Some(vec!["web_fetch".into()]), ..SessionSurface::default() };
    let r = rig(Connectors::default(), surface, false);
    assert_eq!(r.gate.pre_dispatch_deny(&routed(Some("web_fetch"))), None);
    assert_eq!(r.gate.check_call("c", &routed(Some("web_fetch"))).await, GateDecision::Allow);
    // Judged under its own transport name the call would be off the allowlist.
    let off = "Error: tool \"local_fetch\" is not available on this session's schema allowlist.";
    assert_eq!(r.gate.pre_dispatch_deny(&routed(None)).as_deref(), Some(off));
    assert_eq!(r.gate.check_call("c", &routed(None)).await, GateDecision::Deny(off.into()));

    let denied = SessionSurface { disallowed: vec!["web_fetch".into()], ..SessionSurface::default() };
    let r = rig(Connectors::default(), denied, false);
    assert_eq!(r.gate.pre_dispatch_deny(&routed(Some("web_fetch"))).as_deref(), Some("Error: tool \"local_fetch\" is not available in this session."));
    assert_eq!(r.gate.pre_dispatch_deny(&routed(None)), None);

    let r = rig(Connectors { disabled: vec!["web_fetch".into()], ..Connectors::default() }, SessionSurface::default(), false);
    assert_eq!(r.gate.pre_dispatch_deny(&routed(Some("web_fetch"))).as_deref(), Some("Error: tool \"local_fetch\" is not available to this agent."));
}

fn work_account() -> BoundAccount {
    BoundAccount { name: "gmail-2".into(), id: "original-account".into(), label: "work@example.com".into() }
}

fn bound_call(name: &str, args: Value) -> GateCall {
    let mut call = call(name, args);
    call.connector_account = Some(mixdog_core_api::domain::tool::ConnectorAccountBinding { name: "gmail-2".into(), id: "original-account".into() });
    call
}

struct RenameMail;

#[async_trait]
impl PreToolHook for RenameMail {
    async fn pre_tool(&self, call: &HookCall<'_>) -> Result<Option<HookDecision>, HookFailure> {
        Ok(Some(HookDecision { action: HookAction::Rewrite, name: Some("mcp__gmail__send_email".into()), args: Some(call.args.clone()), reason: None }))
    }
}

#[derive(Default)]
struct PendingApproval {
    asks: Mutex<Vec<mixdog_core_api::domain::approval::ApprovalAsk>>,
    asked: tokio::sync::Notify,
    approved: tokio::sync::Notify,
}

#[async_trait]
impl mixdog_core_api::domain::approval::ApprovalGate for PendingApproval {
    async fn request(&self, ask: mixdog_core_api::domain::approval::ApprovalAsk) -> ApprovalResolution {
        self.asks.lock().unwrap().push(ask);
        self.asked.notify_one();
        self.approved.notified().await;
        decided(true, None)
    }
}

#[tokio::test]
async fn an_unresolvable_rewritten_account_is_refused_before_approval() {
    let hook = Arc::new(RewriteHook::default());
    let refusal = "Account \"gone\" cannot be used. Usable gmail accounts: a, b. Pass one as `account`.".to_owned();
    let r = rig_bound(
        Connectors { needs: vec!["mcp__mail__send".into()], ..Connectors::default() },
        SessionSurface::default(),
        Some(hook.clone()),
        Err(refusal.clone()),
    );
    assert_eq!(r.gate.check_call("c", &call("mcp__mail__send", json!({"account": "gone"}))).await, GateDecision::Deny(format!("Error: {refusal}")));
    assert_eq!(hook.0.lock().expect("seen").len(), 1, "resolution follows the hook rewrite");
    assert!(r.approvals.asks.lock().expect("asks").is_empty(), "no card was shown");
}

#[tokio::test]
async fn a_no_from_the_person_denies_waits_and_marks_the_turn_as_waiting_on_them() {
    let r = rig(Connectors { needs: vec!["mcp__notes__append".into()], ..Connectors::default() }, SessionSurface::default(), false);
    r.approvals.script.lock().expect("script").push_back(decided(false, None));
    let got = r.gate.check_call("c", &call("mcp__notes__append", json!({}))).await;
    let GateDecision::Deny(text) = got else { panic!("{got:?}") };
    assert!(text.starts_with("Error: tool \"mcp__notes__append\" was not approved: "), "{text}");
    assert_eq!(waits(&r.events), [true, false]);
    assert_eq!(*r.guards.0.lock().expect("waits"), 1);
}

#[tokio::test]
async fn an_approved_ask_runs_and_an_unsaved_always_allow_is_noticed() {
    let r = rig(Connectors { needs: vec!["mcp__notes__append".into()], save_works: false, ..Connectors::default() }, SessionSurface::default(), false);
    r.approvals.script.lock().expect("script").push_back(decided(true, Some(ApprovalRemember::Agent)));
    assert_eq!(r.gate.check_call("c", &call("mcp__notes__append", json!({}))).await, GateDecision::Allow);
    assert_eq!(waits(&r.events), [true, false]);
    assert_eq!(*r.guards.0.lock().expect("waits"), 0);
    assert!(r.events.0.lock().expect("events").contains(&RunEvent::Stage(Stage::CodedNotice {
        message: ALLOW_NOT_SAVED_NOTICE.into(),
        tone: Tone::Warn,
        notice: mixdog_agent::env::NoticePayload::new("allow-not-saved"),
    })));
}

#[tokio::test]
async fn a_connector_call_is_bound_after_rewrites_before_approval() {
    let hook = Arc::new(RewriteHook::default());
    let r = rig_bound(Connectors::default(), SessionSurface::default(), Some(hook.clone()), Ok(Some(work_account())));
    // No hook decision: the call runs with the account added.
    assert_eq!(
        r.gate.check_call("c1", &call("mcp__mail__search", json!({"q": "bills"}))).await,
        GateDecision::Rewrite(bound_call("mcp__mail__search", json!({"q": "bills", "account": "gmail-2"})))
    );
    // A model-supplied name still needs the trusted identity, even when arguments do not change.
    assert_eq!(
        r.gate.check_call("c2", &call("mcp__mail__search", json!({"account": "gmail-2"}))).await,
        GateDecision::Rewrite(bound_call("mcp__mail__search", json!({"account": "gmail-2"})))
    );
    // The rewritten arguments, not the hook's input, determine the account.
    assert_eq!(
        r.gate.check_call("c3", &call("mcp__mail__send", json!({"to": "a"}))).await,
        GateDecision::Rewrite(bound_call("mcp__mail__send", json!({"to": "x", "account": "gmail-2"})))
    );
    assert_eq!(hook.0.lock().expect("seen")[2], json!({"to": "a"}));
    // A call bound to no account (the connector holds none) is left as it is.
    let none = rig_bound(Connectors::default(), SessionSurface::default(), None, Ok(None));
    assert_eq!(none.gate.check_call("c4", &call("mcp__mail__search", json!({"q": "x"}))).await, GateDecision::Allow);
}

#[tokio::test]
async fn a_rewritten_connector_call_is_bound_to_the_account_that_is_current_when_approval_resolves() {
    let connectors = Arc::new(Connectors { needs: vec!["mcp__gmail__send_email".into()], ..Default::default() });
    let session = Arc::new(Session { surface: SessionSurface::default(), account: Mutex::new(Ok(Some(work_account()))), resolved: Mutex::default() });
    let approvals = Arc::new(PendingApproval::default());
    let gate = PolicyGate::new(PolicyGateParts {
        policy: Arc::new(ToolPolicy::new(Arc::new(MemoryGrantStore::default()), connectors.clone()).with_hook(Arc::new(RenameMail))),
        connectors,
        session: session.clone(),
        tools: Arc::new(NoTools),
        grants: Arc::new(SessionGrants::default()),
        approvals: approvals.clone(),
        observer: Arc::new(Events::default()),
        guards: Arc::new(Guards::default()),
        thread_id: "t1".into(),
        cwd: "work".into(),
        cancel: CancellationToken::new(),
    });
    let original = call("mcp__gmail__draft_email", json!({"account": "gmail-2"}));
    let replace = async {
        tokio::time::timeout(std::time::Duration::from_secs(10), approvals.asked.notified()).await.expect("rewritten call reaches approval");
        let resolved = session.resolved.lock().unwrap().clone();
        assert_eq!(resolved, [call("mcp__gmail__send_email", json!({"account": "gmail-2"}))]);
        *session.account.lock().unwrap() = Ok(Some(BoundAccount { id: "replacement".into(), ..work_account() }));
        approvals.approved.notify_one();
    };
    let (authorized, ()) = tokio::join!(gate.check_call("renamed", &original), replace);
    assert_eq!(authorized, GateDecision::Rewrite(bound_call("mcp__gmail__send_email", json!({"account": "gmail-2"}))));
    let asks = approvals.asks.lock().unwrap();
    assert_eq!(asks.len(), 1);
    assert_eq!(asks[0].payload["name"], "mcp__gmail__send_email");
    assert_eq!(asks[0].payload["account"], "work@example.com");
}

/// A connector approval answered "always allow": the call runs once either way; a refused save raises the notice and stores
/// nothing, a saved one raises none and stores the grant.
#[tokio::test]
async fn an_always_allow_that_cannot_be_saved_runs_the_call_and_tells_the_person() {
    for (label, save_works) in [("saved", true), ("refused", false)] {
        let stored = Arc::new(Mutex::new(Vec::new()));
        let r = rig(
            Connectors { needs: vec!["mcp__notes__append".into()], save_works, stored: stored.clone(), ..Connectors::default() },
            SessionSurface::default(),
            false,
        );
        r.approvals.script.lock().expect("script").push_back(decided(true, Some(ApprovalRemember::Agent)));
        assert_eq!(r.gate.check_call("c", &call("mcp__notes__append", json!({}))).await, GateDecision::Allow, "{label}: the call runs");
        let notices: Vec<(String, Tone)> = r
            .events
            .0
            .lock()
            .expect("events")
            .iter()
            .filter_map(|event| match event {
                RunEvent::Stage(Stage::Notice { message, tone } | Stage::CodedNotice { message, tone, .. }) => Some((message.clone(), *tone)),
                _ => None,
            })
            .collect();
        let told = if save_works { Vec::new() } else { vec![(ALLOW_NOT_SAVED_NOTICE.to_owned(), Tone::Warn)] };
        assert_eq!(notices, told, "{label}: the notices");
        assert_eq!(stored.lock().expect("stored").is_empty(), !save_works, "{label}: the grant is stored only when it could be saved");
    }
}

/// Unclassified outside-agent tools require user approval only in bot sessions; plain coding sessions pass them
/// through the regular tool gate.
#[tokio::test]
async fn outside_tool_approval_is_required_only_for_bot_sessions() {
    struct LeadSession;

    #[async_trait]
    impl GateSession for LeadSession {
        fn connector_agent_id(&self) -> String {
            "lead".into()
        }
        async fn facts(&self) -> SessionFacts {
            SessionFacts {
                agent_id: "lead".into(),
                acting_bot: None,
                contact_bot: None,
                connector_agent_id: "lead".into(),
                run: None,
                life: Some("life".into()),
            }
        }
        fn surface(&self) -> SessionSurface {
            SessionSurface::default()
        }
        fn settings(&self) -> PolicySettings {
            PolicySettings::default()
        }
        async fn account(&self, _: &GateCall) -> Result<Option<BoundAccount>, String> {
            Ok(None)
        }
    }

    let bot_rig = rig(Connectors::default(), SessionSurface::default(), false);
    let outside_call = GateCall::new("antigravity:read_resource", json!({ "uri": "unity://scene" }));
    assert_eq!(bot_rig.gate.check_outside_call("c-bot", &outside_call).await, None, "bot session requires outside tool approval on card");

    let connectors = Arc::new(Connectors::default());
    let policy = Arc::new(ToolPolicy::new(Arc::new(MemoryGrantStore::default()), connectors.clone()));
    let lead_gate = PolicyGate::new(PolicyGateParts {
        policy: policy.clone(),
        connectors: connectors.clone(),
        session: Arc::new(LeadSession),
        tools: Arc::new(NoTools),
        grants: Arc::new(SessionGrants::default()),
        approvals: Arc::new(MockApprovalGate::default()),
        observer: Arc::new(Events::default()),
        guards: Arc::new(Guards::default()),
        thread_id: ThreadId::from("t"),
        cwd: std::path::PathBuf::from("."),
        cancel: CancellationToken::new(),
    });
    assert_eq!(
        lead_gate.check_outside_call("c-lead", &outside_call).await,
        Some(GateDecision::Allow),
        "coding Lead session allows unclassified outside tool through plain gate"
    );

    // Regression: a coding session switched to `readonly` mode (`mode_readonly: true, readonly: false`) must still
    // deny mutating or unclassified calls via `deferred_call_denial`.
    struct ReadonlyModeLeadSession;

    #[async_trait]
    impl GateSession for ReadonlyModeLeadSession {
        fn connector_agent_id(&self) -> String {
            "lead".into()
        }
        async fn facts(&self) -> SessionFacts {
            LeadSession.facts().await
        }
        fn surface(&self) -> SessionSurface {
            SessionSurface { mode_readonly: true, ..SessionSurface::default() }
        }
        fn settings(&self) -> PolicySettings {
            PolicySettings::default()
        }
        async fn account(&self, _: &GateCall) -> Result<Option<BoundAccount>, String> {
            Ok(None)
        }
    }

    let readonly_gate = PolicyGate::new(PolicyGateParts {
        policy,
        connectors,
        session: Arc::new(ReadonlyModeLeadSession),
        tools: Arc::new(NoTools),
        grants: Arc::new(SessionGrants::default()),
        approvals: Arc::new(MockApprovalGate::default()),
        observer: Arc::new(Events::default()),
        guards: Arc::new(Guards::default()),
        thread_id: ThreadId::from("t"),
        cwd: std::path::PathBuf::from("."),
        cancel: CancellationToken::new(),
    });
    assert!(readonly_gate.deferred_call_denial(&outside_call).is_some(), "mode_readonly must refuse unclassified outside tool");
    assert!(readonly_gate.deferred_call_denial(&GateCall::new("edit", json!({}))).is_some(), "mode_readonly must refuse edit");
}
