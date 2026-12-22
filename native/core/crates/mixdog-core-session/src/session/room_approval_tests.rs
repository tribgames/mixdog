//! A member's approval as its room shows it, against `fixtures/room-approvals/golden.json`
//! (recorded from the real `ask-user-tool.mjs` callers, `normalizeToolApprovalRequest` and
//! `decorateRoomSnapshot`), and the room's answer through the session's decision path.

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::RunControl;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ConnectionKind;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::eventually_on;
use crate::session::SessionDirectory;
use crate::session::seams::RunOutcome;
use crate::session::testing::Rig;
use crate::session::tests::start_thread;
use crate::session::tests::turn;

/// `requestToolApproval`'s delegation step: a sub-agent's request of a delegated kind names who asks and the chat it shows in;
/// a question, a connector widening and a request whose surface is its own session carry neither.
#[test]
fn a_sub_agents_card_names_its_chain_and_its_chat() {
    let surface = ApprovalSurface { session_id: "lead".into(), chain: vec!["Lead".into(), "Worker".into()] };
    let delegated = |kind: &str, session: &str| {
        let mut card = json!({ "kind": kind, "sessionId": session });
        delegate_card(&mut card, &surface);
        card
    };
    assert_eq!(delegated("approval", "w1"), json!({ "kind": "approval", "sessionId": "w1", "chain": ["Lead", "Worker"], "surfaceSessionId": "lead" }));
    assert_eq!(delegated("", "w1")["surfaceSessionId"], "lead");
    for (kind, session) in [("question", "w1"), ("connector", "w1"), ("approval", "lead")] {
        assert_eq!(delegated(kind, session), json!({ "kind": kind, "sessionId": session }), "{kind} of {session}");
    }
    // Read off the ask before the card is built: a bare gate (no kind) is delegated, a question and a connector widening are not.
    let ask = |kind: ApprovalKind, tool: &str, payload: Value| ApprovalAsk {
        kind,
        call_id: None,
        tool: Some(tool.to_owned()),
        action_kind: None,
        reason: None,
        payload,
        remember: Vec::new(),
        expires_after: None,
    };
    assert!(is_delegated(&ask(ApprovalKind::Tool, "bash", json!({ "name": "bash", "args": { "command": "ls" } }))));
    assert!(!is_delegated(&ask(ApprovalKind::UserInput, "ask_user", json!({ "questions": [] }))));
    assert!(!is_delegated(&ask(ApprovalKind::Tool, "connect", json!({ "kind": "connector" }))));
}

/// The row a client is shown for `input`, its offered scopes only.
fn offered(input: Value) -> Value {
    normalize_tool_approval_request(input.as_object().expect("a request"), "1", 0)["remember"].clone()
}

/// The command a shell card is approved as reaches the row whole: newlines, quotes and spacing as it will run, longer than a
/// detail line, cut only at the card's own limit; a mail card's detail lines are trimmed and capped as before.
#[test]
fn a_shell_cards_command_reaches_the_row_whole() {
    use mixdog_core_api::domain::approval::ActionKind;
    use mixdog_tools::policy::OutboundCard;
    let command = format!("  gh pr merge 7 --body \"it's \\\"done\\\"\"\n<# {} #>\n\tgh pr comment 3 -b 'x'  \n", "y".repeat(300));
    let card = |command: &str| OutboundCard::build("shell", &json!({ "command": command }), ActionKind::Delete).to_json();
    let row =
        |outbound: Value| normalize_tool_approval_request(json!({ "kind": "outbound", "name": "shell", "outbound": outbound }).as_object().unwrap(), "1", 0);
    assert_eq!(row(card(&command))["outbound"]["details"], json!({ "command": command }));
    let long = "z".repeat(40_005);
    assert_eq!(row(card(&long))["outbound"]["details"]["command"], json!("z".repeat(40_000)));
    let mail = json!({ "category": "email", "target": "t", "account": "a", "payload": "", "editable": [], "details": { "to": format!(" a\n{} ", "b".repeat(250)), "note": "x" } });
    assert_eq!(row(mail)["outbound"]["details"], json!({ "to": format!("a\n{}", "b".repeat(198)) }));
}

