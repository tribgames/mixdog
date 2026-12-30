//! Mixdog tools handed to the agent through the session's server, and calls that go on as tasks.

use super::*;
use mixdog_protocol::short_note::short_id;

#[tokio::test]
async fn the_agent_is_handed_the_sessions_tools_and_its_call_runs_in_the_session_as_that_tools_call() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    // The agent's listing is what the session's side lists, in its order, and no tool besides.
    let sent: Vec<String> = tools.definitions(&thread()).await.expect("the session's tools").into_iter().map(|tool| tool.name).collect();
    assert_eq!(completed_text(&end), format!("tools={}", sent.join(",")));
    // Nothing the agent has its own tool for is withheld: the agent reads Office files, lists and searches through Mixdog's.
    assert!(sent.iter().any(|name| name == "read"), "{sent:?}");
    assert!(!sent.iter().any(|name| name == DEFERRED_TOOL) && sent.ends_with(&["load_tool".to_owned(), "call_tool".to_owned()]), "{sent:?}");

    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool read {"path":"a.txt"}"#).await;
    let result = r#"read ran with {"path":"a.txt"}"#;
    assert_eq!(end, TurnEnd::Completed { text: format!("result:{result}"), stop_reason: Some("end_turn".into()), tool_calls: 1 });
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "read".to_owned(), json!({ "path": "a.txt" }))]);
    // The loop's own execution ran it: judged by the gate once and reported to the hooks once.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "report read"]);
    // One card, Mixdog's own tool's: the agent's report of the same call is no second one.
    let rows = surface.rows();
    assert_eq!(rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["assistant", "tool", "assistant"], "{rows:?}");
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("read"), &json!({ "path": "a.txt" })));
    assert_eq!((&rows[1]["toolCallId"], &rows[1]["content"]), (&call["id"], &json!(result)));

    // The agent's system prompt ends with the word to prefer the session's tools.
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).contains(&format!("append=RULES\n\n{}", mixdog_acp::mcp::preference())), "{end:?}");
}

