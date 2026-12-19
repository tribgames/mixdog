//! The handoff summary run.

use super::*;

#[tokio::test]
async fn a_short_conversation_is_summarised_in_one_call_and_a_complete_answer_is_kept_as_written() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted::answering(vec![format!("\n{}\n", valid_summary("one"))]);
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect("summary");
    assert_eq!((got.calls, got.repaired), (1, false));
    assert_eq!(got.summary, valid_summary("one"));
    assert_eq!(got.stop, Some(StopReason::EndTurn));
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens, usage.cache_read_tokens, usage.cache_write_tokens), (10, 5, 1, 2));
    let sent = sender.sent.lock().unwrap();
    assert_eq!(sent[0].0, COMPACTION_SYSTEM_PROMPT);
    assert_eq!(sent[0].1, build_compaction_prompt_with_budget(&dialogue(), None, None, Some(4_096)), "the whole history, in order, as the prompt");
    assert_eq!((sent[0].2.as_str(), sent[0].3), ("opus", Some(4_096)));
}

#[tokio::test]
async fn an_answer_missing_sections_is_repaired_into_the_required_structure() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted::answering(vec!["The parser was fixed in src/lib.rs.".to_owned()]);
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect("summary");
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains("- The parser was fixed in src/lib.rs."), "what the model said is kept");
    assert!(got.summary.contains("## Goal\n- now run the tests"), "the goal comes from the latest request");
}

#[tokio::test]
async fn a_history_larger_than_the_call_budget_fails_before_anything_is_sent() {
    fresh!(meter, ctx, &NoAttachments);
    let messages: Vec<AgentMessage> = (0..6)
        .map(|n| {
            if n % 2 == 0 {
                AgentMessage::user(format!("MARKER-{n} {}", "word ".repeat(240)))
            } else {
                AgentMessage::assistant(format!("MARKER-{n} {}", "word ".repeat(240)), Vec::new())
            }
        })
        .collect();
    // Room for the prompt of the first two messages and not of three.
    let mut system_message = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    system_message.message.role = Role::System;
    let two = meter.messages(&[system_message, AgentMessage::user(build_compaction_prompt(&messages[..2], None))]);
    let budget = (two as f64 / 0.85).ceil() as u64 + 1;
    let sender = Scripted::answering(vec![valid_summary("never")]);
    let error = generate_fresh_handoff_summary(&ctx, &messages, &input(&sender, budget)).await.expect_err("does not fit");
    assert!(matches!(error, SummaryFailure::Overflow(_)), "{error:?}");
    assert!(sender.prompts().is_empty(), "a history that does not fit is not sent in pieces");
}

#[tokio::test]
async fn an_isolated_summary_request_disables_the_prompt_cache() {
    use mixdog_agent::one_shot::PromptCache;
    struct CacheRecorder {
        caches: Mutex<Vec<PromptCache>>,
    }
    #[async_trait]
    impl SummarySender for CacheRecorder {
        async fn send(&self, _: &str, _: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            self.caches.lock().unwrap().push(call.shape.prompt_cache);
            Ok(SummaryResponse {
                text: valid_summary("ok"),
                tool_call: false,
                stop: Some(StopReason::EndTurn),
                usage: None,
                input_excludes_cache: false,
                model: None,
            })
        }
    }

    fresh!(_meter, ctx, &NoAttachments);
    let single = CacheRecorder { caches: Mutex::new(Vec::new()) };
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&single, 0)).await.expect("summary");
    assert_eq!(got.calls, 1);
    assert_eq!(*single.caches.lock().unwrap(), [PromptCache::Off]);
}

#[tokio::test]
async fn a_refused_filtered_or_tool_call_summary_is_a_failed_compaction_never_a_repaired_summary() {
    fresh!(_meter, ctx, &NoAttachments);
    let complete = valid_summary("done");
    for (text, stop, tool_call, wants) in [
        (complete.clone(), StopReason::Other("content_filter".into()), false, "did not end naturally"),
        (String::new(), StopReason::Other("content_filter".into()), false, "did not end naturally"),
        (complete.clone(), StopReason::EndTurn, true, "the model answered with a tool call"),
        (String::new(), StopReason::EndTurn, false, "returned empty output"),
    ] {
        let sender = Scripted { responses: vec![text], sent: Mutex::new(Vec::new()), stop: Some(stop), tool_call };
        let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("rejected");
        assert!(format!("{error:?}").contains(wants), "{error:?}");
    }
}

