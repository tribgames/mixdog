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

/// Regression: the row took its scopes from the list it carried and judged the category only without a tool key, so a
/// payment carrying a tool key kept what it listed and an outbound row with no tool kept scopes nothing could store.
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

/// Regression: browser approvals carry their own `params.request` card, never attach a synthetic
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

/// Regression: an untitled external ACP agent approval preserves its `agent`, `untitled`, `lastingOnly`, and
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