#[tokio::test]
async fn a_deferred_tool_is_not_listed_and_runs_through_call_tool_as_a_direct_call_runs() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    assert!(!completed_text(&end).contains(DEFERRED_TOOL), "{end:?}");

    let surface = Surface::default();
    let bridged = json!({ "name": DEFERRED_TOOL, "arguments": { "url": "x" } });
    let end = tools.prompt(&world, &surface, &format!("tool call_tool {bridged}")).await;
    // The tool ran once, with the arguments it was passed, and answered what a call of it answers.
    assert_eq!(completed_text(&end), r#"result:browser ran with {"url":"x"}"#);
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), DEFERRED_TOOL.to_owned(), json!({ "url": "x" }))]);
    // The loop projected the call onto its target: the gate judged the target once and the hooks heard of it once, and
    // neither heard of `call_tool`.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge browser", "report browser"]);
    // The session shows the call the agent made: the bridge tool's, as a Mixdog bridge session shows it.
    let rows = surface.rows();
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("call_tool"), &bridged), "{rows:?}");
    assert_eq!(rows[1]["content"], r#"browser ran with {"url":"x"}"#);

    // A directly defined tool called with the same arguments answers in the same form: the bridge added nothing to the outcome.
    let direct = tools.prompt(&world, &Surface::default(), r#"tool read {"url":"x"}"#).await;
    assert_eq!(completed_text(&direct), r#"result:read ran with {"url":"x"}"#);

    // The server lists no deferred tool, and a call of one by its own name is refused: the bridge is the way to it.
    let end = tools.prompt(&world, &Surface::default(), r#"tool browser {"url":"y"}"#).await;
    assert_eq!(completed_text(&end), "error:browser is not a tool of this session.");
    assert_eq!(tools.ran.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_stop_that_lands_while_a_calls_result_is_stored_still_leaves_the_call_its_result() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    // The turn's own surface refuses the result's row and the turn is stopped in that moment.
    *surface.0.stops_at_result.lock().unwrap() = Some(cancel.clone());
    let end = within("the turn", world.prompt_with(&thread(), &surface, "tool read {}", None, cancel, Some(tools.calls(&surface)))).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let rows = surface.rows();
    let call = rows[0]["toolCalls"][0]["id"].clone();
    assert!(call.is_string() && rows.iter().any(|row| row["role"] == "tool" && row["toolCallId"] == call), "the stored call has no result: {rows:?}");
}

#[tokio::test]
async fn a_handed_tools_approval_is_asked_on_the_sessions_card_and_a_refusal_reaches_the_agent() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().extend([decided(json!({ "approved": false })), decided(json!({ "approved": true }))]);
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert!(completed_text(&end).starts_with("error:"), "{end:?}");
    assert!(tools.ran.lock().unwrap().is_empty());
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert_eq!(completed_text(&end), r#"result:shell ran with {"command":"ls"}"#);
    // The loop's approval wait asked on the session's card, for the call the card is of.
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.iter().map(|ask| ask.tool.as_deref()).collect::<Vec<_>>(), [Some("shell"), Some("shell")]);
    let rows = surface.rows();
    assert_eq!(asks[0].call_id.as_ref().map(|id| json!(id.as_str())), Some(rows[0]["toolCalls"][0]["id"].clone()), "{rows:?}");
    // The refused call has its card and its result as the approved one has.
    assert_eq!(cards(&surface), ["shell", "shell"]);
    assert_eq!(rows.iter().filter(|row| row["role"] == "tool").count(), 2, "{rows:?}");
}

/// A call of a Mixdog tool still running when the agent's deadline for it nears is answered before the deadline and goes
/// on as a background task of the session: the answer, which is also the call's row, names the task and the `task` tool,
/// and the turn ends while the call runs. The `task` tool lists the task as that tool's call. The same call made again
/// while it runs is answered with that task and not run again. Once the call ends its end is delivered to the session
/// as that tool's call, with its result, and the session's `task` tool gives that result.
#[tokio::test]
async fn a_call_still_running_near_the_agents_deadline_goes_on_as_a_task_whose_end_is_delivered_and_whose_result_the_task_tool_gives() {
    let (world, tools) = handing_in(with_a_call_deadline());
    let surface = Surface::default();
    let call = format!(r#"tool {SLOW} {{"step":1}}"#);
    let end = tools.prompt_past_the_deadline(&world, &surface, &call).await;
    let told = completed_text(&end).strip_prefix("result:").expect("an answer that is no error").to_owned();
    let task = only_task(&tools);
    let kept = mixdog_acp::mcp::kept(SLOW, &task);
    assert_eq!(told, read_as(&kept, &task));
    let rows = surface.rows();
    assert_eq!((&rows[0]["toolCalls"][0]["name"], &rows[1]["role"], &rows[1]["content"]), (&json!(SLOW), &json!("tool"), &json!(kept)), "{rows:?}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task).expect("the session's task").status, "running");
    let listed = tools.prompt(&world, &Surface::default(), r#"tool task {"action":"list"}"#).await;
    assert!(completed_text(&listed).contains(&format!("\n- {} {SLOW} running", short_id(&task))), "{listed:?}");

    let again = tools.prompt(&world, &Surface::default(), &call).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again(SLOW, &task)));

    tools.release.add_permits(1);
    within("the call's end", tools.board.wait_terminal(&task)).await;
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == SLOW).count(), 1, "the call ran more than once");
    let delivered = within("the call's delivery", async {
        loop {
            if let Some(delivered) = tools.delivered.0.lock().unwrap().first().cloned() {
                return delivered;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let (owner, surface, delivered_task, status, notification) = delivered;
    assert_eq!((owner, surface.as_str(), delivered_task.as_str(), status.as_str()), (thread(), "tool", task.as_str(), "completed"));
    assert!(notification.contains(&format!("<summary>Tool call \"{SLOW}\"</summary>")), "{notification}");
    assert!(notification.contains("<result>\nslow ended with {\"step\":1}\n</result>"), "{notification}");
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"read","task_id":"{task}"}}"#)).await;
    let got = completed_text(&end);
    assert!(got.starts_with(&format!("result:task {}: {SLOW} completed, ", short_id(&task))), "{got}");
    assert!(got.ends_with(r#"slow ended with {"step":1}"#), "{got}");
}

/// A generation that outlasts the agent's deadline for it goes on as one task whoever asks for that first, the agent's deadline
/// or, later, the tool's own wait: its end is delivered once, with its result, and a cancel of the task stops the generation.
#[tokio::test]
async fn a_generation_past_the_agents_deadline_is_one_task_with_one_notice_and_its_cancel_stops_it() {
    for cancels in [false, true] {
        let (world, tools) = handing_in(with_a_call_deadline());
        let call = r#"tool media {"action":"generate","kind":"image","prompt":"a red fox"}"#;
        let end = tools.prompt_past_the_deadline(&world, &Surface::default(), call).await;
        let told = completed_text(&end);
        let task = only_task(&tools);
        assert_eq!(told, format!("result:task {}: media in background. Its result arrives as a notice; do not poll for it.", short_id(&task)));
        let (wait_over, stopped) = &tools.generation;
        wait_over.cancel();
        let again = tools.prompt(&world, &Surface::default(), call).await;
        assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again("media", &task)));
        if cancels {
            tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"cancel","task_id":"{task}"}}"#)).await;
            within("the generation's stop", stopped.cancelled()).await;
        } else {
            tools.release.add_permits(1);
        }
        within("the task's end", tools.board.wait_terminal(&task)).await;
        let listed = AgentTasks::list(&tools.board, &thread());
        let [row] = listed.as_slice() else { panic!("one task: {listed:?}") };
        assert_eq!((row.operation.as_str(), row.status.as_str()), ("media", if cancels { "cancelled" } else { "completed" }));
        if !cancels {
            within("the delivery", async {
                while tools.delivered.0.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            let delivered = tools.delivered.0.lock().unwrap().clone();
            let [(_, _, of, _, notification)] = delivered.as_slice() else { panic!("one notice: {delivered:?}") };
            assert_eq!(of, &task);
            assert!(notification.contains("media ended with "), "{notification}");
            assert!(!stopped.is_cancelled(), "the generation was stopped");
        }
    }
}

/// A world whose agent gives a call up at a deadline as long as a step of the test may take in real time, so only
/// [`Tools::prompt_past_the_deadline`] brings a call to it.
fn with_a_call_deadline() -> World {
    World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(BUDGET))
}

/// The one task of the session's table, by its own id.
fn only_task(tools: &Tools) -> String {
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one task: {listed:?}") };
    task.task_id.clone()
}

/// What the agent reads of `kept`, the stored answer that names `task`.
fn read_as(kept: &str, task: &str) -> String {
    mixdog_acp::mcp::kept_answer(kept, task)["content"][0]["text"].as_str().expect("a text").to_owned()
}

/// Regression for #535: once `ask_user` moves to a background task at `mcp_call_deadline`, the model cannot proceed
/// with follow-up tools in that same turn, cannot cancel the pending question via `task cancel` in either the same turn
/// or a later turn, and repeating the same `ask_user` call gets the user-input wait notice rather than running again;
/// the card stays open until the user answers.
#[tokio::test]
async fn backgrounded_ask_user_blocks_same_turn_followup_tools_and_cross_turn_task_cancel() {
    let (world, tools) = handing_in(with_a_call_deadline());
    let surface = Surface::default();
    let turn = r#"calls ask_user {"question":"Push now?"} ;; read {"path":"a.txt"} ;; task {"action":"cancel","task_id":"$TASK"}"#;
    let end = tools.prompt_past_the_deadline(&world, &surface, turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one ask_user task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), ("ask_user", "running"));
    assert!(said.contains(&read_as(&mixdog_acp::mcp::kept_user_input("ask_user", &task.task_id), &task.task_id)), "{said}");
    let expected_refusal = mixdog_acp::mcp::pending_user_input_refusal(&task.task_id);
    assert!(said.contains(&format!("error:{expected_refusal}")), "same-turn follow-up calls must be refused: {said}");
    assert!(!tools.ran.lock().unwrap().iter().any(|(_, name, _)| name == "read"), "follow-up tool must not execute while ask_user is waiting");
    assert!(surface.0.released.lock().unwrap().is_empty(), "ask_user call must remain open");

    // In a subsequent turn while the user still has not answered, `task cancel` is blocked by the board and repeating
    // the same `ask_user` returns the dedicated user-input wait notice.
    let cancel_turn = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"cancel","task_id":"{}"}}"#, task.task_id)).await;
    let cancel_said = completed_text(&cancel_turn);
    assert!(cancel_said.starts_with("error:") && cancel_said.contains("waiting for user input"), "cross-turn task cancel must be refused: {cancel_said}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("still tracked").status, "running");
    assert!(surface.0.released.lock().unwrap().is_empty(), "cross-turn task cancel must not release ask_user");

    let again = tools.prompt(&world, &Surface::default(), r#"tool ask_user {"question":"Push now?"}"#).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again_user_input("ask_user", &task.task_id)));
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == "ask_user").count(), 1);

    // Once the user answers, the background call completes and settles normally.
    tools.release.add_permits(1);
    within("ask_user background end", tools.board.wait_terminal(&task.task_id)).await;
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("settled").status, "completed");
}

