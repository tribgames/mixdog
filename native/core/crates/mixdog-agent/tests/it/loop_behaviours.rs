//! What the agent loop does with a turn: tool-call ids, the output-limit and refusal ladders, the todo report, the
//! turn caps, dispatch order and the repeat-failure guard, an outage, the cache-break guard, the kept and warm
//! request, and the text-only check. Each test scripts the provider and the tools in the test itself.

use mixdog_agent::prefix_guard::GuardOptions;
use mixdog_agent::prefix_guard::compare;
use mixdog_agent::prefix_guard::snapshot;
use mixdog_agent::repair::ToolCallIds;
use mixdog_agent::tail_rules::RuleTailReminder;
use mixdog_agent::tail_rules::TailContext;
use mixdog_agent::tail_rules::TailLanguage;
use mixdog_agent::tail_rules::TailRole;
use mixdog_agent::text_only::MediaText;
use mixdog_agent::text_only::TextOnlyModel;
use mixdog_agent::text_only::assert_text_only_input;
use mixdog_agent::todo::TodoGuards;
use mixdog_agent::todo::TodoPhase;
use mixdog_agent::todo::TodoStatus;
use mixdog_agent::todo::TodoTask;
use mixdog_agent::todo::TodoView;
use mixdog_core_api::domain::cache_warm::cache_warm_request;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use tokio::sync::watch;

use super::*;

// ---------------------------------------------------------------------------
// Tool-call ids
// ---------------------------------------------------------------------------

fn tc(id: &str) -> ToolCall {
    ToolCall { id: id.into(), name: "t".into(), arguments: json!({}), native_type: None }
}

/// A round the history already holds: one assistant turn with the calls and a result for each.
fn answered(ids: &[&str]) -> Vec<AgentMessage> {
    let mut round = vec![AgentMessage::assistant("", ids.iter().map(|id| tc(id)).collect())];
    round.extend(ids.iter().map(|id| AgentMessage::tool_text(*id, "r", ToolKind::Normal)));
    round
}

fn ids_of(calls: &[ToolCall]) -> Vec<&str> {
    calls.iter().map(|call| call.id.as_str()).collect()
}

#[test]
fn an_id_the_history_already_answered_is_renamed_and_a_fresh_id_is_kept() {
    let mut ids = ToolCallIds::new(&answered(&["a"]));
    let (mut reused, mut fresh) = (tc("a"), tc("b"));
    ids.resolve(&mut reused);
    ids.resolve(&mut fresh);
    assert_eq!((reused.id.as_str(), fresh.id.as_str()), ("a~0.2", "b"));
}

#[test]
fn two_calls_of_one_batch_sharing_an_id_stay_distinct_with_or_without_history() {
    let mut batch = [tc("a"), tc("a")];
    ToolCallIds::new(&[]).resolve_all(&mut batch);
    assert_eq!(ids_of(&batch), ["a", "a~0.2"]);
    let mut batch = [tc("a"), tc("a")];
    ToolCallIds::new(&answered(&["a"])).resolve_all(&mut batch);
    assert_eq!(ids_of(&batch), ["a~0.2", "a~0.3"]);
}

/// A provider names one call of a batch with the very text a rename of the other would be. The two stay two calls in
/// either order: the provider's text is stored written out (its mark doubled), so the rename of `a` is free to take the
/// id it would take alone, and each call still reads back as the id its provider gave.
#[test]
fn a_renamed_id_never_lands_on_another_call_of_the_batch_in_either_order() {
    use mixdog_protocol::tool_call_ids::provider_id;
    let providers = |batch: &[ToolCall]| batch.iter().map(|call| provider_id(&call.id).into_owned()).collect::<Vec<_>>();
    let mut batch = [tc("a~0.2"), tc("a")];
    ToolCallIds::new(&answered(&["a"])).resolve_all(&mut batch);
    assert_eq!(ids_of(&batch), ["a~~0.2", "a~0.2"]);
    assert_eq!(providers(&batch), ["a~0.2", "a"]);
    let mut batch = [tc("a"), tc("a~0.2")];
    ToolCallIds::new(&answered(&["a"])).resolve_all(&mut batch);
    assert_eq!(ids_of(&batch), ["a~0.2", "a~~0.2"]);
    assert_eq!(providers(&batch), ["a", "a~0.2"]);
}

#[test]
fn the_calls_a_stream_finished_and_the_final_batch_get_the_same_ids() {
    let mut ids = ToolCallIds::new(&answered(&["a"]));
    let (mut first, mut second) = (tc("a"), tc("a"));
    ids.resolve(&mut first);
    ids.resolve(&mut second);
    let mut batch = [tc("a"), tc("a")];
    ids.resolve_all(&mut batch);
    assert_eq!((first.id.as_str(), second.id.as_str()), ("a~0.2", "a~0.3"));
    assert_eq!(ids_of(&batch), ["a~0.2", "a~0.3"], "the batch carries what the stream already handed out");
}

#[test]
fn a_call_without_an_id_is_left_without_one() {
    let (mut streamed, mut batch) = (tc(""), [tc(""), tc("x")]);
    let mut ids = ToolCallIds::new(&[]);
    ids.resolve(&mut streamed);
    ids.resolve_all(&mut batch);
    assert_eq!((streamed.id.as_str(), ids_of(&batch)), ("", vec!["", "x"]));
}

#[tokio::test]
async fn a_provider_that_reuses_a_call_id_in_every_turn_still_gets_each_result_back() {
    let round = |n: u32| turn(vec![call("c", "echo", json!({ "n": n })), done(StopReason::ToolUse)]);
    let h = Harness::new(vec![round(1), round(2), round(3), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(
        dump(&output.transcript),
        [
            "user:go",
            "assistant[echo#c]:",
            "tool#c(Normal):echo:{\"n\":1}",
            "assistant[echo#c~0.2]:",
            "tool#c~0.2(Normal):echo:{\"n\":2}",
            "assistant[echo#c~0.3]:",
            "tool#c~0.3(Normal):echo:{\"n\":3}",
        ]
    );
    assert_eq!(output.response.content, "fin");
}

// ---------------------------------------------------------------------------
// The output-limit ladder, refusal, provider continuations
// ---------------------------------------------------------------------------

const RESUME: &str = "[mixdog-runtime] Output token limit hit. Resume directly — no apology, no recap. Pick up exactly where you left off, and break the remaining work into smaller pieces.";
const EXHAUSTED: &str = "[mixdog-runtime] The model hit its output limit and the response stayed truncated after 3 recovery attempts.";

fn cut(piece: &str) -> Attempt {
    turn(if piece.is_empty() { vec![done(StopReason::MaxTokens)] } else { vec![text(piece), done(StopReason::MaxTokens)] })
}

fn overrides(h: &Harness) -> Vec<Option<u32>> {
    h.provider.requests().iter().map(|r| r.options.max_output_tokens_override).collect()
}

#[tokio::test]
async fn an_empty_cut_escalates_once_without_a_nudge_then_resumes_three_times_then_ends_with_the_notice() {
    let h = Harness::new((0..5).map(|_| cut("")).collect());
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(8_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, Some(8_000), None, None, None]);
    let lengths: Vec<usize> = h.provider.requests().iter().map(|r| r.messages.len()).collect();
    assert_eq!(lengths, [1, 1, 2, 3, 4], "the escalation appends nothing, each resume one prompt");
    assert_eq!(output.response.content, EXHAUSTED);
    assert_eq!(output.response.max_output_recovery_attempts, Some(3));
}

const ESCALATED: u32 = 128_000;

fn escalating() -> RunConfig {
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(ESCALATED);
    cfg
}

/// The higher limit is one-shot: only the send that follows the cut carries it, whatever becomes of that send (the request
/// building takes it off the run, `send.rs` `build_request`: "this attempt alone carries it"). A replay of the send, a
/// failure that ends the run and an abort all leave nothing behind for a later request.
#[tokio::test]
async fn a_replay_of_the_escalated_send_does_not_carry_the_higher_limit_again() {
    let mut incomplete = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    incomplete.code = Some("PROVIDER_INCOMPLETE".into());
    let h = Harness::new(vec![cut(""), Attempt::Reject(incomplete), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(escalating(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, Some(ESCALATED), None]);
    assert_eq!(output.response.content, "done");
}

#[tokio::test]
async fn an_error_on_the_escalated_send_leaves_no_higher_limit_for_a_later_run() {
    let h = Harness::new(vec![cut(""), rejection(ErrorKind::Auth, None), turn(vec![text("later"), done(StopReason::EndTurn)])]);
    let failure = h.run(escalating(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the error ends the run");
    assert!(matches!(failure.error, AgentError::Provider(_)));
    let output = finish(h.run(escalating(), vec![], vec![AgentMessage::user("again")])).await;
    assert_eq!(overrides(&h), [None, Some(ESCALATED), None]);
    assert_eq!(output.response.content, "later");
}

#[tokio::test]
async fn an_abort_during_the_escalated_send_leaves_no_higher_limit_for_a_later_run() {
    let mut h = Harness::new(vec![cut(""), turn(vec![Step::Hang]), turn(vec![text("later"), done(StopReason::EndTurn)])]);
    let run = h.run(escalating(), vec![], vec![AgentMessage::user("go")]);
    let cancel = h.cancel.clone();
    let task = tokio::spawn(run.run());
    while h.provider.requests().len() < 2 {
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("aborted");
    assert!(matches!(failure.error, AgentError::Aborted));
    h.cancel = CancellationToken::new();
    let output = finish(h.run(escalating(), vec![], vec![AgentMessage::user("again")])).await;
    assert_eq!(overrides(&h), [None, Some(ESCALATED), None]);
    assert_eq!(output.response.content, "later");
}

#[tokio::test]
async fn a_cut_with_no_higher_limit_available_goes_straight_to_the_resume_prompt() {
    let h = Harness::new(vec![cut("aa"), turn(vec![text("bb"), done(StopReason::EndTurn)])]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, None]);
    // The transcript holds the prompt as written; the wire carries it wrapped as a runtime-control message.
    let wire = wire_dump(&h.provider.requests()[1]);
    assert_eq!(wire[..2], ["User:go", "Assistant:aa"]);
    assert_eq!(wire.len(), 3);
    assert_eq!(wire[2], format!("User:<mixdog-runtime kind=\"runtime-control\">\n{RESUME}\n</mixdog-runtime>"));
    assert_eq!(dump(&output.transcript)[2], format!("user<MaxOutputRecovery>:{RESUME}"));
    assert_eq!(output.response.content, "aabb");
}

#[tokio::test]
async fn shown_text_the_owner_cannot_withdraw_is_not_escalated_over() {
    let mut h = Harness::new(vec![cut("aa"), turn(vec![text("bb"), done(StopReason::EndTurn)])]);
    h.observer = Observer::new(Retracted::Refused);
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(8_000);
    finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, None], "escalating would show the text twice");
    assert_eq!(h.provider.requests()[1].messages.len(), 3);
}

#[tokio::test]
async fn a_tool_call_turn_is_progress_and_gives_the_ladder_its_escalation_again() {
    let h = Harness::new(vec![
        cut("a"),
        cut("b"),
        turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        cut("c"),
        turn(vec![text("d"), done(StopReason::EndTurn)]),
    ]);
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(8_000);
    finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, Some(8_000), None, None, Some(8_000)]);
}

#[tokio::test]
async fn a_hidden_agent_cut_empty_at_the_limit_recovers_and_its_ordinary_empty_end_is_not_nudged() {
    let h = Harness::new(vec![cut(""), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.hidden_agent = true;
    cfg.escalated_max_output_tokens = Some(8_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, Some(8_000)]);
    assert_eq!(output.response.content, "ok");

    let h = Harness::new(vec![turn(vec![done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.hidden_agent = true;
    finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(h.provider.requests().len(), 1, "no nudge request");
}

#[tokio::test]
async fn an_empty_pause_turn_is_nudged_as_an_incomplete_turn_and_never_escalated() {
    let h = Harness::new(vec![turn(vec![done(StopReason::Other("pause_turn".into()))]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.escalated_max_output_tokens = Some(8_000);
    let output = finish(h.run(cfg, vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(overrides(&h), [None, None]);
    let dumped = dump(&output.transcript);
    let nudge = &dumped[1];
    assert!(nudge.starts_with("user:[mixdog-runtime] Empty incomplete turn (stopReason=pause_turn)."), "{nudge}");
}

#[tokio::test]
async fn a_refusal_keeps_its_narration_gets_one_policy_prompt_and_may_then_complete() {
    let h = Harness::new(vec![
        turn(vec![text("I cannot do that."), done(StopReason::Refusal)]),
        turn(vec![text("Here is a safe version."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    let dumped = dump(&output.transcript);
    assert_eq!(dumped[1], "assistant:I cannot do that.");
    assert!(dumped[2].starts_with("user<RefusalRecovery>:[mixdog-runtime] The previous completion was refused"), "{}", dumped[2]);
    assert_eq!(output.termination, None);
    assert_eq!(output.response.content, "I cannot do that.\n\nHere is a safe version.");
}

#[tokio::test]
async fn text_only_continuations_are_capped_and_the_last_text_is_the_answer() {
    let limit = config().continuation_no_tool_limit as usize;
    let pause = |n: usize| turn(vec![text(&format!("p{n}")), done(StopReason::Other("pause_turn".into()))]);
    let h = Harness::new((0..=limit).map(pause).collect());
    let output = finish(h.run(config(), vec![], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.provider_continuations as usize, limit);
    assert_eq!(h.provider.requests().len(), limit + 1);
    assert!(output.response.content.ends_with(&format!("p{limit}")), "{}", output.response.content);
}

#[tokio::test]
async fn an_executed_tool_batch_resets_the_continuation_budget() {
    let limit = config().continuation_no_tool_limit as usize;
    let pause = |n: usize| turn(vec![text(&format!("p{n}")), done(StopReason::Other("pause_turn".into()))]);
    let mut script: Vec<Attempt> = (0..limit).map(pause).collect();
    script.push(turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]));
    script.extend((0..limit).map(pause));
    script.push(turn(vec![text("end"), done(StopReason::EndTurn)]));
    let h = Harness::new(script);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.provider_continuations as usize, 2 * limit);
}

// ---------------------------------------------------------------------------
// The todo report
// ---------------------------------------------------------------------------

/// A todo list the `todo` tool closes whole.
struct List(Mutex<Vec<TodoPhase>>);

impl List {
    fn open(items: &[&str]) -> Arc<Self> {
        let tasks = items.iter().map(|item| TodoTask { content: (*item).into(), status: TodoStatus::Pending }).collect();
        Arc::new(Self(Mutex::new(vec![TodoPhase { tasks }])))
    }
}

#[async_trait]
impl TodoView for List {
    async fn phases(&self) -> Vec<TodoPhase> {
        self.0.lock().unwrap().clone()
    }
    async fn goal_active(&self) -> bool {
        false
    }
    async fn awaiting_background_work(&self) -> bool {
        false
    }
    async fn user_waiting(&self) -> bool {
        false
    }
    fn is_mutation(&self, call: &ToolCall) -> bool {
        call.name == "edit"
    }
    async fn genuine_prompt(&self) {}
}

struct CloseTodos(ToolSpec, Arc<List>);

#[async_trait]
impl Tool for CloseTodos {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        for phase in self.1.0.lock().unwrap().iter_mut() {
            phase.tasks.iter_mut().for_each(|task| task.status = TodoStatus::Completed);
        }
        Ok(ToolOutput { parts: vec![ToolPart::Text("closed".into())], ..ToolOutput::default() })
    }
}

async fn with_todos(h: &Harness, list: &Arc<List>, tools: Vec<Arc<dyn Tool>>) -> Run {
    todo_run(h, list, tools, false).await
}

/// A delegated agent's run: its owner receives its last report.
async fn with_agent_todos(h: &Harness, list: &Arc<List>, tools: Vec<Arc<dyn Tool>>) -> Run {
    todo_run(h, list, tools, true).await
}

async fn todo_run(h: &Harness, list: &Arc<List>, tools: Vec<Arc<dyn Tool>>, agent: bool) -> Run {
    let guards = TodoGuards::new(list.clone(), false).delegated(agent);
    guards.start_turn(true).await;
    let mut env = h.run_env();
    env.guards = Arc::new(guards);
    let names = tools.iter().map(|t| t.spec().name.clone()).collect();
    Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(tools, names).for_agent(agent),
        h.tool_env(),
        config(),
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    )
}

fn todo_tool(list: &Arc<List>) -> Arc<dyn Tool> {
    let mut spec = Echo::tool().spec().clone();
    spec.name = "todo".into();
    Arc::new(CloseTodos(spec, list.clone()))
}

#[tokio::test]
async fn a_todo_wait_ends_on_the_plain_approval_question_until_a_typed_steer() {
    for (typed, sends) in [(None, 2), (Some(false), 3), (Some(true), 4)] {
        let list = List::open(&["Migrate"]);
        let h = Harness::new(vec![
            turn(vec![call("c1", "todo", json!({"op":"view","waitForUser":true})), done(StopReason::ToolUse)]),
            turn(vec![text("진행해도 될까요?"), done(StopReason::EndTurn)]),
            turn(vec![text("Noted."), done(StopReason::EndTurn)]),
            turn(vec![text("Resuming."), done(StopReason::EndTurn)]),
        ]);
        if let Some(typed) = typed {
            h.steer.push(DrainStage::Terminal, "update");
            h.steer.0.lock().unwrap()[0].2.transcript_meta = Some(json!({(mixdog_agent::message_row::TYPED): typed}));
        }
        let output = finish(with_todos(&h, &list, vec![Echo::named("todo")]).await).await;
        assert_eq!(h.provider.requests().len(), sends, "{typed:?}");
        if typed.is_none() {
            assert_eq!(report_of(&output), "진행해도 될까요?");
        }
    }
}

#[tokio::test]
async fn a_read_after_a_todo_reminder_does_not_trigger_another_send() {
    let list = List::open(&["Migrate"]);
    let h = Harness::new(vec![
        turn(vec![text("Checking."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "read", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("No changes."), done(StopReason::EndTurn)]),
        turn(vec![text("Repeated."), done(StopReason::EndTurn)]),
    ]);
    finish(with_todos(&h, &list, vec![Echo::named("read")]).await).await;
    assert_eq!(h.provider.requests().len(), 3);
}

#[tokio::test]
async fn an_empty_end_after_only_todo_bookkeeping_delivers_the_kept_answer_as_the_report() {
    let list = List::open(&["First", "Second"]);
    let h = Harness::new(vec![
        turn(vec![text("Credentials are missing."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(output.termination, None, "the answer already given is the reply");
    assert_eq!(output.response.report_content.as_deref().map(str::trim), Some("Credentials are missing."));
    assert_eq!(h.provider.requests().len(), 3, "no empty-turn nudge was sent");
}

#[tokio::test]
async fn a_report_followed_only_by_closing_its_todos_is_delivered_with_the_closing_text() {
    let list = List::open(&["First", "Second"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Full report."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Every step is closed; the report above is unchanged."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), "Status: done. Full report.\n\nEvery step is closed; the report above is unchanged.");
}

#[tokio::test]
async fn a_report_after_closing_its_todos_replaces_the_report_the_reminder_cut_short() {
    let list = List::open(&["First", "Second"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Full report."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Status: done. Full report, todos settled."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_agent_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), "Status: done. Full report, todos settled.");
}

#[tokio::test]
async fn an_empty_end_after_a_second_reminded_report_delivers_that_report_alone() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: partial. First report."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "edit", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Status: done. Second report."), done(StopReason::EndTurn)]),
        turn(vec![call("c2", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_agent_todos(&h, &list, vec![todo_tool(&list), Echo::named("edit")]).await).await;
    assert_eq!(h.provider.requests().len(), 5, "the edit permits a second reminder");
    assert_eq!(report_of(&output).trim(), "Status: done. Second report.");
}

#[tokio::test]
async fn an_agents_text_beside_its_todo_settle_is_left_out_of_the_report_that_replaces_the_reminded_one() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Report A."), done(StopReason::EndTurn)]),
        turn(vec![text("Closing todos."), call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Status: done. Report B."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_agent_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), "Status: done. Report B.");
}

#[tokio::test]
async fn an_agents_text_beside_its_todo_settle_follows_the_reminded_report_that_stands() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Report A."), done(StopReason::EndTurn)]),
        turn(vec![text("Closing todos."), call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_agent_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output).trim(), "Status: done. Report A.\n\nClosing todos.");
}

#[tokio::test]
async fn an_answer_another_tool_call_went_past_is_replaced_by_the_next_answer() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Full report."), done(StopReason::EndTurn)]),
        turn(vec![text("Closing up."), call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![call("c2", "echo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Status: done. Rechecked."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list), Echo::tool()]).await).await;
    assert_eq!(report_of(&output), "Status: done. Rechecked.");
}

#[tokio::test]
async fn input_after_a_report_and_its_todo_calls_is_answered_without_the_report() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        turn(vec![text("Status: done. Full report."), done(StopReason::EndTurn)]),
        turn(vec![text("Closing up."), call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("B is fine too."), done(StopReason::EndTurn)]),
    ]);
    h.steer.push(DrainStage::PreSend, "Also check B.");
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), "B is fine too.");
}

fn report_of(output: &RunOutput) -> &str {
    output.response.report_content.as_deref().unwrap_or(&output.response.content)
}

#[tokio::test]
async fn a_runtime_notice_does_not_displace_the_answer_the_reminder_cut_short() {
    let list = List::open(&["First"]);
    let mut script = vec![turn(vec![text("The answer."), done(StopReason::EndTurn)]), turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)])];
    script.extend((0..4).map(|_| cut("")));
    let h = Harness::new(script);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), format!("The answer.\n\n{EXHAUSTED}"));
}

#[tokio::test]
async fn text_from_an_earlier_recovery_attempt_follows_the_answer_only_todo_calls_followed() {
    let list = List::open(&["First"]);
    let mut script = vec![
        turn(vec![text("The answer."), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        cut("Again, the "),
    ];
    script.extend((0..3).map(|_| cut("")));
    let h = Harness::new(script);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), format!("The answer.\n\nAgain, the \n\n{EXHAUSTED}"));
}

#[tokio::test]
async fn every_segment_of_an_answer_only_todo_calls_followed_is_kept() {
    let list = List::open(&["First"]);
    let h = Harness::new(vec![
        cut("part one "),
        turn(vec![text("part two"), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "todo", json!({})), done(StopReason::ToolUse)]),
        turn(vec![text("Final."), done(StopReason::EndTurn)]),
    ]);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list)]).await).await;
    assert_eq!(report_of(&output), "part one part two\n\nFinal.");
}

