//! The agent's own calls: their cards, approvals, the spinner and late results.

use super::*;

#[tokio::test]
async fn a_call_of_the_agents_own_whose_title_names_a_mixdog_tool_is_asked_on_a_card() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "titled", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    // The call is the agent's own command, whatever its title says: the session's permissions judge it as a command,
    // what they ask about is asked on the call's own card, and its row is the agent's call.
    let asks = surface.0.asks.lock().unwrap().clone();
    let args = json!({ "CommandLine": "ls mcp_mixdog_read", "title": "ls mcp_mixdog_read" });
    assert_eq!(asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"])).collect::<Vec<_>>(), [(Some("antigravity_execute"), &args)]);
    assert_eq!(*tools.seen.lock().unwrap(), ["judge shell"]);
    assert_eq!(surface.rows()[0]["toolCalls"][0]["name"], "shell");
    assert!(tools.ran.lock().unwrap().is_empty(), "no tool of the session ran");

    // The agent's question about a call of a tool the session's server lists, told by the call's own name, is answered
    // for that one call without the user: the tool's own pipeline asks what it must.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
    // One that names a tool the server does not list is the user's to answer: with nobody to ask, it is refused.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool nothing", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn the_agents_lasting_option_is_sent_only_for_the_users_own_lasting_approval() {
    let (world, tools) = handing(&[]);
    // The user allowed once, or for the session: the agent's option for one call.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true, "remember": "always" })));
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:always");
    world.agents.release(&thread());

    // The agent offers no option for one call: the user is asked, and told the approval lasts. Nothing of the agent's
    // own is answered for longer on the user's behalf.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "lasting", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:always");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.len(), 1);
    assert_eq!((&asks[0].payload["lastingOnly"], &asks[0].remember), (&json!(true), &vec![mixdog_protocol::ApprovalRemember::Always]));
    // A Mixdog tool is judged by its own pipeline at every call: the agent is told yes for good, and nobody is asked.
    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "lasting read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:always");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "lasting", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:no", "a session with no approval surface refuses, never with the lasting option");
}