#[tokio::test]
async fn an_openai_chat_summary_that_finished_with_stop_is_accepted_and_length_or_tool_call_is_refused() {
    fresh!(_meter, ctx, &NoAttachments);
    let complete = valid_summary("chat");
    let stopped = ChatWire(chat_sse(json!({"role": "assistant", "content": complete}), "stop"));
    let got = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&stopped, 0)).await.expect("a natural chat end is a summary");
    assert_eq!((got.summary.as_str(), got.repaired), (complete.as_str(), false));
    assert_eq!(got.stop, Some(StopReason::Other("stop".into())), "the wire's own stop is kept");
    let cut = ChatWire(chat_sse(json!({"role": "assistant", "content": "The parser was fixed in src/lib.rs."}), "length"));
    let cut_err = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&cut, 0)).await.expect_err("length truncation fails this route");
    assert!(matches!(cut_err, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{cut_err:?}");
    let call = json!({"tool_calls": [{"index": 0, "id": "call_1", "type": "function", "function": {"name": "lookup", "arguments": "{}"}}]});
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&ChatWire(chat_sse(call, "tool_calls")), 0)).await.expect_err("refused");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("compact summary rejected")), "{error:?}");
}

#[tokio::test]
async fn a_smart_summary_whose_warm_fork_wrote_nothing_is_written_by_the_maintainer_not_the_conversations_model() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let fork = WarmFork { text: String::new(), stop: StopReason::EndTurn };
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &fork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
        spent: None,
    };
    let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Maintainer, "light", valid_summary("light")));
    assert_eq!((got.mode, got.shared_prefix_fallback), ("isolated", Some("empty")));
    assert_eq!((routes.maintainer.prompts().len(), routes.own.prompts().len()), (1, 0), "the uncached request never goes to the conversation's model");
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (110, 12), "the fork's usage is kept with the isolated call's");

    // A fork that writes the summary is the conversation's own, with no other request.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let fork = WarmFork { text: valid_summary("fork"), stop: StopReason::EndTurn };
    let cx = summary_run::SummarizeContext { fork: &fork, resolver: &routes, ..cx };
    let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!((step, got.mode, got.model.as_str()), (RouteStep::Session, "shared-prefix", "m"));
    assert_eq!((routes.maintainer.prompts().len(), routes.own.prompts().len()), (0, 0));
}

/// Each billed request of a summary is entered as its own spend, under the route, kind and cache policy it was sent
/// with, whether or not a later route wrote the summary.
#[tokio::test]
async fn each_billed_summary_request_is_entered_under_its_own_route_whether_or_not_the_summary_was_written() {
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_agent::env::SummarySpend;
    use mixdog_agent::env::SummarySpendLog;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    let shape = |spend: &SummarySpend| {
        let route = spend.route.clone().expect("the route it was sent on");
        let usage = (spend.usage.input_tokens, spend.usage.output_tokens, spend.usage.cache_read_tokens);
        (route.model, route.forked, usage, spend.input_excludes_cache, spend.cache_strategy.clone(), spend.response_model.clone())
    };
    let fork_spend = ("m".to_owned(), true, (3, 20, 900), true, Some(json!({ "messages": "1h" })), Some("m-0401".to_owned()));
    let isolated_spend = ("light".to_owned(), false, (10, 5, 1), false, Some(mixdog_agent::one_shot::no_prompt_cache_strategy()), None);

    // The fork's tool call falls back to the Maintainer, which writes the summary.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let spent = SummarySpendLog::default();
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &ToolCallingFork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
        spent: Some(&spent),
    };
    let (_, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    assert_eq!(spent.take().iter().map(shape).collect::<Vec<_>>(), [fork_spend.clone(), isolated_spend.clone()]);
    let usage = got.usage.expect("usage");
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cache_read_tokens),
        (3 + 900 + 10, 20 + 5, 900 + 1),
        "the pass's aggregate is both requests', in the writing route's convention"
    );

    // No route writes it: what each billed request spent is still entered.
    let refusing = Scripted { responses: vec![valid_summary("light")], sent: Mutex::new(Vec::new()), stop: Some(StopReason::EndTurn), tool_call: true };
    let routes = TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(refusing) };
    let cx = summary_run::SummarizeContext { resolver: &routes, ..cx };
    summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect_err("every route refused");
    assert_eq!(spent.take().iter().map(shape).collect::<Vec<_>>(), [fork_spend, isolated_spend]);
}