#[tokio::test]
async fn the_report_of_a_failed_turn_keeps_its_answers_in_order() {
    let list = List::open(&["First"]);
    let mut h = Harness::new(vec![
        turn(vec![text("A"), done(StopReason::EndTurn)]),
        turn(vec![text("    B"), done(StopReason::EndTurn)]),
        turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]),
        rejection(ErrorKind::Auth, None),
    ]);
    h.hooks = Some(Arc::new(StopHook::new(1, "again")));
    let failure = with_todos(&h, &list, vec![todo_tool(&list), Echo::tool()]).await.run().await.expect_err("the request fails");
    assert_eq!(failure.carried_report, "A\n\n    B", "an indented block keeps its indentation");
}

#[tokio::test]
async fn an_empty_end_after_new_work_is_still_an_empty_turn() {
    let list = List::open(&["First"]);
    let mut script =
        vec![turn(vec![text("Credentials are missing."), done(StopReason::EndTurn)]), turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)])];
    script.extend((0..4).map(|_| turn(vec![done(StopReason::EndTurn)])));
    let h = Harness::new(script);
    let output = finish(with_todos(&h, &list, vec![todo_tool(&list), Echo::tool()]).await).await;
    assert_eq!(output.termination, Some(mixdog_agent::response::Termination::Empty));
}

// ---------------------------------------------------------------------------
// Turn caps and long turns
// ---------------------------------------------------------------------------

#[tokio::test]
async fn past_the_wrap_up_time_no_call_runs_and_the_next_request_forbids_tools() {
    let h =
        Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("wrapping up"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { wrap_up_at_ms: Some(h.clock.now_ms() - 1), ..TurnLimits::default() });
    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert!(dump(&output.transcript)[2].starts_with("tool#c1(Error):[turn-limit]"), "{:?}", dump(&output.transcript));
    assert_eq!(h.provider.requests()[1].options.tool_choice.as_deref(), Some("none"));
    assert_eq!(output.response.content, "wrapping up");
}

#[tokio::test]
async fn a_capped_turn_that_keeps_calling_tools_after_it_was_told_to_reply_ends_unrun() {
    let h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({"n": 1})), done(StopReason::ToolUse)]),
        turn(vec![call("c2", "echo", json!({"n": 2})), done(StopReason::ToolUse)]),
        turn(vec![text("never asked"), done(StopReason::EndTurn)]),
    ]);
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(1), ..TurnLimits::default() });
    let output = finish(h.run(cfg, vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(h.provider.requests().len(), 2, "the turn ends on the overrunning batch");
    // The total counts every call the model issued, the one answered unrun included (two rounds of one call under a cap
    // of one total two).
    assert_eq!(output.tool_calls_total, 2);
    let dumped = dump(&output.transcript);
    assert_eq!(dumped.iter().filter(|line| line.starts_with("tool#c1(Normal)")).count(), 1, "the first call ran");
    assert!(dumped.iter().any(|line| line.starts_with("tool#c2(Error):[turn-limit]")), "{dumped:?}");
}

#[tokio::test]
async fn an_uncapped_turn_never_limits_its_calls() {
    let mut script: Vec<Attempt> = (0..6).map(|n| turn(vec![call(&format!("c{n}"), "echo", json!({ "n": n })), done(StopReason::ToolUse)])).collect();
    script.push(turn(vec![text("fin"), done(StopReason::EndTurn)]));
    let h = Harness::new(script);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.tool_calls_total, 6);
    assert!(h.provider.requests().iter().all(|r| r.options.tool_choice.is_none()));
    assert!(dump(&output.transcript).iter().all(|line| !line.contains("[turn-limit]")));
}

#[tokio::test]
async fn productive_work_continues_past_two_hundred_iterations() {
    let mut script: Vec<Attempt> = (0..205).map(|n| turn(vec![call(&format!("c{n}"), "echo", json!({ "n": n })), done(StopReason::ToolUse)])).collect();
    script.push(turn(vec![text("fin"), done(StopReason::EndTurn)]));
    let h = Harness::new(script);
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!((output.iterations, output.response.content.as_str()), (206, "fin"));
}