#[test]
fn a_row_offers_only_what_its_writer_can_store_whatever_it_lists() {
    let every = json!(["once", "session", "agent", "always"]);
    let outbound = |category: &str| json!({ "category": category, "target": "t", "account": "a", "payload": "", "editable": [], "details": {} });
    for category in ["payment", "delete"] {
        let row = json!({ "kind": "outbound", "remember": every, "grantAction": "tool:mcp__shop__buy", "outbound": outbound(category) });
        assert_eq!(offered(row), json!(["once"]), "outbound {category}");
        let row = json!({ "kind": "approval", "remember": every, "grantAction": "tool:mcp__shop__buy", "actionKind": category });
        assert_eq!(offered(row), json!(["once"]), "hook ask {category}");
    }
    let unknown_category = json!({ "kind": "outbound", "remember": every, "outbound": outbound("unknown") });
    assert_eq!(offered(unknown_category), json!(["once"]), "an outbound row with no known category stores nothing");
    let email_category_only = json!({ "kind": "outbound", "remember": every, "outbound": outbound("email") });
    assert_eq!(offered(email_category_only), json!(["once", "session", "agent"]), "an outbound row covers its action category");
    let email = json!({ "kind": "outbound", "remember": every, "grantAction": "email", "outbound": outbound("email") });
    assert_eq!(offered(email.clone()), json!(["once", "session", "agent"]), "an outbound card never offers every agent");
    let outbound_hook = json!({ "kind": "outbound", "remember": every, "grantAction": "tool:mcp__gmail__send_email", "outbound": outbound("email") });
    assert_eq!(offered(outbound_hook), json!(["once", "session", "agent"]), "an outbound hook ask keeps outbound scopes for its tool key");
    let mut unattended = email;
    unattended["unattended"] = json!(true);
    assert_eq!(offered(unattended), json!(["once", "agent"]), "no conversation scope where nobody attends");
    let category_hook = json!({ "kind": "approval", "remember": every, "grantAction": "email", "actionKind": "email" });
    assert_eq!(offered(category_hook), json!(["once"]), "a hook ask never offers standing scopes for a category");
    let hook = json!({ "kind": "approval", "remember": every, "grantAction": "tool:shell" });
    assert_eq!(offered(hook), json!(["once", "session", "always"]));
    let lists_less = json!({ "kind": "approval", "remember": ["once"], "grantAction": "tool:shell" });
    assert_eq!(offered(lists_less), json!(["once", "session", "always"]), "the row's own list decides nothing");
    let connector = json!({ "kind": "approval", "connectorPolicy": true, "remember": every });
    assert_eq!(offered(connector), json!(["once", "agent"]));
    for kind in ["permission", "secret", "takeover", "connector"] {
        assert_eq!(offered(json!({ "kind": kind, "remember": every })), json!(["once"]), "{kind}");
    }
}

