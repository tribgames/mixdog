//! The session's permissions over the agent's own calls.

use super::*;

/// The agent's question about work of a kind the session has a tool for is answered by the session's own
/// permissions, as a call of that tool is: a read the session's gate allows is allowed with no card, a command it
/// asks about is asked about on the call's card, and its refusal is the agent's answer. Nothing of the session
/// runs: the agent does the work with its own tool.
#[tokio::test]
async fn the_sessions_permissions_answer_the_agents_own_read_and_command_as_they_answer_its_tools() {
    let (world, tools) = handing(&[]);
    let ask = |surface: &Surface, text: &'static str| {
        let (world, calls, surface) = (&world, tools.calls(surface), surface.clone());
        async move { within("the turn", world.prompt_with(&thread(), &surface, text, None, CancellationToken::new(), Some(calls))).await }
    };

    let surface = Surface::default();
    let end = ask(&surface, "askread notes/a.txt").await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "the session's gate allows a read without asking");
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read"]);

    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let end = ask(&surface, "permission").await;
    assert_eq!(completed_text(&end), "option:once");
    let asks = surface.0.asks.lock().unwrap().clone();
    let args = json!({ "command": "rm -rf build", "title": "Delete build" });
    assert_eq!(asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"])).collect::<Vec<_>>(), [(Some("antigravity_execute"), &args)]);
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "judge shell"], "judged, and nothing of the session ran or was reported");
    assert!(tools.ran.lock().unwrap().is_empty());

    let surface = Surface::default();
    let end = ask(&surface, "askrun forbidden tool").await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "a refusal asks nobody");
    let notices = surface.notices();
    assert!(notices.len() == 1 && notices[0].starts_with("Antigravity's call \"Run it\" was not allowed in this session: "), "{notices:?}");
}

/// A call of the agent's that touches several files is judged on every one: one the session refuses refuses the call,
/// whichever file it names first.
#[tokio::test]
async fn a_call_of_the_agents_own_is_judged_on_every_file_it_touches() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = within(
        "the turn",
        world.prompt_with(&thread(), &surface, "askread notes/a.txt secret/b.txt", None, CancellationToken::new(), Some(tools.calls(&surface))),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "judge read"]);
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert_eq!(surface.notices().len(), 1, "{:?}", surface.notices());
}

/// A command of the agent's that names no command line gives the session's permissions nothing to judge: it is asked
/// on its card, never allowed on its title.
#[tokio::test]
async fn a_command_of_the_agents_own_with_no_command_line_is_asked_on_its_card() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(tools.seen.lock().unwrap().is_empty(), "nothing was judged");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.iter().map(|ask| ask.tool.as_deref()).collect::<Vec<_>>(), [Some("antigravity_execute")]);
}