/// A call gone on as a background task holds nothing the turn's later calls need: the calls the agent makes after it in
/// the same turn run at once, a `task cancel` of that very task included. The cancel stops the call, and its end closes
/// what it still asks the person.
#[tokio::test]
async fn a_call_gone_on_as_a_task_leaves_the_turns_later_calls_free_and_a_cancel_of_it_ends_it() {
    let (world, tools) = handing_in(with_a_call_deadline());
    let surface = Surface::default();
    let turn = format!(r#"calls {SLOW} {{}} ;; read {{"path":"a.txt"}} ;; task {{"action":"cancel","task_id":"$TASK"}}"#);
    let end = tools.prompt_past_the_deadline(&world, &surface, &turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), (SLOW, "cancelled"));
    assert!(said.contains(&read_as(&mixdog_acp::mcp::kept(SLOW, &task.task_id), &task.task_id)), "{said}");
    assert!(said.contains("\nresult:read ran with {\"path\":\"a.txt\"}\n"), "the next call did not run at once: {said}");
    assert!(said.ends_with(&format!("task {}: cancelled", short_id(&task.task_id))), "the cancel did not run at once: {said}");
    let call = surface.rows()[0]["toolCalls"][0]["id"].as_str().expect("the call's id").to_owned();
    let released = within("the call's end", async {
        loop {
            if let Some(released) = surface.0.released.lock().unwrap().first().cloned() {
                return released;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(released, call);
}

#[tokio::test]
async fn an_agent_that_takes_no_http_server_reaches_the_tools_through_the_bridge_program() {
    let (world, tools) = handing(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    assert_eq!((&servers[0]["name"], &servers[0]["args"], servers[0].get("url")), (&json!("mixdog"), &json!(["mcp-bridge"]), None));
    let end = tools.prompt(&world, &Surface::default(), r#"tool read {"path":"b.txt"}"#).await;
    assert_eq!(completed_text(&end), r#"result:read ran with {"path":"b.txt"}"#);
    assert_eq!(tools.ran.lock().unwrap().len(), 1);
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test's own blocking client")]
async fn the_tool_server_answers_its_agent_alone_and_ends_with_the_agents_process() {
    let (world, _tools) = handing(&[]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    let url = servers[0]["url"].as_str().expect("an HTTP server");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let port: u16 = url.split(':').nth(2).and_then(|rest| rest.split('/').next()).and_then(|port| port.parse().ok()).expect("the port");
    let token = servers[0]["headers"][0]["value"].as_str().and_then(|value| value.strip_prefix("Bearer ")).expect("the token").to_owned();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let post = |token: String, message: String| tokio::task::spawn_blocking(move || mixdog_acp::mcp_bridge::post(port, &token, &message));

    let listed = within("the listing", post(token.clone(), list.clone())).await.expect("joined").expect("answered").expect("a body");
    assert!(listed.contains(r#""name":"read""#), "{listed}");
    let refused = within("the refusal", post("not-the-token".to_owned(), list.clone())).await.expect("joined").expect_err("refused");
    assert!(refused.to_string().contains("401"), "{refused}");

    // The server is the process's: it is gone once the agent is.
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    within("the server's end", async {
        while post(token.clone(), list.clone()).await.expect("joined").is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}