/// A member's turn waits on ask_user: its snapshot carries the approval as the room reads it, a
/// room answer to another id is refused, and the answer to the shown one resolves the turn's
/// wait through the session's decision path.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_reads_and_answers_the_members_approval() {
    let rig = Rig::new();
    let resolved: Arc<Mutex<Option<ApprovalResolution>>> = Arc::default();
    let seen = resolved.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let resolution = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::UserInput,
                    call_id: None,
                    tool: Some("ask_user".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "questions": [{ "question": "Which one?" }] }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            *seen.lock().unwrap() = Some(resolution);
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert_eq!(directory.member_approval(&handle.id), None, "nothing waits yet");
    turn(&handle, "ask me", "op-1").await;
    let shown = eventually_on!(&[&handle.cell.stepped], || directory.member_approval(&handle.id)).await;
    assert_eq!((shown["name"].as_str(), shown["kind"].as_str()), (Some("ask_user"), Some("question")));
    assert_eq!(shown["sessionId"], json!(handle.id.as_str()));
    let snapshot = directory.member_snapshot(&handle.id).await.expect("snapshot");
    assert_eq!(snapshot["toolApproval"], shown);

    let id = shown["id"].as_str().unwrap().to_owned();
    let answer = |approval: String| {
        let (directory, thread) = (&directory, &handle.id);
        async move {
            directory
                .answer_member_approval(
                    thread,
                    &approval,
                    ConnectionId(1),
                    "desktop".into(),
                    ConnectionKind::Desktop,
                    mixdog_protocol::Origin::Local,
                    json!({ "approved": true }),
                )
                .await
        }
    };
    assert!(!answer("999".into()).await.expect("refused"), "not the approval the member shows");
    assert!(answer(id.clone()).await.expect("answered"));
    let resolution = eventually_on!(&[&handle.cell.stepped], || resolved.lock().unwrap().clone()).await;
    assert!(matches!(resolution, ApprovalResolution::Decided { .. }), "{resolution:?}");
    eventually_on!(&[&handle.cell.stepped], || directory.member_approval(&handle.id).is_none().then_some(())).await;
}

/// Browser approvals carry their own `params.request` card, never attach a synthetic
/// tool-approval `params.card`, and never overwrite `tool_approval_result` when resolved.
#[tokio::test(start_paused = true)]
async fn a_browser_approval_publishes_no_tool_card() {
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: Some("run shell".into()),
                    payload: json!({ "name": "shell", "kind": "approval", "reason": "run shell", "args": { "command": "ls" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            let _ = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Browser,
                    call_id: None,
                    tool: Some("browser".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "action": "submit", "request": { "action": "submit", "url": "https://example.com" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "submit form", "op-1").await;

    let tool_req = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            mixdog_core_api::mock::ServerRequestEvent::Published(request) if request.method == ApprovalKind::Tool.method() => Some(request),
            _ => None,
        })
    })
    .await;
    handle
        .decide(mixdog_core_api::thread::Decision {
            request: tool_req.id.clone(),
            connection: ConnectionId(1),
            device: "desktop-1".into(),
            connection_kind: ConnectionKind::Desktop,
            origin: mixdog_protocol::Origin::Local,
            result: json!({ "approved": true }),
        })
        .expect("routed");
    let tool_card_id = card_id(tool_req.id.as_str());
    eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .state
            .approvals
            .as_ref()
            .and_then(|approvals| approvals.tool_approval_result.as_ref())
            .filter(|result| result.id == tool_card_id)
            .map(|_| ())
    })
    .await;

    let published = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            mixdog_core_api::mock::ServerRequestEvent::Published(request) if request.method == ApprovalKind::Browser.method() => Some(request),
            _ => None,
        })
    })
    .await;
    let frame: Value = serde_json::from_slice(&published.frame).expect("json frame");
    assert!(frame["params"].get("card").is_none(), "browser approval frame must not include a synthetic tool card: {frame}");

    handle
        .decide(mixdog_core_api::thread::Decision {
            request: published.id.clone(),
            connection: ConnectionId(1),
            device: "desktop-1".into(),
            connection_kind: ConnectionKind::Desktop,
            origin: mixdog_protocol::Origin::Local,
            result: json!({ "approved": false }),
        })
        .expect("routed");
    eventually_on!(&[&handle.cell.stepped], || {
        rig.sink
            .events()
            .into_iter()
            .any(|event| matches!(event, mixdog_core_api::mock::ServerRequestEvent::Resolved(id, _) if id == published.id))
            .then_some(())
    })
    .await;
    let result = handle.cell.view.load_full().state.approvals.clone().and_then(|approvals| approvals.tool_approval_result).expect("prior tool result survives");
    assert_eq!(result.id, tool_card_id, "browser resolution must not overwrite tool_approval_result");
    assert!(result.approved);
}