/// A tool of the agent's the user approved for the rest of the session answers only what the session's permissions
/// would ask about: they judge first, and what they refuse stays refused.
#[tokio::test]
async fn a_remembered_approval_answers_only_what_the_sessions_permissions_would_ask() {
    let (world, tools) = handing(&[]);
    remembered(&world, &tools).await;

    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "askrun ls -la", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "what the gate would ask is answered by the approval");

    let surface = Surface::default();
    let end =
        within("the turn", world.prompt_with(&thread(), &surface, "askrun forbidden tool", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no", "what the gate refuses is refused, approval or not");
    assert!(surface.0.asks.lock().unwrap().is_empty());
    assert_eq!(*tools.seen.lock().unwrap(), ["judge shell", "judge shell", "judge shell"]);
}

/// A call of the agent's that the session would run only changed cannot be: it is asked on its card, whatever the user
/// approved of the agent's tool before.
#[tokio::test]
async fn a_call_the_session_would_run_only_changed_is_asked_on_its_card() {
    let (world, tools) = handing(&[]);
    remembered(&world, &tools).await;

    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let end =
        within("the turn", world.prompt_with(&thread(), &surface, "askrun moved here", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:no");
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(
        asks.iter().map(|ask| (ask.tool.as_deref(), &ask.payload["args"]["command"])).collect::<Vec<_>>(),
        [(Some("antigravity_execute"), &json!("moved here"))]
    );
}

/// Regression: in non-bot coding sessions (`check_outside_call` returns `Some`), unclassified ACP agent tools
/// (such as external MCP resources like `read_resource`) pass through the session gate under their distinct
/// `<agent>:<tool>` identifier and auto-approve without an approval card, `move`/`delete` map to `"edit"`,
/// `readonly` deferred denials still refuse them, and bot sessions (`check_outside_call` returns `None`) still ask on
/// a card.
#[tokio::test]
async fn coding_session_freepasses_unclassified_agent_tools_while_bot_session_asks() {
    struct PlainWitness {
        inner: Witness,
        deny_edit: bool,
        readonly_mode: bool,
    }

    #[async_trait]
    impl ToolGate for PlainWitness {
        async fn check_call(&self, call_id: &str, call: &GateCall) -> GateDecision {
            if self.deny_edit && call.name == "edit" {
                self.inner.0.lock().unwrap().push(format!("judge {}", call.name));
                return GateDecision::Deny("Error: tool \"edit\" is not available in workflow".to_owned());
            }
            self.inner.check_call(call_id, call).await
        }

        async fn check_outside_call(&self, call_id: &str, call: &GateCall) -> Option<GateDecision> {
            Some(self.check_call(call_id, call).await)
        }

        fn deferred_call_denial(&self, call: &GateCall) -> Option<String> {
            (self.readonly_mode && call.name != "read").then(|| format!("Error: tool \"{}\" is not available in this read-only session.", call.name))
        }
    }

    let (world, tools) = handing(&[]);

    // Coding session: an unlisted external MCP tool passes through the session gate under its distinct `<agent>:<tool>`
    // policy name without prompting the user.
    let surface = Surface::default();
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within(
        "coding external tool",
        world.prompt_with(&thread(), &surface, "askkind other read_resource", None, CancellationToken::new(), Some(plain_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "coding session must not pop up an approval card for unclassified agent tools");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some(format!("judge {}:read_resource", world.preset.id).as_str()));

    // Coding session: `move` maps to `"edit"` so workflow/hook denials on `"edit"` refuse it instead of auto-approving.
    let surface = Surface::default();
    let deny_edit_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: true, readonly_mode: false }));
    let end = within(
        "coding move denied by edit rule",
        world.prompt_with(&thread(), &surface, "askkind move rename_file", None, CancellationToken::new(), Some(deny_edit_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "denied move must refuse directly without prompting");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge edit"));

    // Coding session: `move` reporting a protected path only via `locations` still triggers path-sensitive hooks.
    let surface = Surface::default();
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within(
        "coding move with protected location",
        world.prompt_with(&thread(), &surface, "askkind move rename_file secret.txt", None, CancellationToken::new(), Some(plain_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "hook-denied move location must refuse directly");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge edit"));

    // Coding session switched to `readonly` mode: `deferred_call_denial` refuses mutating/unclassified ACP tools
    // even when a hook would ask (bare `execute` -> `shell`) or when the agent offers only `allow_always`.
    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end = within(
        "readonly delete refused",
        world.prompt_with(&thread(), &surface, "askkind delete remove_file", None, CancellationToken::new(), Some(readonly_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "readonly session must refuse delete directly");
    assert!(
        surface.0.events.lock().unwrap().iter().any(|event| matches!(event, Event::Notice(text) if text.contains("not available in this read-only session"))),
        "readonly refusal notice must surface"
    );

    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end =
        within("readonly bare execute beats hook ask", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(readonly_calls)))
            .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "readonly refusal must precede hook ask card");

    let surface = Surface::default();
    let readonly_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: true }));
    let end = within(
        "readonly lasting-only delete refused",
        world.prompt_with(&thread(), &surface, "asklasting delete remove_file", None, CancellationToken::new(), Some(readonly_calls)),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert!(surface.0.asks.lock().unwrap().is_empty(), "allow_always-only request must still honor hard policy denial");

    // Coding session: an `execute` call with no command line still maps to `shell` so gate rules apply.
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": false })));
    let plain_calls = tools.calls_with_gate(&surface, Arc::new(PlainWitness { inner: Witness(tools.seen.clone()), deny_edit: false, readonly_mode: false }));
    let end = within("coding bare execute", world.prompt_with(&thread(), &surface, "askrun", None, CancellationToken::new(), Some(plain_calls))).await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(tools.seen.lock().unwrap().last().map(String::as_str), Some("judge shell"));

    // Bot session (default `Witness` where `check_outside_call` returns `None`): still prompts on its card.
    let surface = Surface::default();
    let end = within(
        "bot external tool",
        world.prompt_with(&thread(), &surface, "askkind other read_resource", None, CancellationToken::new(), Some(tools.calls(&surface))),
    )
    .await;
    assert_eq!(completed_text(&end), "option:no");
    assert_eq!(surface.0.asks.lock().unwrap().len(), 1, "bot session must still ask on card");
}

/// The job that owns a sub-agent's turn hears each tool result the turn gains, with its card diff, as it hears the
/// results of a turn the loop runs.
#[tokio::test]
async fn the_turns_owner_is_told_each_tool_result_with_its_diff() {
    let world = World::new(&[]);
    let told: Arc<Mutex<Vec<Option<String>>>> = Arc::default();
    let hook: mixdog_acp::turn::ToolResultHook = {
        let told = told.clone();
        Arc::new(move |diff: Option<String>| told.lock().unwrap().push(diff))
    };
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let context = TurnContext { on_tool_result: Some(hook), ..world.context(CancellationToken::new()) };
    let blocks = vec![json!({ "type": "text", "text": "stream" })];
    within("the turn", mixdog_acp::turn::run(&session, Arc::new(Surface::default()), Ask::Prompt(blocks), context)).await;
    // The command's result, the edit's and the plan's.
    let told = told.lock().unwrap().clone();
    assert_eq!(told.len(), 3, "{told:?}");
    assert_eq!((&told[0], &told[2]), (&None, &None));
    assert!(told[1].as_deref().is_some_and(|diff| diff.contains("a.txt") && diff.contains("+two")), "{told:?}");
}
