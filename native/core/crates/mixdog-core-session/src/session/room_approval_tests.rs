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
    assert_eq!(row(card(&command))["outbound"]["details"], json!({ "command": command, "effect": "unverified" }));
    let long = "z".repeat(40_005);
    assert_eq!(row(card(&long))["outbound"]["details"]["command"], json!("z".repeat(40_000)));
    let mail = json!({ "category": "email", "target": "t", "account": "a", "payload": "", "editable": [], "details": { "to": format!(" a\n{} ", "b".repeat(250)), "bcc": "c@d.e", "note": "x" } });
    assert_eq!(row(mail)["outbound"]["details"], json!({ "to": format!("a\n{}", "b".repeat(198)), "bcc": "c@d.e" }));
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
    for category in ["comment", "publish", "merge", "remote_write"] {
        let mut card = outbound(category);
        card["details"] = json!({ "command": "gh api x", "effect": "unverified" });
        let row = json!({ "kind": "outbound", "remember": every, "outbound": card });
        assert_eq!(offered(row.clone()), json!(["once"]), "{category} read from a command");
        let shown = normalize_tool_approval_request(row.as_object().unwrap(), "1", 0);
        assert_eq!((shown.get("grantAction"), &shown["outbound"]["category"]), (None, &json!(category)));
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

fn sign_in_takeover() -> ApprovalAsk {
    handoff_ask(json!({ "kind": "takeover", "takeover": { "surface": "browser", "purpose": "login", "url": "https://a.com/in" } }))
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
    assert!(!refused(sign_in_secret(), json!({ "approved": false, "response": "skip", "reason": "self" })));
    assert!(!refused(sign_in_takeover(), json!({ "approved": true, "response": "done" })));
    assert!(!refused(sign_in_takeover(), json!({ "approved": false })));
}

/// The card names the value a takeover ends in; the call that hears the answer finds the session's browser free and the card
/// already told closed, so it may fill the value at once. The person's own words reach it whole.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_takeover_answered_from_the_phone_is_over_everywhere_before_its_call_goes_on() {
    for answer in [json!({ "approved": true, "response": "done" }), json!({ "approved": false, "response": "instead", "reply": "keep the price" })] {
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let heard: Arc<Mutex<Option<(ApprovalResolution, bool, usize)>>> = Arc::default();
        let (seen, sessions, sink) = (heard.clone(), directory.clone(), rig.sink.clone());
        rig.set_script(Arc::new(move |run| {
            let (seen, sessions, sink) = (seen.clone(), sessions.clone(), sink.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let mut ask = sign_in_takeover();
                ask.payload["takeover"]["value"] =
                    json!({ "requestId": "secret_step-0123456789ab", "name": "token", "destination": "https://a.com/x", "secret": "x" });
                ask.payload["takeover"]["signedOut"] = json!(true);
                let resolution = run.port.request(ask).await;
                let held = sessions.loaded_ids().iter().any(|id| sessions.handle(id).is_some_and(|handle| handle.cell.takeover.load().held));
                let closed = sink.events().iter().filter(|event| matches!(event, mixdog_core_api::mock::ServerRequestEvent::Resolved(..))).count();
                *seen.lock().unwrap() = Some((resolution, held, closed));
                RunOutcome::Interrupted
            })
        }));
        let handle = start_thread(&directory).await;
        turn(&handle, "make a token", "op-1").await;
        let shown = eventually_on!(&[&handle.cell.stepped], || directory.member_approval(&handle.id)).await;
        assert_eq!(shown["takeover"]["value"], json!({ "requestId": "secret_step-0123456789ab", "name": "token", "destination": "https://a.com/x" }));
        assert_eq!(shown["takeover"]["signedOut"], json!(true));
        let id = shown["id"].as_str().unwrap();
        let relay = mixdog_protocol::Origin::Relay;
        let taken = directory.answer_member_approval(&handle.id, id, ConnectionId(1), "phone".into(), ConnectionKind::Phone, relay, answer.clone()).await;
        assert!(taken.expect("answered"));
        let (resolution, held, closed) = eventually_on!(&[&handle.cell.stepped], || heard.lock().unwrap().clone()).await;
        let ApprovalResolution::Decided { decision, .. } = resolution else { panic!("decided") };
        assert_eq!(decision.reply.as_deref(), answer["reply"].as_str());
        assert_eq!((held, closed), (false, 1), "{answer}");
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
                    let _ = run.port.request(sign_in_takeover()).await;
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