/// An untitled external ACP agent approval preserves its `agent`, `untitled`, `lastingOnly`, and
/// `ApprovalAsk::remember` scopes, leaves `reason` empty instead of `"approval requested by hook"`, and
/// omits `once` / bare notification-or-remote allows when `lastingOnly` is true.
#[test]
fn an_untitled_external_agent_approval_keeps_its_metadata_and_empty_reason() {
    let make = |lasting_only: bool, remember: Vec<mixdog_protocol::ApprovalRemember>| mixdog_core_api::domain::approval::ApprovalRequest {
        id: mixdog_core_api::domain::approval::ApprovalId(1),
        thread_id: mixdog_protocol::ThreadId::from("t1"),
        surface_thread_id: mixdog_protocol::ThreadId::from("t1"),
        chain: Vec::new(),
        ask: ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: None,
            tool: Some("antigravity_execute".into()),
            action_kind: None,
            reason: None,
            payload: json!({
                "name": "antigravity_execute",
                "kind": "approval",
                "args": { "command": "npm test" },
                "reason": null,
                "agent": { "id": "antigravity", "label": "Antigravity" },
                "untitled": true,
                "lastingOnly": lasting_only,
            }),
            remember,
            expires_after: None,
        },
        requested_at: std::time::UNIX_EPOCH,
        expires_at: None,
        order: 1,
    };

    let regular = make(false, vec![mixdog_protocol::ApprovalRemember::Session, mixdog_protocol::ApprovalRemember::Always]);
    let card = tool_approval(&regular);
    assert_eq!(card["reason"], json!(""));
    assert_eq!(card["agent"], json!({ "id": "antigravity", "label": "Antigravity" }));
    assert_eq!(card["untitled"], json!(true));
    assert_eq!(card.get("lastingOnly"), None);
    assert_eq!(card["remember"], json!(["once", "session", "always"]));
    assert!(crate::session::approval_notification::allow_once_decision(&card).is_some());

    let lasting = make(true, vec![mixdog_protocol::ApprovalRemember::Always]);
    let lasting_card = tool_approval(&lasting);
    assert_eq!(lasting_card["lastingOnly"], json!(true));
    assert_eq!(lasting_card["remember"], json!(["always"]));
    assert_eq!(crate::session::approval_notification::allow_once_decision(&lasting_card), None);
    let rid = mixdog_core_api::ids::ServerRequestId("1".into());
    assert!(crate::session::approval_notification::refuses_remote_allow(mixdog_protocol::Origin::Relay, Some(&lasting), &rid, &json!({ "approved": true })));
    assert!(!crate::session::approval_notification::refuses_remote_allow(
        mixdog_protocol::Origin::Relay,
        Some(&lasting),
        &rid,
        &json!({ "approved": true, "remember": "always" }),
    ));
}