#[tokio::test]
async fn an_agent_that_never_connects_to_the_sessions_tool_server_is_told_of_once() {
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let surface = Surface::default();
    world.ask(&surface, "whoami", Turns::default()).await;
    assert_eq!(
        surface.notices(),
        ["Antigravity did not take Mixdog's tools: it never connected to the session's tool server, and works with its own tools only."]
    );
    let next = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    within("the next turn", world.serve(&next, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(next.notices().is_empty());

    // An agent that connected is told nothing, whether it connected while it opened the session or after that.
    let either: [&[(&str, &str)]; 2] = [&[], &[("FAKE_AGENT_LATE_MCP", "1")]];
    for settings in either {
        let (world, _tools) = handing(settings);
        let surface = Surface::default();
        world.ask(&surface, "whoami", Turns::default()).await;
        assert!(surface.notices().is_empty(), "{settings:?}: {:?}", surface.notices());
    }
}

#[tokio::test]
async fn unconnected_tools_notice_follows_unmarked_reply_with_and_without_defer_final() {
    // 1. With defer_final (outer loop): reply flushes unmarked BEFORE the unconnected notice, leaving the slot empty.
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let surface = Surface::default();
    let defer_slot = Arc::new(Mutex::new(None));
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: thread(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".to_owned()),
        input: json!({ "role": "user", "content": "whoami" }),
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let context = TurnContext { defer_final: Some(defer_slot.clone()), ..world.context(CancellationToken::new()) };
    let end = within("deferred unconnected turn", mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(surface.clone()), context)).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(defer_slot.lock().unwrap().is_none(), "unconnected turn must flush its deferred reply before emitting the notice");
    let events = surface.events();
    let reply_pos = events.iter().position(|e| matches!(e, Event::Commit(item) if item.role.as_deref() == Some("assistant"))).expect("assistant reply commit");
    let notice_pos =
        events.iter().position(|e| matches!(e, Event::Notice(text) if text.contains("did not take Mixdog's tools"))).expect("unconnected tools notice");
    assert!(reply_pos < notice_pos, "unconnected notice must follow the assistant reply: {events:?}");
    assert!(surface.0.final_commits.lock().unwrap().is_empty(), "reply followed by unconnected notice must not be marked turnFinal");

    // 2. Without defer_final (direct serve): first turn commits unmarked BEFORE notice; next turn (no notice) marks turnFinal.
    let (world, _tools) = handing(&[("FAKE_AGENT_NO_MCP", "1")]);
    let first = Surface::default();
    world.ask(&first, "whoami", Turns::default()).await;
    let first_events = first.events();
    let first_reply =
        first_events.iter().position(|e| matches!(e, Event::Commit(item) if item.role.as_deref() == Some("assistant"))).expect("first assistant reply");
    let first_notice =
        first_events.iter().position(|e| matches!(e, Event::Notice(text) if text.contains("did not take Mixdog's tools"))).expect("first unconnected notice");
    assert!(first_reply < first_notice, "direct serve unconnected notice must follow the assistant reply: {first_events:?}");
    assert!(first.0.final_commits.lock().unwrap().is_empty(), "direct serve reply followed by notice must not be marked turnFinal");

    let second = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    within("second turn", world.serve(&second, input, Some("sess-1"), "default", CancellationToken::new())).await;
    assert!(second.notices().is_empty());
    assert_eq!(second.0.final_commits.lock().unwrap().len(), 1, "turn with no trailing notice marks its reply turnFinal");
}

#[tokio::test]
async fn what_the_agent_queued_for_a_turn_that_did_not_start_is_answered_and_none_carries_over() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The wake's turn failed at its start: the permission request the agent queued for it is answered there.
    world.agents.unrun(&thread(), "the turn's settings could not be reconciled").await;
    // The agent, answered, goes on with the reply it began; the client has read all of it before the next prompt.
    world.logs("leftover read").await;
    // The next prompt's turn has neither the request, nor the call it was about, nor what the agent said after it.
    let surface = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &surface, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert!(cards(&surface).is_empty(), "{:?}", surface.rows());
}

#[tokio::test]
async fn a_turn_whose_start_fails_after_the_agents_session_is_open_answers_what_the_agent_queued() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "selfask", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The next prompt's turn finds the agent's session and fails where the route's model is chosen.
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within("the failed start", world.serve(&surface, input, Some("sess-1"), "refused", CancellationToken::new())).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message.contains("Unknown model ID: refused")), "{end:?}");
    assert_eq!(world.logged("session/prompt"), 1, "the turn never reached the agent");
    // The agent goes on only once its permission request is answered: it was, by the start that failed.
    world.logs("leftover read").await;
    let next = Surface::default();
    let end = within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1"), "{end:?}");
    assert!(next.0.asks.lock().unwrap().is_empty() && cards(&next).is_empty(), "{:?}", next.rows());
}

/// The spinner reads an agent's turn as it reads a turn of the loop: running a tool while a call runs, waiting for
/// approval only while an approval is open, back with the agent once the calls are over, and streaming while it writes.
#[tokio::test]
async fn the_spinner_follows_an_agents_turn_through_its_calls_its_approval_and_its_text() {
    let (world, tools) = handing(&[]);
    let marks = |surface: &Surface| -> Vec<CallMark> {
        let marks = surface.events().into_iter().filter_map(|event| match event {
            Event::Mark(mark) => Some(mark),
            _ => None,
        });
        marks.collect()
    };
    // A call of the agent's own that asks the user, then the agent's text.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = within("the turn", world.prompt(&thread(), &surface, "permission", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "option:once");
    assert_eq!(marks(&surface), [CallMark::ToolCall, CallMark::ToolApproval, CallMark::ToolCall, CallMark::ToolPhaseCompleted, CallMark::Streaming]);
    // A call of a Mixdog tool, which asks nothing, then the agent's text.
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, "tool read {}").await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert_eq!(marks(&surface), [CallMark::ToolCall, CallMark::ToolPhaseCompleted, CallMark::Streaming]);
}

#[tokio::test]
async fn a_stop_between_the_two_rows_of_a_late_result_still_leaves_the_call_its_result() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    // The wake's turn shows the background call's result: its own surface refuses the result's row and the turn is
    // stopped in that moment.
    let reply = Surface::default();
    let cancel = CancellationToken::new();
    *reply.0.stops_at_result.lock().unwrap() = Some(cancel.clone());
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    within("the reply's turn", world.serve(&reply, wake, Some("sess-1"), "default", cancel)).await;
    let rows = reply.rows();
    let call = rows[0]["toolCalls"][0]["id"].clone();
    assert!(call.is_string() && rows.iter().any(|row| row["role"] == "tool" && row["toolCallId"] == call), "the stored call has no result: {rows:?}");
}