#[tokio::test]
async fn every_request_of_a_turn_extends_the_one_before_it_unchanged() {
    let h = Harness::new(vec![
        turn(vec![text("one"), call("c1", "echo", json!({"n": 1})), done(StopReason::ToolUse)]),
        turn(vec![call("c2", "echo", json!({"n": 2})), done(StopReason::ToolUse)]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    let sent: Vec<Vec<String>> = h.provider.requests().iter().map(|r| r.messages.iter().map(|m| format!("{m:?}")).collect()).collect();
    assert_eq!(sent.iter().map(Vec::len).collect::<Vec<_>>(), [1, 3, 5]);
    for pair in sent.windows(2) {
        assert_eq!(pair[1][..pair[0].len()], pair[0][..], "the sent prefix is not rewritten");
    }
}

// ---------------------------------------------------------------------------
// Dispatch: a call starts with its stream; edits, shell and the repeat guard
// ---------------------------------------------------------------------------

/// A tool that logs when a call starts and ends, can hold the call whose key it is given until opened, and can fail, every
/// call or the one whose key it is given.
struct Logged {
    spec: ToolSpec,
    log: Arc<Mutex<Vec<String>>>,
    tick: watch::Sender<usize>,
    hold: Option<(String, watch::Receiver<bool>)>,
    fail: bool,
    fail_on: Option<String>,
}

impl Logged {
    fn new(name: &str, log: &Arc<Mutex<Vec<String>>>, tick: &watch::Sender<usize>) -> Self {
        let mut spec = Echo::tool().spec().clone();
        spec.name = name.into();
        spec.annotations = ToolAnnotations::default();
        Self { spec, log: log.clone(), tick: tick.clone(), hold: None, fail: false, fail_on: None }
    }
}

#[async_trait]
impl Tool for Logged {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let key = args["k"].as_str().unwrap_or("").to_owned();
        let name = &self.spec.name;
        self.log.lock().unwrap().push(format!("start {name}:{key}"));
        self.tick.send_modify(|n| *n += 1);
        if let Some((held, gate)) = &self.hold
            && *held == key
        {
            let _ = gate.clone().wait_for(|open| *open).await;
        }
        self.log.lock().unwrap().push(format!("end {name}:{key}"));
        if self.fail || self.fail_on.as_ref() == Some(&key) {
            return Err(ToolError::new(ToolErrorCode::Failed { reason: "failed".into() }, "Error: failed"));
        }
        Ok(ToolOutput { parts: vec![ToolPart::Text("ok".into())], ..ToolOutput::default() })
    }
}

#[tokio::test]
async fn a_call_starts_while_its_reply_is_still_streaming() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let tool: Arc<dyn Tool> = Arc::new(Logged::new("echo", &log, &tick));
    let h = Harness::new(vec![
        turn(vec![
            call("c1", "echo", json!({"k": "x"})),
            Step::Until(tick.subscribe(), 1, "the call to start before the reply ended"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![tool], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "fin");
    assert_eq!(*log.lock().unwrap(), ["start echo:x", "end echo:x"]);
}

#[tokio::test]
async fn edits_of_one_file_run_one_at_a_time_while_another_file_does_not_wait() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let (open, gate) = watch::channel(false);
    let mut edit = Logged::new("edit", &log, &tick);
    edit.hold = Some(("a1".into(), gate));
    let tool: Arc<dyn Tool> = Arc::new(edit);
    let on = |id: &str, file: &str, k: &str| call(id, "edit", json!({ "file_path": file, "k": k }));
    let h = Harness::new(vec![
        turn(vec![
            on("e1", "a.txt", "a1"),
            on("e2", "a.txt", "a2"),
            on("e3", "b.txt", "b1"),
            Step::Until(tick.subscribe(), 2, "the first edit of each file to start"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let run = tokio::spawn(finish(h.run(config(), vec![tool], vec![AgentMessage::user("go")])));
    let mut seen = tick.subscribe();
    assert!(tokio::time::timeout(Duration::from_secs(30), seen.wait_for(|n| *n >= 2)).await.is_ok());
    for _ in 0..100 {
        tokio::task::yield_now().await;
    }
    let held = log.lock().unwrap().clone();
    assert!(held.contains(&"start edit:b1".to_owned()) && held.contains(&"end edit:b1".to_owned()), "{held:?}");
    assert!(!held.iter().any(|line| line == "start edit:a2"), "the second edit of a.txt waits for the first: {held:?}");
    open.send_replace(true);
    run.await.unwrap();
    let all = log.lock().unwrap().clone();
    let at = |line: &str| all.iter().position(|l| l == line).unwrap_or_else(|| panic!("{line} in {all:?}"));
    assert!(at("end edit:a1") < at("start edit:a2"));
}

#[tokio::test]
async fn a_shell_call_waits_for_the_edit_before_it_and_is_skipped_when_that_edit_failed() {
    for fail in [false, true] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let mut edit = Logged::new("edit", &log, &tick);
        edit.fail = fail;
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(edit), Arc::new(Logged::new("shell", &log, &tick))];
        let h = Harness::new(vec![
            turn(vec![call("c1", "edit", json!({"file_path": "a.txt", "k": "e"})), call("c2", "shell", json!({"k": "s"})), done(StopReason::ToolUse)]),
            turn(vec![text("fin"), done(StopReason::EndTurn)]),
        ]);
        let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
        let dumped = dump(&output.transcript);
        let ran = log.lock().unwrap().clone();
        if fail {
            assert_eq!(ran, ["start edit:e", "end edit:e"], "the shell does not run");
            assert!(
                dumped
                    .iter()
                    .any(|l| l.starts_with("tool#c2(Skipped):[mutation-dependency-guard] `shell` skipped because earlier mutation call(s) failed: c1")),
                "{dumped:?}"
            );
        } else {
            assert_eq!(ran, ["start edit:e", "end edit:e", "start shell:s", "end shell:s"]);
        }
    }
}

/// A clean session's reply `[edit, edit, edit, edit, shell]`, streamed or returned whole, the edits of one file and one
/// argument shape, which lacks a field the edit's declared schema requires: three failed validations before the fourth edit
/// would let the shape guard answer it, so it is not started ahead of the batch, and neither is the shell behind it. Once the
/// batch starts the fourth edit, the shell waits for it, and when it fails the shell is skipped, never run.
#[tokio::test]
async fn a_changing_call_held_back_from_an_early_start_holds_back_the_changing_calls_after_it() {
    for streamed in [true, false] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let mut edit = Logged::new("edit", &log, &tick);
        edit.spec.input_schema = json!({ "type": "object", "required": ["old_string"] });
        edit.fail_on = Some("e4".into());
        let tools: Vec<Arc<dyn Tool>> = vec![Arc::new(edit), Arc::new(Logged::new("shell", &log, &tick))];
        let of = |id: &str, name: &str, args: JsonValue| ToolCall { id: id.into(), name: name.into(), arguments: args, native_type: None };
        let mut calls: Vec<ToolCall> = (1..=4).map(|n| of(&format!("c{n}"), "edit", json!({ "file_path": "a.txt", "k": format!("e{n}") }))).collect();
        calls.push(of("c5", "shell", json!({ "command": "cargo test", "k": "s" })));
        let mut reply: Vec<Step> = if streamed {
            calls.into_iter().map(|call| Step::Event(StreamEvent::ToolCallDone(call))).collect()
        } else {
            vec![Step::Event(StreamEvent::ReturnedCalls(calls))]
        };
        reply.push(done(StopReason::ToolUse));
        let h = Harness::new(vec![turn(reply), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
        let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
        let ran = log.lock().unwrap().clone();
        assert!(ran.contains(&"end edit:e4".to_owned()), "streamed={streamed}: {ran:?}");
        assert!(!ran.iter().any(|line| line.starts_with("start shell")), "streamed={streamed}: the shell never runs: {ran:?}");
        let dumped = dump(&output.transcript);
        assert!(
            dumped.iter().any(|l| l.starts_with("tool#c5(Skipped):[mutation-dependency-guard] `shell` skipped because earlier mutation call(s) failed: c4;")),
            "streamed={streamed}: {dumped:?}"
        );
    }
}

#[tokio::test]
async fn an_identical_failing_call_is_not_run_again_after_three_failures_and_paths_are_compared_normalized() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let mut probe = Logged::new("probe", &log, &tick);
    probe.fail = true;
    let spellings = ["a.txt", "./a.txt", "sub/../a.txt", "a.txt", "./a.txt"];
    let mut script: Vec<Attempt> = spellings
        .iter()
        .enumerate()
        .map(|(n, path)| turn(vec![call(&format!("c{n}"), "probe", json!({ "file_path": path })), done(StopReason::ToolUse)]))
        .collect();
    script.push(turn(vec![text("fin"), done(StopReason::EndTurn)]));
    let h = Harness::new(script);
    let output = finish(h.run(config(), vec![Arc::new(probe)], vec![AgentMessage::user("go")])).await;
    assert_eq!(log.lock().unwrap().iter().filter(|l| l.starts_with("start")).count(), 3, "the fourth and fifth spellings are one call");
    let dumped = dump(&output.transcript);
    for id in ["c3", "c4"] {
        let line = dumped.iter().find(|l| l.starts_with(&format!("tool#{id}("))).unwrap();
        assert!(line.contains("[repeat-failure-guard] Identical normalized `probe` call failed 3 times; not re-executed."), "{line}");
    }
}

#[tokio::test]
async fn a_failing_tool_does_not_stop_a_turn_that_never_gets_a_new_result() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let mut probe = Logged::new("probe", &log, &tick);
    probe.fail = true;
    let mut script: Vec<Attempt> = (0..45).map(|n| turn(vec![call(&format!("c{n}"), "probe", json!({"k": "same"})), done(StopReason::ToolUse)])).collect();
    script.push(turn(vec![text("my own answer"), done(StopReason::EndTurn)]));
    let h = Harness::new(script);
    let output = finish(h.run(config(), vec![Arc::new(probe)], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "my own answer");
    assert_eq!(h.provider.requests().len(), 46);
}

/// A `Logged` tool that reads (`readOnlyHint`) or writes.
fn logged(name: &str, read_only: bool, log: &Arc<Mutex<Vec<String>>>, tick: &watch::Sender<usize>) -> Arc<dyn Tool> {
    let mut tool = Logged::new(name, log, tick);
    tool.spec.annotations.read_only_hint = read_only.then_some(true);
    Arc::new(tool)
}

/// A clean session's batch of four reads of one tool and argument shape starts all four while the reply still streams.
#[tokio::test]
async fn a_clean_batch_of_four_reads_starts_them_all_while_its_reply_streams() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let read = |id: &str, k: &str| call(id, "read", json!({ "k": k }));
    let h = Harness::new(vec![
        turn(vec![
            read("r1", "a"),
            read("r2", "b"),
            read("r3", "c"),
            read("r4", "d"),
            Step::Until(tick.subscribe(), 4, "all four reads to start before the reply ended"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![logged("read", true, &log, &tick)], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "fin");
}

/// Two unrelated failures are recorded, then a reply makes two calls of one tool and argument shape: neither failure is
/// the second call's and one earlier call cannot make a run of three, so no guard could answer it, and both calls start
/// while the reply streams, reads or writes alike.
#[tokio::test]
async fn calls_after_unrelated_failures_start_while_their_reply_streams() {
    for read_only in [true, false] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let (failures, _) = watch::channel(0usize);
        let mut probe = Logged::new("probe", &log, &failures);
        probe.fail = true;
        let failing = |id: &str, k: &str| turn(vec![call(id, "probe", json!({ "k": k })), done(StopReason::ToolUse)]);
        let touch = |id: &str, k: &str| call(id, "touch", json!({ "k": k }));
        let h = Harness::new(vec![
            failing("p1", "x"),
            failing("p2", "y"),
            turn(vec![
                touch("t1", "a"),
                touch("t2", "b"),
                Step::Until(tick.subscribe(), 2, "both calls to start before the reply ended"),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("fin"), done(StopReason::EndTurn)]),
        ]);
        let tools = vec![Arc::new(probe) as Arc<dyn Tool>, logged("touch", read_only, &log, &tick)];
        let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
        assert_eq!(output.response.content, "fin", "read_only={read_only}");
    }
}

/// `[probe, shell, scan, probe]` on a clean session: the shell and the scan record outcomes between the two probes, which
/// breaks any run the first probe could start, so no guard could answer the last one, a read or a write, and all four
/// start while the reply streams.
#[tokio::test]
async fn a_call_whose_run_the_calls_between_break_starts_while_its_reply_streams() {
    for read_only in [true, false] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let h = Harness::new(vec![
            turn(vec![
                call("c1", "probe", json!({ "k": "a" })),
                call("c2", "shell", json!({ "k": "s" })),
                call("c3", "scan", json!({ "k": "q" })),
                call("c4", "probe", json!({ "k": "b" })),
                Step::Until(tick.subscribe(), 4, "all four calls to start before the reply ended"),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("fin"), done(StopReason::EndTurn)]),
        ]);
        let tools = vec![logged("probe", read_only, &log, &tick), logged("shell", false, &log, &tick), logged("scan", true, &log, &tick)];
        let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
        assert_eq!(output.response.content, "fin", "read_only={read_only}");
    }
}

/// A capped turn (no early start) on a clean session: `[slow, a, b, c, d]`, reads of one tool. No state the unrecorded calls
/// can leave lets a guard answer the later ones, so all five run while the first is still running.
#[tokio::test]
async fn calls_no_guard_could_answer_start_while_an_earlier_call_still_runs() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let (open, gate) = watch::channel(false);
    let mut probe = Logged::new("probe", &log, &tick);
    probe.spec.annotations.read_only_hint = Some(true);
    probe.hold = Some(("slow".into(), gate));
    let mut reply: Vec<Step> = ["slow", "a", "b", "c", "d"].iter().enumerate().map(|(n, k)| call(&format!("c{n}"), "probe", json!({ "k": k }))).collect();
    reply.push(done(StopReason::ToolUse));
    let h = Harness::new(vec![turn(reply), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
    let run = tokio::spawn(finish(h.run(cfg, vec![Arc::new(probe)], vec![AgentMessage::user("go")])));
    let all_started = tokio::time::timeout(Duration::from_secs(30), tick.subscribe().wait_for(|n| *n >= 5)).await.is_ok();
    open.send_replace(true);
    run.await.unwrap();
    assert!(all_started, "the calls after the running one start beside it: {:?}", log.lock().unwrap());
}

/// A reply streams `[edit a.txt, read a.txt]`, the read only once the edit has settled: the write it reads behind is done, so
/// the read starts while the reply still streams, reads the edited file, and runs once.
#[tokio::test]
async fn a_read_streamed_after_the_write_before_it_settled_starts_at_once_and_runs_once() {
    struct File {
        spec: ToolSpec,
        written: Arc<std::sync::atomic::AtomicBool>,
        reads: watch::Sender<usize>,
    }
    #[async_trait]
    impl Tool for File {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            let body = if self.spec.name == "edit" {
                self.written.store(true, Ordering::Release);
                "edited"
            } else {
                self.reads.send_modify(|n| *n += 1);
                if self.written.load(Ordering::Acquire) { "post-write" } else { "pre-write" }
            };
            Ok(ToolOutput { parts: vec![ToolPart::Text(body.into())], ..ToolOutput::default() })
        }
    }
    let (reads, _) = watch::channel(0usize);
    let written = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let base = Harness::new(Vec::new());
    let observer = base.observer.clone();
    let settled = async move {
        while !observer.events().iter().any(|e| matches!(e, RunEvent::EarlyResult(m) if m.tool_call_id() == Some("e1"))) {
            observer.early_arrived.notified().await;
        }
    };
    let h = Harness {
        provider: Scripted::new(vec![
            turn(vec![
                call("e1", "edit", json!({ "file_path": "a.txt", "old_string": "x", "new_string": "y" })),
                Step::Wire(Box::pin(settled), "the edit to settle"),
                call("r1", "read", json!({ "file_path": "a.txt" })),
                Step::Until(reads.subscribe(), 1, "the read to start while the reply streams"),
                done(StopReason::ToolUse),
            ]),
            turn(vec![text("fin"), done(StopReason::EndTurn)]),
        ]),
        ..base
    };
    let spec = |name: &str, read_only: bool| {
        let mut spec = Echo::tool().spec().clone();
        spec.name = name.into();
        if !read_only {
            spec.annotations = ToolAnnotations::default();
        }
        spec
    };
    let tools: Vec<Arc<dyn Tool>> = vec![
        Arc::new(File { spec: spec("edit", false), written: written.clone(), reads: reads.clone() }),
        Arc::new(File { spec: spec("read", true), written, reads: reads.clone() }),
    ];
    let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let rows = dump(&output.transcript);
    assert!(rows.iter().any(|row| row == "tool#r1(Normal):post-write"), "{rows:?}");
    assert_eq!(*reads.borrow(), 1, "the read ran once");
}

/// A tool with writing calls of its own (`readOnlyHint` unset), as `worktree` and `todo` are. Its calls whose arguments name a
/// reading operation run beside each other, in a capped turn too; a read after a write of the tool, streamed or capped,
/// reads what the write left.
#[tokio::test]
async fn calls_that_read_by_their_arguments_run_together_and_after_the_write_before_them() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let (open, gate) = watch::channel(false);
    let mut worktree = Logged::new("worktree", &log, &tick);
    worktree.hold = Some(("v1".into(), gate));
    let view = |id: &str, repository: u64| call(id, "worktree", json!({ "action": "list", "repository": format!("r{repository}"), "k": id }));
    let h = Harness::new(vec![
        turn(vec![view("v1", 1), view("v2", 2), view("v3", 3), done(StopReason::ToolUse)]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let mut cfg = config();
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
    let run = tokio::spawn(finish(h.run(cfg, vec![Arc::new(worktree)], vec![AgentMessage::user("go")])));
    let together = tokio::time::timeout(Duration::from_secs(30), tick.subscribe().wait_for(|n| *n >= 3)).await.is_ok();
    open.send_replace(true);
    run.await.unwrap();
    assert!(together, "the views run beside the first: {:?}", log.lock().unwrap());

    struct Board {
        spec: ToolSpec,
        written: Arc<std::sync::atomic::AtomicBool>,
        hold: Option<Arc<tokio::sync::Notify>>,
    }
    #[async_trait]
    impl Tool for Board {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
            let body = if args["op"] == "view" {
                if self.written.load(Ordering::Acquire) { "post-write" } else { "pre-write" }
            } else {
                if let Some(hold) = &self.hold {
                    hold.notified().await;
                }
                self.written.store(true, Ordering::Release);
                "advanced"
            };
            Ok(ToolOutput { parts: vec![ToolPart::Text(body.into())], ..ToolOutput::default() })
        }
    }
    for limited in [false, true] {
        let hold = (!limited).then(|| Arc::new(tokio::sync::Notify::new()));
        let mut steps = vec![call("t1", "todo", json!({ "op": "advance" })), call("t2", "todo", json!({ "op": "view" }))];
        if let Some(release) = hold.clone() {
            steps.push(Step::Wire(
                Box::pin(async move {
                    release.notify_one();
                }),
                "release the write after streaming the read",
            ));
        }
        steps.push(done(StopReason::ToolUse));
        let h = Harness::new(vec![turn(steps), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
        let mut cfg = config();
        if limited {
            cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        }
        let mut spec = Echo::tool().spec().clone();
        spec.name = "todo".into();
        spec.annotations = ToolAnnotations::default();
        let board = Board { spec, written: Arc::new(std::sync::atomic::AtomicBool::new(false)), hold };
        let output = finish(h.run(cfg, vec![Arc::new(board)], vec![AgentMessage::user("go")])).await;
        let rows = dump(&output.transcript);
        assert!(rows.iter().any(|row| row == "tool#t2(Normal):post-write"), "limited={limited}: {rows:?}");
    }
}

/// A clean session's reply streams four edits of one argument shape, each of its own file, whose arguments the edit's
/// declared schema accepts: none can fail validation, so no state they leave lets the shape guard answer the next, and all
/// four start while the reply streams.
#[tokio::test]
async fn edits_of_one_shape_that_cannot_fail_validation_all_start_while_their_reply_streams() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let edit = |n: u32| call(&format!("e{n}"), "edit", json!({ "file_path": format!("f{n}.txt"), "k": format!("e{n}") }));
    let h = Harness::new(vec![
        turn(vec![
            edit(1),
            edit(2),
            edit(3),
            edit(4),
            Step::Until(tick.subscribe(), 4, "all four edits to start before the reply ended"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let output = finish(h.run(config(), vec![logged("edit", false, &log, &tick)], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "fin");
}

/// `load_tool`, `Skill` and `web_search` read no workspace file: a shell before them that still runs holds none of them back,
/// streamed or in a capped turn, and each runs once.
#[tokio::test]
async fn calls_that_read_no_workspace_file_run_beside_a_shell_before_them() {
    let readers = ["load_tool", "Skill", "web_search"];
    for limited in [false, true] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let (open, gate) = watch::channel(false);
        let mut shell = Logged::new("shell", &log, &tick);
        shell.hold = Some(("s".into(), gate));
        let mut reply = vec![call("s1", "shell", json!({ "command": "cargo build", "k": "s" }))];
        reply.extend(readers.iter().map(|name| call(&format!("{name}1"), name, json!({ "k": name }))));
        reply.push(done(StopReason::ToolUse));
        let h = Harness::new(vec![turn(reply), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
        let mut cfg = config();
        if limited {
            cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        }
        let mut tools: Vec<Arc<dyn Tool>> = vec![Arc::new(shell)];
        tools.extend(readers.iter().map(|name| logged(name, true, &log, &tick)));
        let run = tokio::spawn(finish(h.run(cfg, tools, vec![AgentMessage::user("go")])));
        let beside = tokio::time::timeout(Duration::from_secs(30), tick.subscribe().wait_for(|n| *n >= 4)).await.is_ok();
        open.send_replace(true);
        run.await.unwrap();
        let ran = log.lock().unwrap().clone();
        assert!(beside, "limited={limited}: the readers run while the shell does: {ran:?}");
        for name in readers {
            assert_eq!(ran.iter().filter(|line| **line == format!("start {name}:{name}")).count(), 1, "limited={limited}: {name} runs once: {ran:?}");
        }
    }
}

/// A `Logged` read that fails.
fn failing_read(name: &str, log: &Arc<Mutex<Vec<String>>>, tick: &watch::Sender<usize>) -> Arc<dyn Tool> {
    let mut tool = Logged::new(name, log, tick);
    tool.spec.annotations.read_only_hint = Some(true);
    tool.fail = true;
    Arc::new(tool)
}

/// A read that failed three times in earlier turns is refused by the repeat guard before its step begins: it is not started
/// while its reply streams, where the read beside it is.
#[tokio::test]
async fn a_read_the_repeat_guard_already_refuses_is_never_started() {
    let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
    let peek = |id: &str| call(id, "peek", json!({ "k": "x" }));
    let failing = |id: &str| turn(vec![peek(id), done(StopReason::ToolUse)]);
    let h = Harness::new(vec![
        failing("c1"),
        failing("c2"),
        failing("c3"),
        turn(vec![
            peek("c4"),
            call("c5", "scan", json!({ "k": "q" })),
            Step::Until(tick.subscribe(), 4, "a call of the step to start before the reply ended"),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let tools = vec![failing_read("peek", &log, &tick), logged("scan", true, &log, &tick)];
    let output = finish(h.run(config(), tools, vec![AgentMessage::user("go")])).await;
    let ran = log.lock().unwrap().clone();
    assert_eq!(ran.iter().filter(|line| *line == "start peek:x").count(), 3, "{ran:?}");
    let refused = output.transcript.iter().find(|m| m.tool_call_id() == Some("c4")).expect("the read is answered");
    assert!(refused.text().starts_with("[repeat-failure-guard] Identical normalized `peek` call failed 3 times"), "{}", refused.text());
}

/// Denies every call of `denied` on the session's surface.
struct DeniesOne;
#[async_trait]
impl ToolGate for DeniesOne {
    async fn check_call(&self, _call_id: &str, _call: &GateCall) -> GateDecision {
        GateDecision::Allow
    }
    fn pre_dispatch_deny(&self, call: &GateCall) -> Option<String> {
        (call.name == "denied").then(|| "Error: `denied` is off this surface.".to_owned())
    }
}

/// Two failures of a read are recorded and the next step repeats it twice with a denied call between, which records
/// nothing: once the first repeat's failure is in, the repeat guard answers the second. The guard did not refuse it before,
/// so it started while its reply streamed; the batch takes back what that run told and keeps the guard's answer for the
/// call, in the transcript and, when the turn is cancelled while a call beside it still runs, in what the interruption
/// recovers.
#[tokio::test]
async fn a_streamed_read_the_batch_answers_unrun_keeps_the_batch_s_answer() {
    for cancelled in [false, true] {
        let (log, (tick, _)) = (Arc::new(Mutex::new(Vec::new())), watch::channel(0usize));
        let peek = |id: &str| call(id, "peek", json!({ "k": "x" }));
        let failing = |id: &str| turn(vec![peek(id), done(StopReason::ToolUse)]);
        let mut step = vec![peek("c3"), call("c4", "denied", json!({ "k": "d" })), peek("c5")];
        if cancelled {
            step.push(call("c6", "hang", json!({})));
        }
        step.push(Step::Until(tick.subscribe(), 4, "both repeats to start before the reply ended"));
        step.push(done(StopReason::ToolUse));
        let mut h = Harness::new(vec![failing("c1"), failing("c2"), turn(step), turn(vec![text("fin"), done(StopReason::EndTurn)])]);
        h.gate = Arc::new(DeniesOne);
        let tools = vec![failing_read("peek", &log, &tick), logged("denied", false, &log, &tick), Hang::tool()];
        let run = h.run(config(), tools, vec![AgentMessage::user("go")]);
        let transcript = if cancelled {
            let task = tokio::spawn(run.run());
            let mut answered = h.observer.replacements.subscribe();
            tokio::time::timeout(Duration::from_secs(30), answered.wait_for(|n| *n >= 1))
                .await
                .expect("the batch answers the second repeat within 30 s")
                .expect("the observer lives");
            h.cancel.cancel();
            let failure = task.await.unwrap().expect_err("aborted");
            assert!(matches!(failure.error, AgentError::Aborted));
            mixdog_agent::interrupt::finalize_interrupted_turn(mixdog_agent::interrupt::Interrupted {
                transcript: failure.transcript,
                current_user_text: "go".into(),
                response_started: true,
                partial_assistant: String::new(),
                partial_reasoning: String::new(),
                observed_tool_calls: Vec::new(),
                observed_tool_results: h.observer.kept.lock().unwrap().clone(),
                phase: mixdog_agent::interrupt::Phase::Tools,
                reason: mixdog_agent::interrupt::AbortReason::UserCancel,
            })
            .transcript
        } else {
            finish(run).await.transcript
        };
        let ran = log.lock().unwrap().clone();
        assert_eq!(ran.iter().filter(|line| *line == "start peek:x").count(), 4, "cancelled={cancelled}: {ran:?}");
        assert!(!ran.iter().any(|line| line.starts_with("start denied")), "cancelled={cancelled}: {ran:?}");
        let answer = "[repeat-failure-guard] Identical normalized `peek` call failed 3 times";
        let replaced = h.observer.replaced.lock().unwrap().clone();
        assert!(
            matches!(replaced.as_slice(), [(id, Some(text))] if id == "c5" && text.starts_with(answer)),
            "cancelled={cancelled}: the streamed run's result is taken back for the guard's answer: {replaced:?}"
        );
        let row = transcript.iter().find(|m| m.tool_call_id() == Some("c5")).expect("the second repeat has a row");
        assert!(row.text().starts_with(answer), "cancelled={cancelled}: {}", row.text());
    }
}

// ---------------------------------------------------------------------------
// Arguments are coerced against the tool's own schema, a registry tool included
// ---------------------------------------------------------------------------

struct Office {
    spec: ToolSpec,
    received: Mutex<Vec<JsonValue>>,
}

#[async_trait]
impl Tool for Office {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        self.received.lock().unwrap().push(args);
        Ok(ToolOutput { parts: vec![ToolPart::Text("done".into())], ..ToolOutput::default() })
    }
}

struct OnlyRegistry(Arc<Office>);

impl mixdog_tools::policy::ToolResolver for OnlyRegistry {
    fn resolve(&self, _scope: Option<&str>, name: &str) -> Option<Arc<dyn Tool>> {
        (name == self.0.spec.name).then(|| self.0.clone() as Arc<dyn Tool>)
    }
}

#[tokio::test]
async fn a_registry_tool_the_session_does_not_offer_gets_its_arguments_coerced_to_its_own_schema() {
    let mut spec = Echo::tool().spec().clone();
    spec.name = "office".into();
    spec.input_schema = json!({"type": "object", "properties": {
        "count": {"type": "integer"}, "design": {"type": "object"}, "note": {"type": "string"}, "other": {"type": "integer"}
    }});
    let office = Arc::new(Office { spec, received: Mutex::new(Vec::new()) });
    let h = Harness::new(vec![
        turn(vec![
            call("c1", "office", json!({"count": "3", "design": "{\"a\":1}", "note": "{\"x\":1}", "other": "3.5"})),
            call("c2", "ghost", json!({"count": "3"})),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("fin"), done(StopReason::EndTurn)]),
    ]);
    let tools = ToolSet::new(Vec::new()).with_registry(Arc::new(OnlyRegistry(office.clone())), None);
    let run = Run::new(h.run_env(), h.cancel.clone(), h.provider.clone(), tools, h.tool_env(), config(), vec![AgentMessage::user("go")], RunCarry::default());
    let output = finish(run).await;
    assert_eq!(*office.received.lock().unwrap(), [json!({"count": 3, "design": {"a": 1}, "note": "{\"x\":1}", "other": "3.5"})]);
    let ghost = dump(&output.transcript).into_iter().find(|l| l.starts_with("tool#c2(")).unwrap();
    assert!(ghost.starts_with("tool#c2(Error)") && ghost.contains("ghost"), "{ghost}");
}

// ---------------------------------------------------------------------------
// An outage
// ---------------------------------------------------------------------------

fn unsent(fault: TransportFault) -> Attempt {
    Attempt::Reject(ProviderError::transport(fault, DeliveryState::NotSent))
}

/// The loop's own waits: the ones of 5 s and over (the provider row's are shorter).
fn laps(h: &Harness) -> Vec<Duration> {
    h.waiter.0.lock().unwrap().iter().copied().filter(|wait| *wait >= Duration::from_secs(5)).collect()
}

/// An unreachable network is not a provider fault: once the provider's own row (the first send and four retries) is spent the
/// loop replays on the connection row, 5, 10, 20 and 40 s then nine of 60 s (13 replays, about ten minutes of cover), and every
/// replay keeps the provider's spent row. The ladder ends with the connect failure itself.
#[tokio::test]
async fn an_unreachable_network_is_waited_out_on_the_connection_ladder_and_then_surfaces_as_itself() {
    for fault in [TransportFault::Connect { os_code: None }, TransportFault::Dns] {
        let h = Harness::with_policy((0..70).map(|_| unsent(fault.clone())).collect(), RetryPolicy::codex_default());
        let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the outage surfaces");
        assert!(matches!(&failure.error, AgentError::Provider(e) if e.transport == Some(fault.clone())), "{}", failure.error);
        assert_eq!(h.provider.requests().len(), 18, "{fault:?}: five provider attempts plus thirteen connection replays");
        let secs = |n: u64| Duration::from_secs(n);
        let mut ladder = vec![secs(5), secs(10), secs(20), secs(40)];
        ladder.extend(std::iter::repeat_n(secs(60), 9));
        assert_eq!(laps(&h), ladder, "{fault:?}");
    }
}

#[tokio::test]
async fn a_connection_reset_before_any_header_spends_the_provider_ladder_and_no_outage_lap() {
    let h = Harness::with_policy((0..8).map(|_| unsent(TransportFault::Reset)).collect(), RetryPolicy::codex_default());
    let failure = h.run(config(), vec![], vec![AgentMessage::user("go")]).run().await.expect_err("the reset surfaces");
    assert!(matches!(&failure.error, AgentError::Provider(e) if e.transport == Some(TransportFault::Reset)));
    assert!(laps(&h).is_empty(), "{:?}", h.waiter.0.lock().unwrap());
    assert_eq!(h.provider.requests().len(), 5, "the first send and the four retries of the request row");
}

// ---------------------------------------------------------------------------
// The cache-break guard
// ---------------------------------------------------------------------------

fn system(text: &str) -> AgentMessage {
    AgentMessage::new(Message::new(Role::System, Content::Text(text.into())))
}

/// A run over `messages` whose breaks are collected, carrying the guard of the run before it.
async fn guarded(
    model: &str,
    tools: Vec<Arc<dyn Tool>>,
    messages: Vec<AgentMessage>,
    guard: Option<mixdog_agent::prefix_guard::Snapshot>,
    script: Vec<Attempt>,
) -> (Result<RunOutput, mixdog_agent::RunFailure>, Vec<serde_json::Map<String, JsonValue>>, usize) {
    let mut h = Harness::new(script);
    let breaks = Arc::new(CacheBreaks::default());
    h.failures = Some(breaks.clone());
    let names = tools.iter().map(|t| t.spec().name.clone()).collect();
    let carry = RunCarry { prefix_guard: guard, ..RunCarry::default() };
    let run = Run::new(
        h.run_env(),
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(tools, names),
        h.tool_env(),
        RunConfig::new(ThreadId::from("t"), TurnId::from("r"), model),
        messages,
        carry,
    );
    let ended = run.run().await;
    let records = breaks.0.lock().unwrap().clone();
    (ended, records, h.provider.requests().len())
}

fn reply() -> Vec<Attempt> {
    vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]
}

#[tokio::test]
async fn a_history_that_shrank_since_the_last_send_is_traced_and_refused_before_anything_is_sent() {
    let first = vec![system("rules"), AgentMessage::user("one"), AgentMessage::assistant("a", Vec::new()), AgentMessage::user("two")];
    let (ended, breaks, _) = guarded("m", vec![], first, None, reply()).await;
    assert!(breaks.is_empty(), "the first send has nothing to compare with");
    let guard = ended.unwrap_or_else(|f| panic!("{}", f.error)).carry.prefix_guard;
    let (ended, breaks, sent) = guarded("m", vec![], vec![system("rules"), AgentMessage::user("one")], guard, reply()).await;
    assert!(matches!(ended.err().map(|f| f.error), Some(AgentError::PrefixMutation(_))));
    assert_eq!(sent, 0);
    assert_eq!((breaks[0]["classification"].as_str(), breaks[0]["reason"].as_str()), (Some("unexpected"), Some("history_shrink")));
}

#[tokio::test]
async fn a_model_or_tool_change_between_sends_is_an_intentional_break_and_the_send_goes_on() {
    let first = vec![system("rules"), AgentMessage::user("one")];
    let (ended, _, _) = guarded("m", vec![], first.clone(), None, reply()).await;
    let guard = ended.unwrap_or_else(|f| panic!("{}", f.error)).carry.prefix_guard;
    let (ended, breaks, sent) = guarded("other-model", vec![], first.clone(), guard.clone(), reply()).await;
    assert!(ended.is_ok());
    assert_eq!(sent, 1);
    assert_eq!((breaks[0]["classification"].as_str(), breaks[0]["reason"].as_str()), (Some("intentional"), Some("model_changed")));
    let (ended, breaks, _) = guarded("m", vec![Echo::tool()], first, guard, reply()).await;
    assert!(ended.is_ok());
    assert_eq!(breaks[0]["reason"].as_str(), Some("tool_schema_changed"));
}

struct FixedWire;

impl mixdog_ai::providers::openai::config::WireContext for FixedWire {
    fn request_id(&self) -> String {
        "0".repeat(32)
    }
    fn now_unix_ms(&self) -> u64 {
        0
    }
    fn turn_state(&self, _scope: &str, _turn_id: &str) -> Option<String> {
        None
    }
    fn var(&self, _name: &str) -> Option<String> {
        None
    }
}

/// The product's codec of each wire family, with the provider and the model a session of it runs under.
fn wire_families() -> Vec<(&'static str, &'static str, Arc<dyn WireCodec>)> {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
    use mixdog_ai::providers::google::codec::GoogleCodec;
    use mixdog_ai::providers::google::traits::CatalogGoogleTraits;
    use mixdog_ai::providers::openai::codec::OpenAiCodec;
    use mixdog_ai::providers::openai::config::{NoFacts, OpenAiConfig};
    let responses = OpenAiConfig::api_key(false, Arc::new(NoFacts), Arc::new(FixedWire));
    vec![
        ("anthropic", "claude-sonnet-4-5", Arc::new(AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(Arc::new(|_: &str| None))))),
        ("openai", "gpt-5", Arc::new(OpenAiCodec::new(responses, mixdog_core_api::domain::keepalive::TransportKind::Http1))),
        ("local", "local-model", mixdog_ai::providers::local::codec("http://127.0.0.1:9/v1")),
        ("gemini", "gemini-2.5-flash", Arc::new(GoogleCodec::gemini("https://generativelanguage.googleapis.com", Arc::new(CatalogGoogleTraits(Vec::new()))))),
    ]
}

/// A break the prefix guard finds is kept where it survives a restart, whether or not the cache-break trace is written:
/// on the session record, as the break the trace would have held, with the session's running total.
#[tokio::test]
async fn a_break_the_prefix_guard_finds_is_kept_on_the_session_record_with_its_running_total() {
    async fn turn_of(model: &str, tools: Vec<Arc<dyn Tool>>, carry: RunCarry) -> RunCarry {
        let h = Harness::new(reply());
        let names = tools.iter().map(|t| t.spec().name.clone()).collect();
        let cfg = RunConfig::new(ThreadId::from("t"), TurnId::from("r"), model);
        let messages = vec![system("rules"), AgentMessage::user("one")];
        let run = Run::new(h.run_env(), h.cancel.clone(), h.provider.clone(), ToolSet::with_builtins(tools, names), h.tool_env(), cfg, messages, carry);
        run.run().await.unwrap_or_else(|f| panic!("{}", f.error)).carry
    }
    let first = turn_of("m", vec![], RunCarry::default()).await;
    assert!(!first.to_saved().contains_key("providerPrefixEvents"), "a first request breaks nothing");
    let second = turn_of("m", vec![Echo::tool()], RunCarry { prefix_guard: first.prefix_guard.clone(), ..RunCarry::default() }).await;
    let saved = second.to_saved();
    let event = &saved["providerPrefixEvents"][0];
    assert_eq!((event["classification"].as_str(), event["reason"].as_str()), (Some("intentional"), Some("tool_schema_changed")));
    assert_eq!((event["requestPrefixChanged"].as_bool(), event["iteration"].as_u64()), (Some(true), Some(1)));
    assert!(event["at"].is_number() && event.get("sessionId").is_none(), "{event}");
    assert_eq!((saved["providerPrefixEvents"].as_array().map(Vec::len), saved["providerPrefixEventTotal"].as_u64()), (Some(1), Some(1)));
    // The record read back from its stored text, as a restarted daemon reads it: the count goes on from there.
    let stored: serde_json::Map<String, JsonValue> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let third = turn_of("other-model", vec![Echo::tool()], RunCarry { prefix_guard: second.prefix_guard.clone(), ..RunCarry::from_saved(&stored) }).await;
    let saved = third.to_saved();
    assert_eq!(saved["providerPrefixEvents"][0]["reason"], "model_changed");
    assert_eq!(saved["providerPrefixEventTotal"], 2);
    // A turn that breaks nothing leaves the record's events and total as they are.
    let stored: serde_json::Map<String, JsonValue> = serde_json::from_str(&serde_json::to_string(&saved).unwrap()).unwrap();
    let quiet = turn_of("other-model", vec![Echo::tool()], RunCarry { prefix_guard: third.prefix_guard.clone(), ..RunCarry::from_saved(&stored) }).await;
    assert!(!quiet.to_saved().contains_key("providerPrefixEvents"));
}

#[tokio::test]
async fn a_refused_image_is_not_replayed_so_no_rebaseline_is_traced() {
    let prompt = AgentMessage::user_content(Content::Parts(vec![ContentPart::Text("look".into(), None), ContentPart::Image(ImageSource::Url("u".into()))]));
    let script = vec![rejection(ErrorKind::ImageRejected, None), turn(vec![text("ok"), done(StopReason::EndTurn)])];
    let (ended, breaks, sent) = guarded("m", vec![], vec![system("rules"), prompt], None, script).await;
    assert!(ended.is_err(), "the rejection surfaces");
    assert_eq!(sent, 1);
    assert!(breaks.is_empty());
}

fn guard_options<'a>(intent: Option<&'a str>) -> GuardOptions<'a> {
    GuardOptions { provider: "anthropic", model: "m", intent, mutation_source: None }
}

fn tool(name: &str, deferred: bool) -> ToolDefinition {
    ToolDefinition { name: name.into(), description: format!("{name}."), input_schema: json!({"type": "object"}), defer_loading: deferred, freeform: None }
}

#[test]
fn the_guard_tells_a_rewritten_message_from_a_shrunk_history_and_a_compaction_accepts_both() {
    let m = |text: &str| Message::new(Role::User, Content::Text(text.into()));
    let before = snapshot::<JsonValue>(&[m("a"), m("b")], &[], &[], "anthropic", "m");
    let rewritten = snapshot::<JsonValue>(&[m("a"), m("changed")], &[], &[], "anthropic", "m");
    let shrunk = snapshot::<JsonValue>(&[m("a")], &[], &[], "anthropic", "m");
    let told = compare(Some(&before), &rewritten, &guard_options(None)).unwrap();
    assert_eq!((told["classification"].as_str(), told["reason"].as_str(), told["index"].as_u64()), (Some("unexpected"), Some("message_prefix"), Some(1)));
    let told = compare(Some(&before), &shrunk, &guard_options(None)).unwrap();
    assert_eq!((told["classification"].as_str(), told["reason"].as_str(), told["index"].as_u64()), (Some("unexpected"), Some("history_shrink"), Some(1)));
    let told = compare(Some(&before), &rewritten, &guard_options(Some("manual_compaction"))).unwrap();
    assert_eq!((told["classification"].as_str(), told["reason"].as_str()), (Some("intentional"), Some("manual_compaction")));
    assert!(compare(Some(&before), &before, &guard_options(None)).is_none(), "an unchanged request is no break");
    assert!(compare(None, &before, &guard_options(None)).is_none(), "the first request has nothing to compare with");
}

#[test]
fn a_changed_prefix_names_what_changed_and_an_anthropic_deferred_tool_does_not_move_it() {
    let base = snapshot::<JsonValue>(&[], &[tool("a", false)], &[], "anthropic", "m");
    let other_model = snapshot::<JsonValue>(&[], &[tool("a", false)], &[], "anthropic", "n");
    let other_provider = snapshot::<JsonValue>(&[], &[tool("a", false)], &[], "openai", "m");
    let more_tools = snapshot::<JsonValue>(&[], &[tool("a", false), tool("b", false)], &[], "anthropic", "m");
    let reason =
        |next: &mixdog_agent::prefix_guard::Snapshot| compare(Some(&base), next, &guard_options(None)).map(|t| t["reason"].as_str().unwrap().to_owned());
    assert_eq!(reason(&other_model).as_deref(), Some("model_changed"));
    assert_eq!(reason(&other_provider).as_deref(), Some("provider_changed"));
    assert_eq!(reason(&more_tools).as_deref(), Some("tool_schema_changed"));
    let deferred = snapshot::<JsonValue>(&[], &[tool("a", false), tool("d", true)], &[], "anthropic", "m");
    assert_eq!(base.request_prefix_hash, deferred.request_prefix_hash, "a deferred tool loads later without moving the cache");
    let kept_elsewhere = snapshot::<JsonValue>(&[], &[tool("a", false), tool("d", true)], &[], "openai", "m");
    assert_ne!(snapshot::<JsonValue>(&[], &[tool("a", false)], &[], "openai", "m").request_prefix_hash, kept_elsewhere.request_prefix_hash);
}

// ---------------------------------------------------------------------------
// The kept request and the warm
// ---------------------------------------------------------------------------

fn korean_lead() -> RuleTailReminder {
    RuleTailReminder {
        context: TailContext { provider: "anthropic".into(), language: Some(TailLanguage { id: "ko".into(), name: "Korean".into() }), role: TailRole::Lead },
        rules: crate::feature_rules::KOREAN_ON_OPUS,
    }
}

const REMINDER: &str = "<system-reminder>Write all user-facing text in Korean.</system-reminder>";

#[test]
fn what_the_store_keeps_of_a_send_is_the_request_before_its_tail_reminder() {
    let reminder = korean_lead().text("claude-opus-5-5");
    assert_eq!(reminder.as_deref(), Some(REMINDER));
    let messages = vec![Message::new(Role::System, Content::Text("rules".into())), Message::new(Role::User, Content::Text("hi".into()))];
    let sent = mixdog_agent::wire_request("claude-opus-5-5", RequestOptions::default(), messages.clone(), reminder.as_deref(), vec![tool("a", false)]);
    assert_eq!(sent.messages.len(), 3);
    assert_eq!(sent.messages[2].source, Some(MessageSource::TailReminder));
    let kept = mixdog_agent::without_tail_reminder(&sent);
    assert_eq!(kept.messages, messages);
    assert_eq!(kept.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a"]);
}

#[test]
fn a_cache_warm_replays_the_kept_messages_and_tools_with_the_reminder_of_its_moment_capped_at_one_token() {
    let messages = vec![Message::new(Role::User, Content::Text("hi".into()))];
    let kept = mixdog_agent::wire_request("claude-opus-5-5", RequestOptions::default(), messages.clone(), None, vec![tool("a", false)]);
    let warm = cache_warm_request(&mixdog_agent::with_tail_reminder(&kept, korean_lead().text("claude-opus-5-5").as_deref()));
    assert_eq!(warm.messages.len(), 2);
    assert_eq!(warm.messages[..1], messages[..]);
    assert_eq!(warm.messages[1].content, Content::Text(REMINDER.into()));
    assert_eq!(warm.messages[1].source, Some(MessageSource::TailReminder));
    assert_eq!(warm.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a"]);
    assert_eq!(warm.options.max_output_tokens_override, Some(1));
    // A model with no reminder is warmed with the messages alone, and a request with no tools sends none.
    let bare = mixdog_agent::wire_request("claude-sonnet-4-5", RequestOptions::default(), messages.clone(), None, Vec::new());
    let warm = cache_warm_request(&mixdog_agent::with_tail_reminder(&bare, korean_lead().text("claude-sonnet-4-5").as_deref()));
    assert_eq!(warm.messages, messages);
    assert!(warm.tools.is_empty());
}

// ---------------------------------------------------------------------------
// The text-only check
// ---------------------------------------------------------------------------

struct Files;

#[async_trait]
impl MediaText for Files {
    async fn prepare_pdf_text(&self, messages: Vec<Message>) -> Result<Vec<Message>, Box<ProviderError>> {
        Ok(messages)
    }
    async fn prepare_for_route(&self, messages: Vec<Message>, _: mixdog_core_api::domain::provider::MediaSupport) -> Result<Vec<Message>, Box<ProviderError>> {
        Ok(messages)
    }
    fn text_form(&self, part: &ContentPart) -> Result<Option<String>, Box<ProviderError>> {
        Ok(matches!(part, ContentPart::File { .. }).then(|| "file text".to_owned()))
    }
}

fn model(supports_tools: Option<bool>) -> TextOnlyModel {
    TextOnlyModel { name: "local".into(), supports_tools }
}

fn parts(parts: Vec<ContentPart>) -> Vec<Message> {
    vec![Message::new(Role::User, Content::Parts(parts))]
}

fn image() -> ContentPart {
    ContentPart::Image(ImageSource::Url("u".into()))
}

fn file() -> ContentPart {
    ContentPart::File {
        source: mixdog_core_api::domain::provider::BinarySource::Base64("eA==".into()),
        mime_type: "text/plain".into(),
        filename: None,
        text: None,
    }
}

#[test]
fn an_image_is_never_replaced_by_text_and_the_text_around_it_stays() {
    // The text-only projection leaves the image in place: the route it takes sends the omission text in its place.
    let sent = assert_text_only_input(&model(None), &Files, parts(vec![ContentPart::Text("see".into(), None), image()]), false, false).unwrap();
    assert_eq!(sent[0].content, Content::Parts(vec![ContentPart::Text("see".into(), None), image()]));
}

#[test]
fn a_stored_image_reference_is_left_for_the_route_and_a_file_with_a_text_form_is_input() {
    let stored = ContentPart::File {
        source: mixdog_core_api::domain::provider::BinarySource::AttachmentRef("a".repeat(64)),
        mime_type: "image/png".into(),
        filename: None,
        text: None,
    };
    let sent = assert_text_only_input(&model(None), &Files, parts(vec![stored.clone()]), false, false).unwrap();
    assert_eq!(sent[0].content, Content::Parts(vec![stored]));
    let sent = assert_text_only_input(&model(None), &Files, parts(vec![file()]), false, false).unwrap();
    assert_eq!(sent[0].content, Content::Parts(vec![ContentPart::Text("file text".into(), None)]));
}

#[test]
fn tools_on_a_model_that_cannot_use_them_and_an_effort_setting_are_refused_unsent() {
    let plain = || parts(vec![ContentPart::Text("hi".into(), None)]);
    let error = assert_text_only_input(&model(Some(false)), &Files, plain(), true, false).unwrap_err();
    assert_eq!(error.message, "[local-provider] local does not support the requested tool interface. Choose a tool-capable model.");
    assert!(assert_text_only_input(&model(None), &Files, plain(), true, false).is_ok(), "a model that does not say is tried");
    assert!(assert_text_only_input(&model(Some(true)), &Files, plain(), true, false).is_ok());
    let error = assert_text_only_input(&model(None), &Files, plain(), false, true).unwrap_err();
    assert_eq!(error.message, "[local-provider] reasoning-level controls are not configured for this model; remove the setting or choose another provider.");
}

// ---------------------------------------------------------------------------
// A spawn that pins its model
// ---------------------------------------------------------------------------

/// What the spawn resolves to for `args`, for an agent `worker` whose own route is `openai` / `gpt-5` at medium effort.
fn pinned(args: JsonValue) -> Result<(JsonValue, JsonValue), String> {
    let config = json!({ "presets": [{ "id": "mine", "provider": "openai", "model": "gpt-x" }] });
    let own = json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" });
    let mut args = args;
    args["agent"] = json!("worker");
    mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset(config.as_object().unwrap(), &args, &[own])
        .map(|spawn| (spawn.preset_name, spawn.preset))
}

#[test]
fn a_spawn_that_names_another_model_runs_on_it_alone_with_the_pickers_defaults_under_the_callers_asks() {
    let defaults = json!({ "effort": "high", "fast": true });
    let (name, preset) = pinned(json!({ "provider": "anthropic", "model": "opus", "modelDefaults": defaults })).unwrap();
    assert_eq!(name, "__direct__");
    assert_eq!(
        (&preset["id"], &preset["provider"], &preset["model"], &preset["effort"], &preset["fast"]),
        (&json!("__direct__"), &json!("anthropic"), &json!("opus"), &json!("high"), &json!(true))
    );
    assert!(preset.get("fallbacks").is_none() && preset.get("fallbackSource").is_none(), "the named model answers or the failure is the answer");
    let (_, asked) = pinned(json!({ "provider": "anthropic", "model": "opus", "modelDefaults": defaults, "effort": "low", "fast": false })).unwrap();
    assert_eq!((&asked["effort"], &asked["fast"]), (&json!("low"), &json!(false)));
    let (_, plain) = pinned(json!({ "provider": "anthropic", "model": "opus" })).unwrap();
    assert!(plain.get("effort").is_none());
    assert_eq!(plain["fast"], false);
    let (_, no_auto) = pinned(json!({ "provider": "anthropic", "model": "opus", "effortAuto": false })).unwrap();
    assert_eq!(no_auto["effortAuto"], false);
}

#[test]
fn a_pin_on_the_agents_own_model_keeps_the_agents_effort_unless_the_model_does_not_offer_it() {
    let (_, own) = pinned(json!({ "provider": "openai", "model": "gpt-5" })).unwrap();
    assert_eq!((&own["id"], &own["effort"]), (&json!("__direct__"), &json!("medium")), "a direct identity that keeps the agent's own effort");
    assert!(own.get("fallbackSource").is_none());
    let offered = json!({ "efforts": ["low", "high"], "effort": "high" });
    let (_, held) = pinned(json!({ "provider": "openai", "model": "gpt-5", "modelDefaults": offered })).unwrap();
    assert_eq!(held["effort"], "high", "medium is not offered: the model's default stands in");
    let (_, asked) = pinned(json!({ "provider": "openai", "model": "gpt-5", "effort": "low", "modelDefaults": offered })).unwrap();
    assert_eq!(asked["effort"], "low");
}

#[test]
fn a_pin_on_manual_thinking_claude_keeps_explicit_effort_and_honors_provider_effort() {
    let config = json!({
        "providers": {
            "xai": { "reasoningEffort": "low" }
        },
        "presets": [{ "id": "mine", "provider": "openai", "model": "gpt-x" }]
    });
    let own = json!({ "provider": "anthropic", "model": "claude-sonnet-4-5", "effort": "low" });
    let manual_defaults = json!({ "effort": null, "fast": false, "efforts": [] });

    // Direct pin onto manual-thinking Sonnet 4.5 with explicit `low` keeps `low`.
    let spawn_direct = mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset(
        config.as_object().unwrap(),
        &json!({ "agent": "worker", "provider": "anthropic", "model": "claude-sonnet-4-5", "effort": "low", "modelDefaults": manual_defaults }),
        &[json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })],
    )
    .unwrap();
    assert_eq!(spawn_direct.preset["effort"], "low");

    // Pin matching the agent's own manual-thinking Sonnet 4.5 route keeps `low` even when `efforts` is empty.
    let spawn_own = mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset(
        config.as_object().unwrap(),
        &json!({ "agent": "worker", "provider": "anthropic", "model": "claude-sonnet-4-5", "modelDefaults": manual_defaults }),
        &[own],
    )
    .unwrap();
    assert_eq!(spawn_own.preset["effort"], "low");

    // Fallback defaults honor providers.<id>.reasoningEffort instead of forcing high on effort-capable models.
    let xai_fallback = json!({ "effort": "high", "effortFromFallback": true, "fast": false, "efforts": ["low", "high"] });
    let spawn_xai = mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset(
        config.as_object().unwrap(),
        &json!({ "agent": "worker", "provider": "xai", "model": "grok-4.3", "modelDefaults": xai_fallback }),
        &[json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })],
    )
    .unwrap();
    assert_eq!(spawn_xai.preset["effort"], "low");

    // A model whose core resolver returns None (e.g. grok-4 rejects reasoning_effort) must omit effort instead of falling back to high.
    let spawn_xai_no_effort = mixdog_agent::agent_tool::flow::preset::resolve_agent_spawn_preset(
        config.as_object().unwrap(),
        &json!({ "agent": "worker", "provider": "xai", "model": "grok-4", "modelDefaults": xai_fallback }),
        &[json!({ "provider": "openai", "model": "gpt-5", "effort": "medium" })],
    )
    .unwrap();
    assert!(spawn_xai_no_effort.preset.get("effort").is_none());
}

#[test]
fn a_pin_keeps_the_presets_name_when_one_is_given_and_half_a_pin_is_no_pin() {
    let (name, preset) = pinned(json!({ "provider": "anthropic", "model": "opus", "preset": "mine" })).unwrap();
    assert_eq!((name, &preset["id"]), (json!("mine"), &json!("__direct__")));
    let (name, preset) = pinned(json!({ "provider": "anthropic" })).unwrap();
    assert_eq!(
        (name, &preset["id"], &preset["model"]),
        (json!("AGENT WORKER"), &json!("agent-worker"), &json!("gpt-5")),
        "a provider without a model runs on the agent's route"
    );
}

// ---------------------------------------------------------------------------
// A cache miss told by the reported usage
// ---------------------------------------------------------------------------

async fn cache_reads(provider: &str, read: u64) -> Vec<serde_json::Map<String, JsonValue>> {
    let usage = |read: u64, write: u64| {
        let served = mixdog_core_api::domain::provider::AccountRouting { provider: provider.to_owned(), account_id: "acct".into(), session_account_id: None };
        let raw = json!({ "input_tokens": 10, "cache_read_input_tokens": read, "cache_creation_input_tokens": write });
        [
            Step::Event(StreamEvent::AccountRouting(served)),
            Step::Event(StreamEvent::Usage(mixdog_core_api::domain::provider::Usage {
                input_tokens: 10,
                cache_read_tokens: read,
                cache_write_tokens: write,
                raw: Some(raw),
                ..Default::default()
            })),
        ]
    };
    // The session header the host passes: the provider the run is seated on, and its cache policy.
    let mut header = serde_json::Map::new();
    header.insert("provider".into(), json!(provider));
    header.insert("providerCacheOpts".into(), json!({ "cacheStrategy": { "messages": "5m" } }));
    let mut messages = vec![system("rules"), AgentMessage::user("one")];
    let mut guard = None;
    let mut traced = Vec::new();
    for (reply, step) in [(usage(0, 10_000), "first"), (usage(read, 0), "second")] {
        let steps = reply.into_iter().chain([text(step), done(StopReason::EndTurn)]).collect();
        let scripted = Arc::new(Scripted { id: ProviderId::from(provider), ..Arc::into_inner(Scripted::new(vec![turn(steps)])).expect("one owner") });
        let mut h = Harness { provider: scripted, ..Harness::new(Vec::new()) };
        let breaks = Arc::new(CacheBreaks::default());
        h.failures = Some(breaks.clone());
        let carry = RunCarry { prefix_guard: guard.take(), ..RunCarry::from_saved(&header) };
        let run = Run::new(
            h.run_env(),
            h.cancel.clone(),
            h.provider.clone(),
            ToolSet::with_builtins(Vec::new(), Vec::new()),
            h.tool_env(),
            config(),
            messages.clone(),
            carry,
        );
        let output = finish(run).await;
        header.extend(output.carry.to_saved());
        // The host saves the time of the send beside the carry.
        header.insert("lastProviderSendAt".into(), json!(h.clock.0.load(Ordering::SeqCst)));
        guard = output.carry.prefix_guard.clone();
        messages = output.transcript;
        messages.push(AgentMessage::assistant(step, Vec::new()));
        messages.push(AgentMessage::user("next"));
        traced = breaks.0.lock().unwrap().clone();
    }
    traced
}

#[tokio::test]
async fn a_send_that_reads_far_less_of_the_cache_than_the_last_one_held_is_traced_as_an_actual_miss() {
    let breaks = cache_reads("anthropic", 1_000).await;
    assert_eq!(breaks.len(), 1);
    let miss = &breaks[0];
    assert_eq!(
        (miss["classification"].as_str(), miss["reason"].as_str(), miss["source"].as_str()),
        (Some("unexpected"), Some("actual_cache_miss"), Some("provider_usage"))
    );
    assert_eq!((miss["cachedTokens"].as_u64(), miss["previousCachedPrefixTokens"].as_u64()), (Some(1_000), Some(10_000)));
    assert_eq!(miss["actualCacheMiss"], true);
}

/// The provider's own record of a turn that made `ids`' calls, as each wire's decoder stores it (`providerReplay`), with a
/// mark only that record carries; `None` for a wire that records none.
fn recorded_turn(provider: &str, ids: &[&str]) -> Option<(JsonValue, &'static str)> {
    let items = match provider {
        "anthropic" => {
            let mut blocks = vec![json!({ "type": "thinking", "thinking": "hm", "signature": "sig-1" })];
            blocks.extend(ids.iter().map(|id| json!({ "type": "tool_use", "id": id, "name": "echo", "input": { "n": 1 } })));
            (json!({ "version": 1, "provider": "anthropic", "items": blocks }), "sig-1")
        }
        "openai" => {
            // The arguments as the provider spelled them: a call rebuilt from the row's own list spells them without the space.
            let calls: Vec<JsonValue> =
                ids.iter().map(|id| json!({ "type": "function_call", "call_id": id, "name": "echo", "arguments": "{\"n\": 1}" })).collect();
            (json!({ "version": 1, "provider": "openai-responses", "items": calls }), "{\\\"n\\\": 1}")
        }
        "gemini" => {
            let parts: Vec<JsonValue> =
                ids.iter().map(|id| json!({ "functionCall": { "name": "echo", "args": { "n": 1 }, "id": id }, "thoughtSignature": "sig-1" })).collect();
            (json!({ "version": 1, "provider": "gemini", "items": { "parts": parts } }), "sig-1")
        }
        _ => return None,
    };
    Some(items)
}

/// A tool call no row answers goes out as the same bytes before the transcript repair stores a result for it and after,
/// on each wire, for a turn stored as its calls alone and for one that carries the provider's own record of it: alone in
/// its step, behind an answered call and ahead of one, two in one step, one in an earlier turn with one in the newest
/// step, with and without text after it.
#[test]
fn an_open_call_is_the_same_bytes_on_each_wire_before_and_after_the_repair_stores_its_result() {
    let row = |row: JsonValue| mixdog_agent::message_row::message_of_owned(row).unwrap_or_else(|(error, _)| panic!("{error}"));
    let result = |id: &str| row(json!({ "role": "tool", "toolCallId": id, "content": format!("done {id}") }));
    for (provider, model, codec) in wire_families() {
        for recorded in [false, true] {
            let mark = recorded_turn(provider, &[]).filter(|_| recorded).map(|(_, mark)| mark);
            if recorded && mark.is_none() {
                continue;
            }
            let calls = |ids: &[&str]| {
                let calls: Vec<JsonValue> = ids.iter().map(|id| json!({ "id": id, "name": "echo", "arguments": { "n": 1 } })).collect();
                let mut turn = json!({ "role": "assistant", "content": "", "toolCalls": calls });
                if recorded && let Some((replay, _)) = recorded_turn(provider, ids) {
                    turn["providerReplay"] = replay;
                }
                row(turn)
            };
            let (go, next) = (AgentMessage::user("go"), AgentMessage::user("next"));
            let histories = [
                (1, vec![go.clone(), calls(&["call_1"]), next.clone()]),
                (1, vec![go.clone(), calls(&["call_1", "call_2"]), result("call_1"), next.clone()]),
                (1, vec![go.clone(), calls(&["call_1", "call_2"]), result("call_2"), next.clone()]),
                (1, vec![go.clone(), calls(&["call_1"])]),
                (2, vec![go.clone(), calls(&["call_1", "call_2"]), next.clone()]),
                (2, vec![go.clone(), calls(&["call_1"]), next.clone(), calls(&["call_2"])]),
            ];
            for (case, (open, history)) in histories.iter().enumerate() {
                let body = |messages: &[AgentMessage]| -> JsonValue {
                    let request = ModelRequest {
                        model: model.into(),
                        messages: mixdog_agent::project::project_for_wire(messages),
                        tools: Vec::new(),
                        options: RequestOptions::default(),
                    };
                    serde_json::from_slice(&codec.encode(&request).expect("the request encodes").body).expect("a JSON body")
                };
                let before = body(history);
                if let Some(mark) = mark {
                    assert!(before.to_string().contains(mark), "{provider} case {case}: the turn goes out as the provider recorded it: {before}");
                }
                let mut repaired = history.clone();
                assert!(mixdog_agent::repair::repair_before_send(&mut repaired), "{provider} case {case}: the repair stores the missing result");
                assert_eq!(repaired.len(), history.len() + open, "{provider} case {case}");
                assert_eq!(body(&repaired), before, "{provider} case {case}, recorded turn: {recorded}");
            }
        }
    }
}

/// A prompt a person typed, read back from the row its submission stored (`meta.transcript.typed`).
fn typed(text: &str) -> AgentMessage {
    mixdog_agent::message_row::message_of(&json!({ "role": "user", "content": text, "meta": { "transcript": { "typed": true } } })).expect("the row decodes")
}

/// The history of a request sent after a batch of `todo`, `Skill`, `grep` and `shell` (with the skill body the `Skill` result
/// delivered when `skill`), and the rows a stop for `reason` cut while it was on the wire leaves of that turn, closed as the
/// session closes it: rows written, and the row the request ended with stamped as its sent tail.
fn cut_after_batch(skill: bool, reason: mixdog_agent::interrupt::AbortReason) -> (Vec<AgentMessage>, Vec<AgentMessage>) {
    use mixdog_agent::interrupt::{Interrupted, Phase, finalize_interrupted_turn, mark_sent_request_tail};
    let names = ["todo", "Skill", "grep", "shell"];
    let calls = names.iter().enumerate().map(|(i, name)| ToolCall { id: format!("call_{i}"), name: (*name).into(), arguments: json!({}), native_type: None });
    let mut sent = vec![typed("go"), AgentMessage::assistant("", calls.collect())];
    sent.extend(names.iter().enumerate().map(|(i, name)| AgentMessage::tool_text(format!("call_{i}"), format!("{name} done"), ToolKind::Normal)));
    if skill {
        sent.push(AgentMessage::sourced(Source::Skill, "<skill>\n<name>demo</name>\nFollow the steps.\n</skill>"));
    }
    let finalized = finalize_interrupted_turn(Interrupted {
        transcript: sent.clone(),
        current_user_text: "go".into(),
        response_started: true,
        partial_assistant: String::new(),
        partial_reasoning: String::new(),
        observed_tool_calls: Vec::new(),
        observed_tool_results: Vec::new(),
        phase: Phase::Streaming,
        reason,
    });
    let rows = finalized
        .transcript
        .iter()
        .enumerate()
        .map(|(index, message)| {
            let mut row = mixdog_agent::message_row::row_of(message);
            if finalized.sent_request_tail == Some(index) {
                mark_sent_request_tail(&mut row);
            }
            mixdog_agent::message_row::message_of(&row).expect("the row decodes")
        })
        .collect();
    (sent, rows)
}

/// What the model reads after the last call of a `provider` request body: the text of each tool output, and the user
/// side's text, one entry per message (Anthropic reads its consecutive user messages and their text blocks as one run).
fn read_after_calls(provider: &str, body: &JsonValue) -> (Vec<String>, Vec<String>) {
    let joined = |value: &JsonValue| -> String {
        match value {
            JsonValue::String(text) => text.clone(),
            JsonValue::Array(parts) => parts.iter().filter_map(|part| part["text"].as_str()).collect(),
            _ => String::new(),
        }
    };
    let after = |items: &JsonValue, last_call: &dyn Fn(&JsonValue) -> bool| -> Vec<JsonValue> {
        let items = items.as_array().expect("the body's items");
        items[items.iter().rposition(last_call).map_or(0, |at| at + 1)..].to_vec()
    };
    let (mut outputs, mut users) = (Vec::new(), Vec::new());
    match provider {
        "anthropic" => {
            let mut run = String::new();
            for message in after(&body["messages"], &|m| m["role"] == "assistant") {
                match &message["content"] {
                    JsonValue::Array(blocks) => {
                        for block in blocks {
                            match block["type"].as_str() {
                                Some("tool_result") => outputs.push(joined(&block["content"])),
                                Some("text") => run.push_str(block["text"].as_str().unwrap_or_default()),
                                _ => {}
                            }
                        }
                    }
                    content => run.push_str(&joined(content)),
                }
            }
            users.push(run);
        }
        "openai" => {
            for item in after(&body["input"], &|i| i["type"] == "function_call" || i["role"] == "assistant") {
                if item["type"] == "function_call_output" {
                    outputs.push(joined(&item["output"]));
                } else if item["role"] == "user" {
                    users.push(joined(&item["content"]));
                }
            }
        }
        "gemini" => {
            for content in after(&body["contents"], &|c| c["role"] == "model") {
                let parts = content["parts"].as_array().cloned().unwrap_or_default();
                for part in parts.iter().filter_map(|p| p.get("functionResponse")) {
                    outputs.push(joined(part["response"].get("result").or(part["response"].get("error")).unwrap_or(&JsonValue::Null)));
                }
                let text: String = parts.iter().filter_map(|p| p["text"].as_str()).collect();
                if !text.is_empty() {
                    users.push(text);
                }
            }
        }
        _ => {
            for message in after(&body["messages"], &|m| m["role"] == "assistant") {
                match message["role"].as_str() {
                    Some("tool") => outputs.push(joined(&message["content"])),
                    Some("user") => users.push(joined(&message["content"])),
                    _ => {}
                }
            }
        }
    }
    (outputs, users)
}

/// `next` opens with every message, and every content block of the last one, that `cut` sent, each serialized to the same
/// bytes. Only a cache breakpoint may move: each request marks its own last block, and the provider matches the cached prefix
/// by its content. Anthropic carries what follows a cut tool result in that result's message, after its blocks.
fn resends_as_sent(provider: &str, cut: &JsonValue, next: &JsonValue) -> bool {
    fn unmarked(value: &JsonValue) -> JsonValue {
        match value {
            JsonValue::Object(map) => JsonValue::Object(map.iter().filter(|(key, _)| *key != "cache_control").map(|(k, v)| (k.clone(), unmarked(v))).collect()),
            JsonValue::Array(items) => JsonValue::Array(items.iter().map(unmarked).collect()),
            other => other.clone(),
        }
    }
    let bytes = |value: &JsonValue| serde_json::to_string(&unmarked(value)).expect("serializes");
    let key = match provider {
        "openai" => "input",
        "gemini" => "contents",
        _ => "messages",
    };
    let (Some(cut), Some(next)) = (cut[key].as_array(), next[key].as_array()) else { return false };
    let Some((last, before)) = cut.split_last() else { return true };
    let Some(now) = next.get(before.len()) else { return false };
    if before.iter().zip(next).any(|(was, now)| bytes(was) != bytes(now)) {
        return false;
    }
    if bytes(now) == bytes(last) {
        return true;
    }
    let (Some(was_blocks), Some(now_blocks)) = (last["content"].as_array(), now["content"].as_array()) else { return false };
    let without_content = |message: &JsonValue| {
        let mut message = message.clone();
        message["content"] = JsonValue::Null;
        bytes(&message)
    };
    without_content(last) == without_content(now)
        && was_blocks.len() <= now_blocks.len()
        && was_blocks.iter().zip(now_blocks).all(|(was, now)| bytes(was) == bytes(now))
}

/// Regression (#417). Two messages a user sends while a batch is on its way to the model each take the turn over: the first
/// turn's prompt is left unanswered and the next turn opens on the second. Each reaches every wire as the user's own words,
/// outside every tool output (the first sat inside the last one, after the `Skill` result's body, when the batch had one)
/// and apart from each other (Anthropic ran the two together). A Stop instead closes the turn with its line, and the next
/// prompt opens apart from that line. Either way the cut request is sent again as it was, its stamped tail row a skill body
/// or not, so the cache it wrote is read.
#[test]
fn messages_sent_while_a_batch_was_on_the_wire_reach_each_wire_as_the_users_own_words() {
    use mixdog_agent::interrupt::{AbortReason, Interrupted, Phase, finalize_interrupted_turn};
    const SECOND: &str = "그거 말고 이거 먼저";
    for (provider, model, codec) in wire_families() {
        let body = |messages: &[AgentMessage]| -> JsonValue {
            let request = ModelRequest {
                model: model.into(),
                messages: mixdog_agent::project::project_for_wire(messages),
                tools: Vec::new(),
                options: RequestOptions::default(),
            };
            serde_json::from_slice(&codec.encode(&request).expect("the request encodes").body).expect("a JSON body")
        };
        for skill in [true, false] {
            let (sent, mut taken_over) = cut_after_batch(skill, AbortReason::Interrupt);
            taken_over.push(typed("?"));
            let mut next = finalize_interrupted_turn(Interrupted {
                transcript: taken_over,
                current_user_text: "?".into(),
                response_started: false,
                partial_assistant: String::new(),
                partial_reasoning: String::new(),
                observed_tool_calls: Vec::new(),
                observed_tool_results: Vec::new(),
                phase: Phase::Streaming,
                reason: AbortReason::Interrupt,
            })
            .transcript;
            next.push(typed(SECOND));
            let next = body(&next);
            let (outputs, users) = read_after_calls(provider, &next);
            assert!(outputs.iter().all(|output| !output.contains('?') && !output.contains(SECOND)), "{provider}, skill {skill}: {outputs:?}");
            let own: Vec<String> = if provider == "anthropic" { vec![format!("?\n\n{SECOND}")] } else { vec!["?".into(), SECOND.into()] };
            assert!(users.ends_with(&own), "{provider}, skill {skill}: {users:?}");
            assert!(resends_as_sent(provider, &body(&sent), &next), "{provider}, skill {skill}: {next}");

            let (sent, mut stopped) = cut_after_batch(skill, AbortReason::UserCancel);
            stopped.push(typed("next"));
            let next = body(&stopped);
            let (outputs, users) = read_after_calls(provider, &next);
            assert!(outputs.iter().all(|output| !output.contains("interrupted") && !output.contains("next")), "{provider}, skill {skill}: {outputs:?}");
            // The line is the runtime's, in its envelope; the prompt after it is a paragraph of its own (Anthropic) or a
            // message of its own (every other wire).
            let line = "<mixdog-runtime kind=\"runtime-control\">\n[Request interrupted by user]\n</mixdog-runtime>";
            let own: Vec<String> = if provider == "anthropic" { vec![format!("{line}\n\nnext")] } else { vec![line.into(), "next".into()] };
            assert!(users.ends_with(&own), "{provider}, skill {skill}: {users:?}");
            assert!(resends_as_sent(provider, &body(&sent), &next), "{provider}, skill {skill}: {next}");
        }
    }
}

/// Regression (#417 review): text a person typed is the user's words by its submission's record, whatever it looks like;
/// the same text written by the runtime (a skill body, a reference listing) is runtime context. Typed after a tool batch, as
/// a prompt or steered into the turn, it reaches every wire verbatim and outside every tool output; written by the runtime it
/// goes as wrapped context.
#[test]
fn text_a_person_typed_is_their_words_whatever_it_looks_like() {
    use mixdog_agent::interrupt::AbortReason;
    let steered = |text: &str| {
        let entry = SteerEntry {
            content: Content::Text(text.into()),
            text: None,
            ids: vec!["q1".into()],
            submitted_at: None,
            message_id: None,
            originals_missing: 0,
            transcript_meta: Some(json!({ "typed": true })),
            mode: SteerMode::Prompt,
            execution: None,
        };
        let (message, _) = mixdog_agent::steer::inject(mixdog_agent::steer::normalize(&entry).expect("a prompt"), DrainStage::PreSend, 0, || "m1".into());
        mixdog_agent::message_row::message_of(&mixdog_agent::message_row::row_of(&message)).expect("the row decodes")
    };
    // After a batch the next request carries as the provider has not seen it yet, and after one a cut request already carried.
    let (unsent, cut) = cut_after_batch(false, AbortReason::Interrupt);
    for (provider, model, codec) in wire_families() {
        for history in [&unsent, &cut] {
            let read = |last: AgentMessage| {
                let messages = mixdog_agent::project::project_for_wire(&[history.clone(), vec![last]].concat());
                let request = ModelRequest { model: model.into(), messages, tools: Vec::new(), options: RequestOptions::default() };
                read_after_calls(provider, &serde_json::from_slice(&codec.encode(&request).expect("the request encodes").body).expect("a JSON body"))
            };
            for text in ["<skill>\n<name>demo</name>\nSteps.\n</skill>", "Reference files: notes.md"] {
                for (person, mid_turn) in [(typed(text), false), (steered(text), true)] {
                    let (outputs, users) = read(person);
                    assert!(outputs.iter().all(|output| !output.contains(text)), "{provider}: {outputs:?}");
                    let last = users.last().map(String::as_str).unwrap_or_default();
                    if mid_turn {
                        assert!(
                            last.starts_with("<mixdog-runtime kind=\"steering\">") && last.ends_with(&format!("</mixdog-runtime>\n\n{text}")),
                            "{provider}: {last}"
                        );
                    } else {
                        assert_eq!(last, text, "{provider}");
                    }
                }
                let wrapped = format!("<mixdog-runtime kind=\"context-attachment\">\n{text}\n</mixdog-runtime>");
                for runtime in [AgentMessage::user(text), AgentMessage::sourced(Source::Skill, text)] {
                    let (outputs, users) = read(runtime);
                    assert!(!users.iter().any(|user| user == text), "{provider}: {users:?}");
                    assert!(outputs.iter().chain(&users).any(|shown| shown.contains(&wrapped)), "{provider}: {outputs:?} {users:?}");
                }
            }
        }
    }
}

/// Rows of a transcript v1.5.0 stored, none with the `typed` record: a first prompt that reads as runtime context, two
/// prompts in a row, a prompt after a tool result its request had not carried, a prompt and a steered message, and two
/// prompts after a tool result a cut request had carried.
const V1_5_0_ROWS: &str = r#"[
  { "role": "user", "content": "Reference files: notes.md" },
  { "role": "user", "content": "look at the build" },
  { "role": "assistant", "content": "", "toolCalls": [{ "id": "call_1", "name": "grep", "arguments": {} }], "stopReason": "tool_use" },
  { "role": "tool", "content": "grep done", "toolCallId": "call_1", "toolKind": "normal" },
  { "role": "user", "content": "and the tests" },
  { "role": "assistant", "content": "Both pass." },
  { "role": "user", "content": "ship it" },
  { "role": "user", "content": "after lunch", "meta": { "source": "steering" } },
  { "role": "assistant", "content": "", "toolCalls": [{ "id": "call_2", "name": "shell", "arguments": {} }], "stopReason": "tool_use" },
  { "role": "tool", "content": "built", "toolCallId": "call_2", "toolKind": "normal", "meta": { "sentRequestTail": true } },
  { "role": "user", "content": "?" },
  { "role": "user", "content": "wait" },
  { "role": "assistant", "content": "Okay." }
]"#;

/// The Anthropic `messages` the `v1.5.0` tag's encoder sent for [`V1_5_0_ROWS`] (its `message_of`, `project_for_wire` and
/// `AnthropicCodec`, `claude-sonnet-4-5`, no tools), byte for byte.
const V1_5_0_MESSAGES: &str = r#"[{"role":"user","content":"<mixdog-runtime kind=\"context-attachment\">\nReference files: notes.md\n</mixdog-runtime>"},{"role":"user","content":"look at the build"},{"role":"assistant","content":[{"type":"tool_use","id":"call_1","name":"grep","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_1","content":"grep done\n\nand the tests"}]},{"role":"assistant","content":"Both pass."},{"role":"user","content":"ship it"},{"role":"user","content":"after lunch"},{"role":"assistant","content":[{"type":"tool_use","id":"call_2","name":"shell","input":{}}]},{"role":"user","content":[{"type":"tool_result","tool_use_id":"call_2","content":"built"},{"type":"text","text":"?"},{"type":"text","text":"wait"}]},{"role":"assistant","content":[{"type":"text","text":"Okay.","cache_control":{"type":"ephemeral"}}]}]"#;

/// Regression (#417 review): a history v1.5.0 stored goes to Anthropic byte for byte as v1.5.0 sent it when a message a
/// person typed follows it, so the cache that request wrote is read: with the two-slot message tail both the previous
/// tail message and the new typed message carry breakpoints, so the previous tail stays byte for byte identical.
/// The typed message is a turn of its own.
#[test]
fn a_v1_5_0_history_is_sent_as_v1_5_0_sent_it_before_a_typed_message() {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
    const TYPED: &str = "그거 말고 이거 먼저";
    let rows: JsonValue = serde_json::from_str(V1_5_0_ROWS).expect("the rows");
    let mut messages: Vec<AgentMessage> =
        rows.as_array().expect("rows").iter().map(|row| mixdog_agent::message_row::message_of(row).expect("the row decodes")).collect();
    messages.push(typed(TYPED));
    let request = ModelRequest {
        model: "claude-sonnet-4-5".into(),
        messages: mixdog_agent::project::project_for_wire(&messages),
        tools: Vec::new(),
        options: RequestOptions::default(),
    };
    let codec = AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(Arc::new(|_: &str| None)));
    let body: JsonValue = serde_json::from_slice(&codec.encode(&request).expect("the request encodes").body).expect("a JSON body");
    let now = body["messages"].as_array().expect("the messages");
    let bytes = |value: &JsonValue| serde_json::to_string(value).expect("serializes");
    let was: Vec<JsonValue> = serde_json::from_str(V1_5_0_MESSAGES).expect("the v1.5.0 messages");
    assert_eq!(bytes(&JsonValue::Array(was.clone())), V1_5_0_MESSAGES, "a message's bytes are its value's");
    // A request marks its last block (`cache_control`), which gives a text message the block form: unmarked, it is its text.
    let unmarked = |message: &JsonValue| {
        let mut message = message.clone();
        let text = match message["content"].as_array().map(Vec::as_slice) {
            Some([block]) if block["type"] == "text" && block.get("cache_control").is_some() => Some(block["text"].clone()),
            _ => None,
        };
        if let Some(text) = text {
            message["content"] = text;
        }
        bytes(&message)
    };
    assert_eq!(now.len(), was.len() + 1, "{body}");
    let (marked, before) = was.split_last().expect("messages");
    for (index, (was, now)) in before.iter().zip(now).enumerate() {
        assert_eq!(bytes(now), bytes(was), "message {index}");
    }
    assert_eq!(bytes(&now[before.len()]), bytes(marked));
    assert_eq!(unmarked(&now[was.len()]), bytes(&json!({ "role": "user", "content": TYPED })));
}

#[tokio::test]
async fn a_smaller_drop_of_the_cache_read_and_a_provider_that_is_not_anthropic_trace_no_miss() {
    // Half of the held prefix is still read (the ratio) / the drop is under 4096 tokens: not a miss.
    assert!(cache_reads("anthropic", 5_000).await.is_empty());
    assert!(cache_reads("anthropic", 8_000).await.is_empty());
    assert!(cache_reads("openai", 1_000).await.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn aborted_batch_returns_at_once_while_in_flight_tools_tracks_open_write() {
    struct HeldWriteTool {
        spec: ToolSpec,
        started: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }

    #[async_trait]
    impl Tool for HeldWriteTool {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }

        async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
            self.started.notify_one();
            self.release.notified().await;
            Ok(ToolOutput { parts: vec![ToolPart::Text("written".into())], ..ToolOutput::default() })
        }
    }

    let started = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut spec = Echo::tool().spec().clone();
    spec.name = "write".into();
    let tool: Arc<dyn Tool> = Arc::new(HeldWriteTool { spec, started: started.clone(), release: release.clone() });

    let h = Harness::new(vec![turn(vec![call("c-write", "write", json!({})), done(StopReason::ToolUse)]), turn(vec![text("done"), done(StopReason::EndTurn)])]);
    let signal = mixdog_agent::cancel::Cancel::from_token(&h.cancel);
    let mut cfg = config();
    cfg.signal = Some(signal.clone());
    let run = Run::new(
        h.run_env(),
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::new(vec![tool]),
        h.tool_env(),
        cfg,
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    );
    let run_task = tokio::spawn(run.run());

    tokio::time::timeout(Duration::from_secs(5), started.notified()).await.expect("write tool started");
    signal.abort("user-cancel");

    let failure = tokio::time::timeout(Duration::from_secs(5), run_task)
        .await
        .expect("aborted batch must return at once without waiting for tools that ignore cancel")
        .expect("run task joined")
        .expect_err("run aborted");
    assert!(matches!(failure.error, AgentError::Aborted), "got {:?}", failure.error);

    let in_flight = signal.in_flight_tools();
    assert!(!in_flight.is_empty(), "open tool write must stay tracked after batch aborts");
    assert_eq!(in_flight.active(), vec![mixdog_agent::cancel::InFlightTool { call_id: "c-write".into(), tool_name: "write".into() }]);
    assert!(
        tokio::time::timeout(Duration::from_millis(50), in_flight.settled()).await.is_err(),
        "settled() must remain pending while the detached tool write is open"
    );

    release.notify_waiters();
    tokio::time::timeout(Duration::from_secs(5), in_flight.settled()).await.expect("settled() wakes as soon as the open tool write ends");
    assert!(in_flight.is_empty());
}

/// A reserved terminal steering batch is dropped (released) without committing if `keep_ended_answer`
/// fails, and a batch whose entries all normalize away commits empty instead of leaking.
#[tokio::test]
async fn terminal_steer_batch_drops_on_answer_commit_failure_and_commits_empty_when_blank() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use mixdog_agent::env::{CommitError, DrainRequest, DrainStage, DrainedSteer, SteerBatch, SteerCommitError, SteerEntry, SteerMode, SteerSource, Ticket};
    use mixdog_core_api::domain::provider::Content;

    #[derive(Default)]
    struct BatchState {
        committed: AtomicUsize,
        committed_msgs: AtomicUsize,
        dropped: AtomicUsize,
    }

    struct RecordingBatch(Arc<BatchState>);

    impl Drop for RecordingBatch {
        fn drop(&mut self) {
            self.0.dropped.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[async_trait::async_trait]
    impl SteerBatch for RecordingBatch {
        async fn commit(self: Box<Self>, messages: Vec<AgentMessage>) -> Result<Option<Ticket>, SteerCommitError> {
            self.0.committed.fetch_add(1, Ordering::SeqCst);
            self.0.committed_msgs.fetch_add(messages.len(), Ordering::SeqCst);
            Ok(Some(Ticket(99)))
        }
    }

    struct OnceSteer {
        entry: Mutex<Option<SteerEntry>>,
        state: Arc<BatchState>,
    }

    #[async_trait::async_trait]
    impl SteerSource for OnceSteer {
        async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
            Vec::new()
        }

        async fn take(&self, request: DrainRequest) -> DrainedSteer {
            if request.stage == DrainStage::Terminal
                && let Some(entry) = self.entry.lock().unwrap().take()
            {
                return DrainedSteer { entries: vec![entry], batch: Some(Box::new(RecordingBatch(self.state.clone()))) };
            }
            DrainedSteer { entries: Vec::new(), batch: None }
        }
    }

    let make_entry = |raw: &str| SteerEntry {
        content: Content::Text(raw.into()),
        text: None,
        ids: vec!["q1".into()],
        submitted_at: None,
        message_id: None,
        originals_missing: 0,
        transcript_meta: None,
        mode: SteerMode::Prompt,
        execution: None,
    };

    // 1. Failing `keep_ended_answer` drops the reserved batch without calling `commit`.
    let fail_state = Arc::new(BatchState::default());
    let h = Harness::new(vec![turn(vec![text("ended"), done(StopReason::EndTurn)])]);
    h.sink.refused.store(true, Ordering::Relaxed);
    let mut env = h.run_env();
    env.steer = Arc::new(OnceSteer { entry: Mutex::new(Some(make_entry("follow up"))), state: fail_state.clone() });
    let failure = Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::new(Vec::new()),
        h.tool_env(),
        config(),
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    )
    .run()
    .await
    .expect_err("answer commit failure must fail the run");
    assert!(matches!(failure.error, AgentError::Commit(CommitError::StoreUnavailable(_))), "{:?}", failure.error);
    assert_eq!(fail_state.committed.load(Ordering::SeqCst), 0);
    assert_eq!(fail_state.dropped.load(Ordering::SeqCst), 1);
    assert_eq!(dump(&failure.transcript), ["user:go"]);

    // 2. A batch containing only blank entries commits empty and does not trigger a second send.
    let blank_state = Arc::new(BatchState::default());
    let h = Harness::new(vec![turn(vec![text("ended"), done(StopReason::EndTurn)])]);
    let mut env = h.run_env();
    env.steer = Arc::new(OnceSteer { entry: Mutex::new(Some(make_entry("   \n"))), state: blank_state.clone() });
    let output = Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::new(Vec::new()),
        h.tool_env(),
        config(),
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    )
    .run()
    .await
    .expect("blank steer batch completes cleanly");
    assert_eq!(report_of(&output), "ended");
    assert_eq!(h.provider.requests().len(), 1);
    assert_eq!(blank_state.committed.load(Ordering::SeqCst), 1);
    assert_eq!(blank_state.committed_msgs.load(Ordering::SeqCst), 0);
    assert!(h.sink.committed.lock().unwrap().is_empty());
}