#[test]
fn browser_secret_and_takeover_cards_forward_safe_page_metadata_and_snapshot() {
    let favicon = "data:image/png;base64,iVBORw0KGgo=";
    let snapshot = json!({
        "dataUrl": "data:image/jpeg;base64,/9j/4AAQ",
        "width": 640,
        "height": 360,
        "targetBox": { "x": 100, "y": 80, "width": 200, "height": 40 }
    });

    let secret = normalize_tool_approval_request(
        json!({
            "kind": "secret",
            "secret": {
                "requestId": "req_1",
                "surface": "browser",
                "target": "shop",
                "field": "password",
                "origin": "https://auth.example.com/login",
                "form": "login",
                "pageTitle": "  Sign in  ",
                "favicon": favicon,
                "snapshot": snapshot
            }
        })
        .as_object()
        .unwrap(),
        "1",
        0,
    );
    assert_eq!(secret["secret"]["pageTitle"], json!("Sign in"));
    assert_eq!(secret["secret"]["favicon"], json!(favicon));
    assert_eq!(secret["secret"]["snapshot"], snapshot);

    let takeover = normalize_tool_approval_request(
        json!({
            "kind": "takeover",
            "takeover": {
                "surface": "browser",
                "instructions": "Complete check",
                "url": "https://shop.example.com/verify",
                "pageTitle": "Verify",
                "favicon": favicon,
                "snapshot": snapshot
            }
        })
        .as_object()
        .unwrap(),
        "2",
        0,
    );
    assert_eq!(takeover["takeover"]["url"], json!("https://shop.example.com/verify"));
    assert_eq!(takeover["takeover"]["pageTitle"], json!("Verify"));
    assert_eq!(takeover["takeover"]["favicon"], json!(favicon));
    assert_eq!(takeover["takeover"]["snapshot"], snapshot);

    // Unsafe URLs and computer-surface page card fields are dropped.
    let unsafe_takeover = normalize_tool_approval_request(
        json!({
            "kind": "takeover",
            "takeover": {
                "surface": "browser",
                "instructions": "Check",
                "url": "javascript:alert(1)",
                "favicon": "https://evil.test/x.png",
                "snapshot": { "dataUrl": "https://evil.test/s.jpg", "width": 640, "height": 360 }
            }
        })
        .as_object()
        .unwrap(),
        "3",
        0,
    );
    assert!(unsafe_takeover["takeover"].get("url").is_none());
    assert!(unsafe_takeover["takeover"].get("favicon").is_none());
    assert!(unsafe_takeover["takeover"].get("snapshot").is_none());

    let computer_secret = normalize_tool_approval_request(
        json!({
            "kind": "secret",
            "secret": {
                "requestId": "req_2",
                "surface": "computer",
                "target": "app",
                "field": "pin",
                "pageTitle": "Ignored",
                "favicon": favicon,
                "snapshot": snapshot
            }
        })
        .as_object()
        .unwrap(),
        "4",
        0,
    );
    assert!(computer_secret["secret"].get("pageTitle").is_none());
    assert!(computer_secret["secret"].get("favicon").is_none());
    assert!(computer_secret["secret"].get("snapshot").is_none());
}

#[test]
fn a_browser_sign_in_card_names_its_page_and_a_takeover_that_follows_one_says_it_is_opened() {
    let shown = |input: Value| normalize_tool_approval_request(input.as_object().unwrap(), "1", 0);
    let secret = |surface: &str, url: &str| shown(json!({ "kind": "secret", "secret": { "surface": surface, "form": "login", "tab": "p3", "url": url } }));
    let browser = secret("browser", "https://a.com/in?next=1");
    assert_eq!((&browser["secret"]["tab"], &browser["secret"]["url"]), (&json!("p3"), &json!("https://a.com/in?next=1")));
    assert!(secret("browser", "https://u:p@a.com/")["secret"].get("url").is_none(), "an address with credentials never reaches a card");
    let computer = secret("computer", "https://a.com/in");
    assert!(computer["secret"].get("tab").is_none() && computer["secret"].get("url").is_none());

    let takeover = |purpose: &str| {
        shown(json!({ "kind": "takeover", "takeover": {
            "surface": "browser", "purpose": purpose, "url": "https://a.com/in", "opened": true, "suppressNotify": true } }))
    };
    let sign_in = takeover("login");
    assert_eq!((&sign_in["takeover"]["opened"], &sign_in["takeover"]["suppressNotify"]), (&json!(true), &json!(true)));
    let other = takeover("");
    assert!(other["takeover"].get("opened").is_none() && other["takeover"].get("suppressNotify").is_none());
}

fn handoff_ask(payload: Value) -> ApprovalAsk {
    ApprovalAsk {
        kind: ApprovalKind::Tool,
        call_id: Some("c1".into()),
        tool: Some("handoff_user".into()),
        action_kind: None,
        reason: None,
        payload,
        remember: Vec::new(),
        expires_after: None,
    }
}

fn sign_in_secret() -> ApprovalAsk {
    handoff_ask(json!({ "kind": "secret", "secret": { "surface": "browser", "form": "login", "origin": "https://a.com", "url": "https://a.com/in" } }))
}