#[tokio::test]
async fn a_forks_usage_joins_the_writing_routes_in_that_routes_cache_convention() {
    use mixdog_agent::compact::summary_run::SummaryMode;
    fresh!(_meter, ctx, &NoAttachments);
    let messages = dialogue();
    // The Maintainer's adapter (`Scripted`) counts the cache inside its input.
    let routes =
        TwoRoutes { own: Arc::new(Scripted::answering(vec![valid_summary("own")])), maintainer: Arc::new(Scripted::answering(vec![valid_summary("light")])) };
    let cx = summary_run::SummarizeContext {
        fresh: &ctx,
        fork: &CacheExcludingFork,
        resolver: &routes,
        reserve_tokens: 0,
        compact_budget_tokens: 100_000,
        hard_budget_tokens: 100_000,
        context_window: 200_000,
        conversation_input: &messages,
        active_request: None,
        timeout_ms: None,
        spent: None,
    };
    let (_, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("written");
    let usage = got.usage.expect("usage");
    assert!(!got.input_excludes_cache);
    assert_eq!((usage.input_tokens, usage.cache_read_tokens, usage.output_tokens), (10 + 100 + 900, 1 + 900, 5 + 7), "the fork's cached read counts once");
}

#[tokio::test]
async fn a_warm_fork_that_ends_otherwise_than_naturally_or_by_the_output_limit_still_fails_the_compaction() {
    // Whether the refused fork carried text or none, the denial is final: no isolated retry follows it.
    for text in [valid_summary("fork"), String::new()] {
        let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
        let error = plan_with_fork(WarmFork { text, stop: StopReason::Other("content_filter".into()) }, isolated.clone()).await.err().expect("fails");
        assert!(format!("{error:?}").contains("did not end naturally"), "{error:?}");
        assert!(isolated.prompts().is_empty());
    }
}

#[tokio::test]
async fn a_warm_fork_that_answered_with_no_text_was_that_routes_request_and_no_isolated_one_follows_on_it() {
    for stop in [StopReason::EndTurn, StopReason::MaxTokens] {
        let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
        let outcome = plan_with_fork(WarmFork { text: String::new(), stop }, isolated.clone()).await;
        assert!(outcome.is_err());
        assert!(isolated.prompts().is_empty());
    }
}

#[tokio::test]
async fn an_isolated_summary_cut_by_the_output_limit_twice_fails_that_route_for_next_route_after_one_shorter_retry() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted {
        responses: vec!["The parser was fixed in src/lib.rs.".to_owned()],
        sent: Mutex::new(Vec::new()),
        stop: Some(StopReason::MaxTokens),
        tool_call: false,
    };
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("length cut fails this route");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{error:?}");
    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 2, "a cut answer is asked for once more, shorter");
    assert_eq!(prompts[1], format!("{}{}", prompts[0], summary_run::SHORTER_SUMMARY_REQUEST));
}

#[tokio::test]
async fn an_isolated_summary_cut_by_the_output_limit_with_no_text_fails_that_route_for_next_route() {
    fresh!(_meter, ctx, &NoAttachments);
    let sender = Scripted { responses: vec![String::new()], sent: Mutex::new(Vec::new()), stop: Some(StopReason::MaxTokens), tool_call: false };
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&sender, 0)).await.expect_err("length cut fails this route");
    assert!(matches!(error, SummaryFailure::NextRoute(ref m) if m.contains("truncated by the output limit")), "{error:?}");
    assert_eq!(sender.prompts().len(), 2);
}

#[tokio::test]
async fn a_warm_fork_cut_by_the_output_limit_keeps_its_text_repaired_and_its_stop_without_an_isolated_retry() {
    let isolated = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
    let (_, got) =
        plan_with_fork(WarmFork { text: "The parser was fixed in src/lib.rs.".into(), stop: StopReason::MaxTokens }, isolated.clone()).await.expect("accepted");
    assert_eq!((got.mode, got.shared_prefix_fallback), ("shared-prefix", None));
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains("- The parser was fixed in src/lib.rs."), "{}", got.summary);
    assert_eq!(got.stop, Some(StopReason::MaxTokens));
    assert!(isolated.prompts().is_empty(), "no isolated request follows");
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (100, 7));
}

#[tokio::test]
async fn a_cancelled_summary_call_is_a_cancellation_not_a_failure_and_an_empty_history_is_refused() {
    fresh!(_meter, ctx, &NoAttachments);
    let error = generate_fresh_handoff_summary(&ctx, &dialogue(), &input(&Cancelled, 0)).await.expect_err("aborted");
    assert!(matches!(error, SummaryFailure::Aborted));
    assert!(matches!(CompactError::from(error), CompactError::Aborted));
    let nothing = generate_fresh_handoff_summary(&ctx, &[system("rules")], &input(&Cancelled, 0)).await.expect_err("nothing to summarise");
    assert!(format!("{nothing:?}").contains("no compactable session history"), "{nothing:?}");
}