/// A paired device takes the page over, finishes and cancels; the answers are refused nowhere on the way.
#[test]
fn a_paired_device_may_take_a_sign_in_over_finish_it_and_cancel_it() {
    let thread = mixdog_protocol::ThreadId::from("t1");
    let rid = mixdog_core_api::ids::ServerRequestId("1".into());
    let refused = |ask: ApprovalAsk, answer: Value| {
        let lineage = mixdog_core_base::approvals::Lineage::top_level(&thread);
        let request = mixdog_core_base::approvals::ApprovalBook::request(mixdog_core_api::domain::approval::ApprovalId(1), &thread, &lineage, ask, 0);
        crate::session::approval_notification::refuses_remote_allow(mixdog_protocol::Origin::Relay, Some(&request), &rid, &answer)
    };
    let takeover = || handoff_ask(json!({ "kind": "takeover", "takeover": { "surface": "browser", "purpose": "login", "url": "https://a.com/in" } }));
    assert!(!refused(sign_in_secret(), json!({ "approved": false, "response": "skip", "reason": "self" })));
    assert!(!refused(takeover(), json!({ "approved": true, "response": "done" })));
    assert!(!refused(takeover(), json!({ "approved": false })));
}

/// Counts the approvals; the second one's id waits for `go`.
#[derive(Default)]
struct SecondIdHeld {
    given: std::sync::atomic::AtomicU64,
    arrived: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl mixdog_core_base::approvals::ApprovalIds for SecondIdHeld {
    async fn next(&self) -> Result<mixdog_core_api::domain::approval::ApprovalId, mixdog_core_api::CoreError> {
        let id = self.given.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        if id == 2 {
            self.arrived.notify_one();
            self.go.notified().await;
        }
        Ok(mixdog_core_api::domain::approval::ApprovalId(id))
    }
}

/// A stop that comes with the "I'll do it" answer, or while the takeover card's id is allocated, leaves the browser free and
/// shows no takeover card, though the run has not ended yet.
#[tokio::test(start_paused = true)]
async fn a_stop_beside_the_take_over_answer_holds_nothing_and_shows_no_takeover() {
    for stop_with_the_answer in [true, false] {
        let rig = Rig::new();
        let end = Arc::new(tokio::sync::Notify::new());
        let ends = end.clone();
        rig.set_script(Arc::new(move |run| {
            let ends = ends.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let _ = run.port.request(sign_in_secret()).await;
                let takeover = json!({ "surface": "browser", "purpose": "login", "url": "https://a.com/in" });
                let _ = run.port.request(handoff_ask(json!({ "kind": "takeover", "takeover": takeover }))).await;
                ends.notified().await;
                RunOutcome::Interrupted
            })
        }));
        let ids = Arc::new(SecondIdHeld::default());
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.approval_ids = ids.clone();
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        turn(&handle, "sign in", "op-1").await;
        let secret = eventually_on!(&[&handle.cell.stepped], || {
            rig.sink.events().into_iter().find_map(|event| match event {
                mixdog_core_api::mock::ServerRequestEvent::Published(request) => Some(request.id),
                _ => None,
            })
        })
        .await;
        handle.decide(take_over(&secret)).expect("routed");
        if !stop_with_the_answer {
            ids.arrived.notified().await;
            assert!(handle.cell.takeover.load().held);
        }
        assert!(directory.abort_session_turn(&handle.id, "stop"));
        ids.go.notify_one();
        eventually_on!(&[&handle.cell.stepped], || {
            rig.sink.events().into_iter().any(|event| matches!(event, mixdog_core_api::mock::ServerRequestEvent::Resolved(id, _) if id == secret)).then_some(())
        })
        .await;
        // The paused clock moves only once nothing is left to run.
        mixdog_rt::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(handle.cell.run.load().is_some(), "the run has not ended");
        assert!(!handle.cell.takeover.load().held, "with the answer: {stop_with_the_answer}");
        assert_eq!(directory.member_approval(&handle.id), None);
        let shown = rig.sink.events().into_iter().filter(|event| matches!(event, mixdog_core_api::mock::ServerRequestEvent::Published(_))).count();
        assert_eq!(shown, 1, "only the secret card was shown");
        end.notify_one();
        eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_none().then_some(())).await;
        assert!(!handle.cell.takeover.load().held);
    }
}

fn take_over(request: &mixdog_core_api::ids::ServerRequestId) -> mixdog_core_api::thread::Decision {
    mixdog_core_api::thread::Decision {
        request: request.clone(),
        connection: ConnectionId(1),
        device: "desktop-1".into(),
        connection_kind: ConnectionKind::Desktop,
        origin: mixdog_protocol::Origin::Local,
        result: json!({ "approved": false, "response": "skip", "reason": "self" }),
    }
}

/// The ids of the cards shown, and of the requests resolved, in order.
fn cards(rig: &Rig) -> (Vec<mixdog_core_api::ids::ServerRequestId>, Vec<mixdog_core_api::ids::ServerRequestId>) {
    let (mut shown, mut resolved) = (Vec::new(), Vec::new());
    for event in rig.sink.events() {
        match event {
            mixdog_core_api::mock::ServerRequestEvent::Published(request) => shown.push(request.id),
            mixdog_core_api::mock::ServerRequestEvent::Resolved(id, _) => resolved.push(id),
            _ => {}
        }
    }
    (shown, resolved)
}

/// A stop while the takeover card is being saved: the card is never shown, and the browser is free though the run goes on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stop_while_the_takeover_card_is_saved_shows_no_card_and_frees_the_browser() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::ApprovalPhase;
    use mixdog_store::schema::record::Record;
    let rig = Rig::new();
    let end = Arc::new(tokio::sync::Notify::new());
    let ends = end.clone();
    rig.set_script(Arc::new(move |run| {
        let ends = ends.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = run.port.request(sign_in_secret()).await;
            let takeover = json!({ "surface": "browser", "purpose": "login", "url": "https://a.com/in" });
            let _ = run.port.request(handoff_ask(json!({ "kind": "takeover", "takeover": takeover }))).await;
            ends.notified().await;
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "sign in", "op-1").await;
    let secret = eventually_on!(&[&handle.cell.stepped], || cards(&rig).0.first().cloned()).await;
    let (saving, save) = rig.store.hold_record(|record| {
        matches!(record, Record::Approval(card) if card.phase == ApprovalPhase::Requested
            && matches!(&card.body, Some(Slot::Inline(body)) if body["params"]["kind"] == "takeover"))
    });
    handle.decide(take_over(&secret)).expect("routed");
    crate::session::testing::awaiting(|| "the takeover card's save".to_owned(), saving.notified()).await;
    assert!(directory.abort_session_turn(&handle.id, "stop"));
    save.send(()).expect("the save waits");
    eventually_on!(&[&handle.cell.stepped], || (cards(&rig).1.len() == 2 && !handle.cell.takeover.load().held).then_some(())).await;
    assert!(handle.cell.run.load().is_some(), "the run has not ended");
    assert_eq!(cards(&rig).0, [secret], "only the secret card was shown");
    assert_eq!(directory.member_approval(&handle.id), None);
    end.notify_one();
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_none().then_some(())).await;
}

/// The end of a stopped run clears its hand-over, though the call it let go of has not ended and no abort reached the actor (a full
/// control lane drops it). A run that ends unstopped leaves the hold to that call, whose own end clears it.
#[tokio::test(start_paused = true)]
async fn the_end_of_a_stopped_run_clears_the_hand_over_of_a_call_it_let_go_of() {
    for stopped in [true, false] {
        let rig = Rig::new();
        let (end, call_ends) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let (ends, call_may_end) = (end.clone(), call_ends.clone());
        rig.set_script(Arc::new(move |run| {
            let (ends, call_may_end) = (ends.clone(), call_may_end.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let port = run.port.clone();
                port.let_go("c1").await;
                drop(tokio::spawn(async move {
                    let _ = port.request(sign_in_secret()).await;
                    call_may_end.notified().await;
                    port.released("c1").await;
                }));
                ends.notified().await;
                if stopped { RunOutcome::Interrupted } else { RunOutcome::Completed(Default::default()) }
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "sign in", "op-1").await;
        let secret = eventually_on!(&[&handle.cell.stepped], || cards(&rig).0.first().cloned()).await;
        handle.decide(take_over(&secret)).expect("routed");
        eventually_on!(&[&handle.cell.stepped], || handle.cell.takeover.load().held.then_some(())).await;
        if stopped {
            let run = handle.cell.run.load_full().expect("the run").turn.clone();
            let abort = mixdog_agent::cancel::Abort::abort_session_turn(handle.id.as_str(), "stop");
            assert!(handle.cell.abort_first(&run, &abort).expect("the running turn"));
        }
        end.notify_one();
        eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_none().then_some(())).await;
        mixdog_rt::time::sleep(std::time::Duration::from_secs(1)).await;
        assert_eq!(handle.cell.takeover.load().held, !stopped, "stopped: {stopped}");
        call_ends.notify_one();
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.takeover.load().held).then_some(())).await;
    }
}

/// From the "I'll do it" answer on, the session's browser is held: by the answered secret until the call's takeover card is open,
/// then by that card. A stop, in between or on the card, frees it at once and leaves no card.
#[tokio::test(start_paused = true)]
async fn taking_a_secrets_page_over_holds_the_browser_without_a_gap_and_a_stop_frees_it() {
    for stop_in_between in [false, true] {
        let rig = Rig::new();
        let go_on = Arc::new(tokio::sync::Notify::new());
        let next = go_on.clone();
        rig.set_script(Arc::new(move |run| {
            let next = next.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let answered = run.port.request(sign_in_secret()).await;
                assert!(matches!(&answered, ApprovalResolution::Decided { decision, .. } if decision.reason.as_deref() == Some("self")), "{answered:?}");
                next.notified().await;
                if !stop_in_between {
                    let takeover = json!({ "surface": "browser", "purpose": "login", "url": "https://a.com/in" });
                    let _ = run.port.request(handoff_ask(json!({ "kind": "takeover", "takeover": takeover }))).await;
                }
                RunOutcome::Interrupted
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "sign in", "op-1").await;
        let shown = eventually_on!(&[&handle.cell.stepped], || directory.member_approval(&handle.id)).await;
        assert!(!handle.cell.takeover.load().held, "a secret card alone holds nothing");
        let answer = json!({ "approved": false, "response": "skip", "reason": "self" });
        let id = shown["id"].as_str().unwrap();
        let taken = directory
            .answer_member_approval(&handle.id, id, ConnectionId(1), "phone".into(), ConnectionKind::Phone, mixdog_protocol::Origin::Relay, answer)
            .await;
        assert!(taken.expect("answered"));
        eventually_on!(&[&handle.cell.stepped], || handle.cell.takeover.load().held.then_some(())).await;
        let hold = (**handle.cell.takeover.load()).clone();
        assert_eq!((hold.step.as_deref(), hold.id, hold.screen), (Some("sign-in on a.com"), None, None));

        if !stop_in_between {
            go_on.notify_one();
            let card = eventually_on!(&[&handle.cell.stepped], || {
                assert!(handle.cell.takeover.load().held, "the browser was free between the two cards");
                directory.member_approval(&handle.id).filter(|card| card["kind"] == "takeover")
            })
            .await;
            let hold = (**handle.cell.takeover.load()).clone();
            assert_eq!(hold.id, Some(card_id(card["id"].as_str().unwrap())));
        }
        assert!(directory.abort_session_turn(&handle.id, "stop"));
        eventually_on!(&[&handle.cell.stepped], || (!handle.cell.takeover.load().held).then_some(())).await;
        assert_eq!(directory.member_approval(&handle.id), None);
        go_on.notify_one();
        eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_none().then_some(())).await;
    }
}
