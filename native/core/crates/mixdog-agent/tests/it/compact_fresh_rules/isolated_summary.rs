//! Isolated summary projection, bounds, routing, and incremental update.

use super::*;
use mixdog_core_api::domain::provider::BinarySource;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::ImageSource;

#[tokio::test]
async fn empty_assistant_text_delivers_decisive_outcome_past_300_and_tail_failure_with_args_and_task() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("auth-findings")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = planned_compactor(SummaryMode::Session, 200_000, 1, resolver);
    let task = "Investigate why auth middleware rejects refresh tokens";
    let read_body = format!("{}\nDECISIVE_FINDING: middleware checks exp < now - 60\n{}", "padding_line\n".repeat(40), "tail_pad\n".repeat(20));
    let long_failure = format!("{}\nERR_REFRESH_CLOCK_SKEW: token expired by 61s", "log line with verbose output\n".repeat(320));
    let messages = vec![
        system("system rules"),
        AgentMessage::user(task),
        AgentMessage::assistant(
            String::new(),
            vec![
                call("c1", "read", json!({ "path": "src/auth/middleware.rs", "offset": 100 })),
                call("c2", "shell", json!({ "command": "cargo test auth::refresh" })),
            ],
        ),
        AgentMessage::tool_text("c1", &read_body, ToolKind::Normal),
        AgentMessage::tool_text("c2", &long_failure, ToolKind::Error),
    ];

    let output = compactor
        .compact(CompactRequest {
            messages: &messages,
            budget_tokens: 50_000,
            trigger: CompactTrigger::Auto,
            require_reduction: false,
            reference_latest_attachments: false,
            active_turn: true,
            latest_user_prefix: "",
            tail_reminder: None,
            spent: None,
        })
        .await
        .expect("compacts");

    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 1);
    let prompt = &prompts[0];
    assert!(prompt.contains("<active-request>") && prompt.contains(task), "active request orientation missing: {prompt}");
    assert!(prompt.contains("src/auth/middleware.rs") && prompt.contains("\"offset\":100"), "read args missing: {prompt}");
    assert!(prompt.contains("DECISIVE_FINDING: middleware checks exp < now - 60"), "outcome past 300 units missing: {prompt}");
    assert!(prompt.contains("cargo test auth::refresh"), "shell args missing: {prompt}");
    assert!(prompt.contains("[tool result (failed): shell id=c2]"), "failed result label missing: {prompt}");
    assert!(prompt.contains("ERR_REFRESH_CLOCK_SKEW: token expired by 61s"), "tail failure reason missing: {prompt}");

    // The active request in the successor conversation is kept verbatim once (never replaced or duplicated).
    let task_rows: Vec<&AgentMessage> = output.messages.iter().filter(|m| m.role() == Role::User && m.text() == task).collect();
    assert_eq!(task_rows.len(), 1, "active request must stay verbatim once: {:?}", texts(&output.messages));
}

#[tokio::test]
async fn tool_projection_exact_boundary_truthful_omission_marker_multiline_and_unicode() {
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_HEAD_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_MAX_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_TAIL_CHARS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    let summarize_prompt = |messages: Vec<AgentMessage>| async move {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("boundaries")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "anthropic",
            model: "opus",
            context_window: 200_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
        handoff.summarize(&messages, 50_000).await.expect("summarizes");
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "expected a single summary request, got {}", prompts.len());
        prompts.into_iter().next().unwrap()
    };

    fn section<'a>(prompt: &'a str, marker: &str, next: Option<&str>) -> &'a str {
        let start = prompt.find(marker).unwrap_or_else(|| panic!("{marker} missing"));
        let rest = &prompt[start..];
        match next {
            Some(n) => &rest[..rest.find(n).unwrap_or_else(|| panic!("{n} missing"))],
            None => rest,
        }
    }

    // 1. Exact SUMMARY_TOOL_MAX_CHARS UTF-16 units (both result and serialized string arguments): kept whole, no marker.
    let exact_res = "a".repeat(SUMMARY_TOOL_MAX_CHARS);
    let exact_arg = "b".repeat(SUMMARY_TOOL_MAX_CHARS);
    let exact_prompt = summarize_prompt(vec![
        AgentMessage::user("check exact boundary"),
        AgentMessage::assistant(String::new(), vec![call("c_exact", "read", Value::String(exact_arg.clone()))]),
        AgentMessage::tool_text("c_exact", &exact_res, ToolKind::Normal),
    ])
    .await;
    let exact_sec = section(&exact_prompt, "[tool call: read id=c_exact]", Some("</conversation-history>"));
    assert!(exact_sec.contains(&exact_arg), "exact max-unit args kept whole");
    assert!(exact_sec.contains(&exact_res), "exact max-unit result kept whole");
    assert!(!exact_sec.contains("chars omitted"), "no omission marker at exact limit: {exact_sec}");

    // 2. SUMMARY_TOOL_MAX_CHARS + 1 UTF-16 units: head + truthful omission marker + tail.
    let over_omitted = SUMMARY_TOOL_MAX_CHARS + 1 - SUMMARY_TOOL_HEAD_CHARS - SUMMARY_TOOL_TAIL_CHARS;
    let over_res = format!(
        "HEAD_START{}MID_DROP{}TAIL_END",
        "x".repeat(SUMMARY_TOOL_HEAD_CHARS - 10),
        "m".repeat(over_omitted - 8) + &"y".repeat(SUMMARY_TOOL_TAIL_CHARS - 8)
    );
    assert_eq!(utf16_len(&over_res), SUMMARY_TOOL_MAX_CHARS + 1);
    let over_arg = format!("ARG_HEAD{}ARG_TAIL", "z".repeat(SUMMARY_TOOL_MAX_CHARS - 15));
    assert_eq!(utf16_len(&over_arg), SUMMARY_TOOL_MAX_CHARS + 1);
    let over_prompt = summarize_prompt(vec![
        AgentMessage::user("check over boundary"),
        AgentMessage::assistant(String::new(), vec![call("c_over", "read", Value::String(over_arg))]),
        AgentMessage::tool_text("c_over", &over_res, ToolKind::Normal),
    ])
    .await;
    let over_sec = section(&over_prompt, "[tool call: read id=c_over]", Some("</conversation-history>"));
    assert!(over_sec.contains("ARG_HEAD") && over_sec.contains("ARG_TAIL"), "args head and tail kept");
    assert!(over_sec.contains("HEAD_START") && over_sec.contains("TAIL_END"), "result head and tail kept");
    assert!(!over_sec.contains("MID_DROP"), "middle dropped");
    let expected_marker = format!("… [{over_omitted} chars omitted]");
    assert_eq!(over_sec.matches(&expected_marker).count(), 2, "truthful omission marker for both args and result independently");

    // 3. Multiline text with leading indentation preserved verbatim, and
    // 4. Unicode with Hangul and surrogate pairs straddling BOTH the head cut and the tail cut.
    //    (HEAD-1) '한' + '😀' + 3,000 '가' + '🚀' + (TAIL-1) '나' = HEAD + TAIL + 3,002 UTF-16 units (> MAX).
    //    head_end snaps from HEAD -> HEAD-1; tail_start snaps forward past '🚀'; omitted = 3,004.
    let multiline = "    fn preserved_indent() {\n        let nested = \"kept\";\n    }";
    let unicode_body = format!("{}😀{}🚀{}", "한".repeat(SUMMARY_TOOL_HEAD_CHARS - 1), "가".repeat(3_000), "나".repeat(SUMMARY_TOOL_TAIL_CHARS - 1));
    assert_eq!(utf16_len(&unicode_body), SUMMARY_TOOL_HEAD_CHARS + SUMMARY_TOOL_TAIL_CHARS + 3_002);
    let ml_uni_prompt = summarize_prompt(vec![
        AgentMessage::user("check multiline and unicode"),
        AgentMessage::assistant(String::new(), vec![call("c_ml", "read", json!({ "path": "indent.rs" })), call("c_uni", "read", json!({ "path": "uni.txt" }))]),
        AgentMessage::tool_text("c_ml", multiline, ToolKind::Normal),
        AgentMessage::tool_text("c_uni", &unicode_body, ToolKind::Normal),
    ])
    .await;

    let ml_sec = section(&ml_uni_prompt, "[tool call: read id=c_ml]", Some("[tool call: read id=c_uni]"));
    assert!(ml_sec.contains(multiline), "line breaks and indentation preserved verbatim: {ml_sec}");

    let uni_sec = section(&ml_uni_prompt, "[tool call: read id=c_uni]", Some("</conversation-history>"));
    assert!(!uni_sec.contains('\u{FFFD}'), "no split surrogate pair");
    assert!(uni_sec.contains("… [3004 chars omitted]"), "truthful UTF-16 omission count across surrogate-pair boundaries: {uni_sec}");
    assert!(uni_sec.contains(&"한".repeat(SUMMARY_TOOL_HEAD_CHARS - 1)) && uni_sec.contains(&"나".repeat(SUMMARY_TOOL_TAIL_CHARS - 1)));
}

#[tokio::test]
async fn tool_projection_redacts_secrets_across_cuts_pairs_parallel_calls_distinguishes_states_and_keeps_user_answers_whole() {
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_HEAD_CHARS;
    use mixdog_agent::compact::conversation::SUMMARY_TOOL_TAIL_CHARS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("security")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    // Secrets placed right across both the head cut and the len-tail cut so slicing before redaction would split key from value and leak.
    let secret_result = format!(
        "{} Authorization: Bearer TOPSECRET_HEAD_SPAN_999\n{} api_key=TOPSECRET_TAIL_SPAN_888\n{}",
        "p".repeat(SUMMARY_TOOL_HEAD_CHARS - 30),
        "m".repeat(3_500),
        "q".repeat(SUMMARY_TOOL_TAIL_CHARS - 20),
    );
    // Serialized `{"note":"` is 9 units; unredacted `ARG_SECRET_SPAN_777` straddles SUMMARY_TOOL_HEAD_CHARS.
    let secret_arg = format!("{} token=ARG_SECRET_SPAN_777\n{}", "a".repeat(SUMMARY_TOOL_HEAD_CHARS - 27), "b".repeat(SUMMARY_TOOL_TAIL_CHARS + 3_000));
    let long_user_answer = format!("    Line 1 of user spec\n{}\n    Final user constraint", "detail line\n".repeat(700));

    let messages = vec![
        AgentMessage::user("parallel check"),
        AgentMessage::assistant(
            String::new(),
            vec![
                call("p_ok", "read", json!({ "note": secret_arg, "path": "alpha.rs" })),
                call("p_missing", "read", json!({ "path": "missing.rs" })),
                call("p_empty", "grep", json!({ "pattern": "none" })),
                call("p_fail", "shell", json!({ "command": "check" })),
                call("p_ask", "ask_user", json!({ "question": "Give requirements" })),
                call("p_handoff", "handoff_user", json!({ "question": "Confirm" })),
            ],
        ),
        // Intentionally supply results out of order and omit p_missing completely.
        AgentMessage::tool_text("p_fail", &secret_result, ToolKind::Error),
        AgentMessage::tool_text("p_empty", "   \n\t  ", ToolKind::Normal),
        AgentMessage::tool_text("p_ok", "alpha body", ToolKind::Normal),
        AgentMessage::tool_text("p_ask", &long_user_answer, ToolKind::Normal),
        AgentMessage::tool_text("p_handoff", &long_user_answer, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 50_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    for leaked in ["TOPSECRET_HEAD_SPAN_999", "TOPSECRET_TAIL_SPAN_888", "ARG_SECRET_SPAN_777", "TOPSECRET", "ARG_SECRET"] {
        assert!(!prompt.contains(leaked), "secret fragment leaked across cut: {leaked}");
    }
    assert!(prompt.contains("Authorization: [redacted]"), "head-cut secret redacted before slicing");
    assert!(prompt.contains("api_key=[redacted]"), "tail-cut secret redacted before slicing");
    assert!(prompt.contains("token=[redacted]"), "arg-cut secret redacted before slicing");
    assert!(prompt.contains("\"path\":\"alpha.rs\""), "tail of serialized args preserved");

    // Parallel calls paired in call order with distinct missing / empty / failed / normal labels.
    let pos = |needle: &str| prompt.find(needle).unwrap_or_else(|| panic!("{needle} missing in prompt"));
    assert!(pos("[tool call: read id=p_ok]") < pos("[tool result: read id=p_ok]"));
    assert!(pos("[tool result: read id=p_ok]") < pos("[tool call: read id=p_missing]"));
    assert!(pos("[tool call: read id=p_missing]") < pos("[tool result (missing): read id=p_missing]\n(no result)"));
    assert!(pos("[tool call: grep id=p_empty]") < pos("[tool result (empty): grep id=p_empty]\n(empty result)"));
    assert!(pos("[tool call: shell id=p_fail]") < pos("[tool result (failed): shell id=p_fail]"));

    // ask_user and handoff_user answers kept whole (> 8,000 units, no omission marker, indentation preserved).
    let ask_start = pos("[tool call: ask_user id=p_ask]");
    let handoff_start = pos("[tool call: handoff_user id=p_handoff]");
    let ask_sec = &prompt[ask_start..handoff_start];
    let handoff_sec = &prompt[handoff_start..];
    assert!(ask_sec.contains(&long_user_answer) && !ask_sec.contains("chars omitted"), "ask_user answer uncropped");
    assert!(handoff_sec.contains(&long_user_answer) && !handoff_sec.contains("chars omitted"), "handoff_user answer uncropped");
}

#[tokio::test]
async fn isolated_summary_respects_each_input_bound_alone_and_uses_summary_routes_smaller_window() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_js::utf16_len;

    // A. No fixed 160,000 UTF-16 character ceiling: a backlog several times 160k UTF-16 units that fits
    // a large-window route's own token budget goes in one request.
    {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("single-large")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "anthropic",
            model: "huge",
            context_window: 2_000_000,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Session, 2_000_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("summarize all 32 runs")];
        for i in 0..32 {
            messages.push(AgentMessage::assistant(format!("REC-{i:02} {}", "word ".repeat(3_500)), Vec::new()));
        }
        let (_, got) = handoff.summarize(&messages, 500_000).await.expect("fits large-window route in one call");
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "backlog fitting route token budget must not split: {}", prompts.len());
        assert_eq!(got.calls, 1);
        let composed = utf16_len(COMPACTION_SYSTEM_PROMPT) + utf16_len(&prompts[0]);
        assert!(composed > 3 * 160_000, "backlog must be several times 160k UTF-16 units: {composed}");
        assert!(prompts[0].contains("<active-request>"), "the request carries the active request");
        // Every record arrives in chronological order, none omitted.
        let mut last_pos = 0usize;
        for i in 0..32 {
            let needle = format!("REC-{i:02} ");
            let pos = prompts[0].find(&needle).unwrap_or_else(|| panic!("missing {needle}"));
            assert!(pos >= last_pos, "{needle} out of order");
            last_pos = pos;
        }
        assert!(!prompts[0].contains("chars omitted"), "what the assistant wrote reaches the route uncut");
    }

    // B. Calibrated route token bound alone: the only route (12,000 window, cal 1.25) is MUCH smaller than the
    // source (200,000), so its one request carries the newest records that fit and leaves the oldest out.
    // Worked by hand: the output reserve is 15% of 12,000 = 1,800, the input budget (12,000 - 1,800) / 1.25 = 8,160, and the
    // one call is sized at 85% of that: 6,936 tokens.
    {
        fresh!(meter, _ctx, &NoAttachments);
        let sender = Arc::new(Scripted::answering(vec![valid_summary("newest")]));
        let route_window = 12_000u64;
        let compact_budget = 100_000u64;
        let calibration = 1.25f64;
        let expected_call_budget = 6_936u64;

        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Maintainer,
            provider: "p",
            model: "small-maintainer",
            context_window: route_window,
            calibration,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("audit small route")];
        for i in 0..10 {
            messages.push(AgentMessage::assistant(format!("SMALL-{i:02} {}", "tokenword ".repeat(480)), Vec::new()));
        }
        let (step, got) = handoff.summarize(&messages, compact_budget).await.expect("summarizes what fits the smaller route window");
        assert_eq!((step, got.calls), (RouteStep::Maintainer, 1));
        let prompts = sender.prompts();
        assert_eq!(prompts.len(), 1, "one request, not one per piece");
        let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
        sys.message.role = Role::System;
        let tokens = meter.messages(&[sys, AgentMessage::user(prompts[0].clone())]);
        assert!(tokens <= expected_call_budget, "tokens {tokens} > route call budget {expected_call_budget}");
        assert!(prompts[0].contains("SMALL-09 "), "the newest record is summarized");
        assert!(!prompts[0].contains("SMALL-00 "), "the oldest record is what is left out");
    }
}

#[tokio::test]
async fn a_record_larger_than_every_routes_window_fails_the_compaction_with_nothing_sent() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("never")]));
    // 5,000-token window (~3,600 call budget tokens) cannot fit a 16,000-unit uncropped ask_user answer in one call.
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "p",
        model: "tight",
        context_window: 5_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
    let long_answer = format!(
        "BEGIN_SPEC\n{}\nMIDDLE_SPEC\n{}\nEND_SPEC",
        "requirement line alpha beta gamma delta\n".repeat(200),
        "requirement line epsilon zeta eta theta\n".repeat(200),
    );
    let messages = vec![
        AgentMessage::user("follow the spec"),
        AgentMessage::assistant(String::new(), vec![call("u1", "ask_user", json!({ "question": "full spec?" }))]),
        AgentMessage::tool_text("u1", &long_answer, ToolKind::Normal),
    ];

    assert!(handoff.summarize(&messages, 100_000).await.is_err(), "a record is never summarized in pieces");
    assert!(sender.prompts().is_empty());
}

#[tokio::test]
async fn unfittable_route_and_provider_overflow_fail_that_route_and_fit_afresh_on_next_distinct_route() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // A. Unfittable tiny route + duplicate Lighter route skipped (no identical retry) -> Session fits afresh.
    {
        let tiny_sender = Arc::new(Scripted::answering(vec![valid_summary("never")]));
        let session_sender = Arc::new(Scripted::answering(vec![valid_summary("session-ok")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "tiny", context_window: 500, calibration: 1.0, sender: tiny_sender.clone() },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "tiny", context_window: 500, calibration: 1.0, sender: tiny_sender.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session_sender.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Smart, 200_000, 1, resolver);
        let messages = vec![
            AgentMessage::user("analyze"),
            AgentMessage::assistant(String::new(), vec![call("c1", "read", json!({ "path": "a.rs" }))]),
            AgentMessage::tool_text("c1", &"fact ".repeat(400), ToolKind::Normal),
        ];
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session");
        assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Session, "big", valid_summary("session-ok")));
        assert!(tiny_sender.prompts().is_empty(), "unfittable route sends nothing and is not retried");
        assert_eq!(session_sender.prompts().len(), 1);
    }

    // B. A provider-reported overflow of the Maintainer's one request is that route's answer: nothing smaller is
    //    sent to it, and Session summarizes the whole history.
    {
        struct Overflowing {
            sent: Mutex<Vec<String>>,
        }
        #[async_trait]
        impl SummarySender for Overflowing {
            async fn send(&self, _: &str, prompt: &str, _: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
                self.sent.lock().unwrap().push(prompt.to_owned());
                Err(SummaryFailure::Overflow("context_length_exceeded".into()))
            }
        }

        let maintainer_sender = Arc::new(Overflowing { sent: Mutex::new(Vec::new()) });
        let session_sender = Arc::new(Scripted::answering(vec![valid_summary("whole-on-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec {
                step: RouteStep::Maintainer,
                provider: "p",
                model: "small",
                context_window: 200_000,
                calibration: 1.0,
                sender: maintainer_sender.clone(),
            },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session_sender.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let mut messages = vec![AgentMessage::user("check overflow recovery")];
        for i in 0..8 {
            let id = format!("o{i}");
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &format!("OVF-{i} {}", "word ".repeat(600)), ToolKind::Normal));
        }
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("session recovers from maintainer overflow");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("whole-on-session")));
        assert_eq!(maintainer_sender.sent.lock().unwrap().len(), 1, "an overflowing route is not sent a smaller request");
        let session_prompts = session_sender.prompts();
        assert_eq!(session_prompts.len(), 1);
        assert!(!session_prompts[0].contains("<previous-summary>"), "nothing of the failed route is carried over");
        assert!(session_prompts[0].contains("OVF-0 ") && session_prompts[0].contains("OVF-7 "), "the whole history reaches session");
    }
}

#[tokio::test]
async fn refused_empty_and_length_truncated_answers_fall_to_the_next_route_while_cancellation_stops_immediately() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let messages = vec![
        AgentMessage::user("summarize work"),
        AgentMessage::assistant(String::new(), vec![call("c1", "read", json!({ "path": "a.rs" }))]),
        AgentMessage::tool_text("c1", "finding body", ToolKind::Normal),
    ];

    // Refused (Maintainer) -> Length-truncated (Lighter) -> Valid (Session).
    {
        let refused = Arc::new(Scripted {
            responses: vec![valid_summary("refused")],
            sent: Mutex::new(Vec::new()),
            stop: Some(StopReason::Other("content_filter".into())),
            tool_call: false,
        });
        let truncated =
            Arc::new(Scripted { responses: vec!["partial summary".into()], sent: Mutex::new(Vec::new()), stop: Some(StopReason::MaxTokens), tool_call: false });
        let good = Arc::new(Scripted::answering(vec![valid_summary("session-won")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: refused.clone() },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: truncated.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m3", context_window: 200_000, calibration: 1.0, sender: good.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Smart, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session");
        assert_eq!((step, got.model.as_str(), got.summary), (RouteStep::Session, "m3", valid_summary("session-won")));
        assert_eq!((refused.prompts().len(), truncated.prompts().len(), good.prompts().len()), (1, 2, 1), "a cut answer gets one shorter retry");
    }

    // Empty output (Maintainer) -> Valid (Session).
    {
        let empty = Arc::new(Scripted::answering(vec![String::new()]));
        let good = Arc::new(Scripted::answering(vec![valid_summary("after-empty")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: empty.clone() },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: good.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls past empty");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("after-empty")));
        assert_eq!((empty.prompts().len(), good.prompts().len()), (1, 1));
    }

    // Cancellation on Maintainer aborts immediately without trying Session.
    {
        let cancelled = Arc::new(Cancelled);
        let never = Arc::new(Scripted::answering(vec![valid_summary("should-not-run")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m1", context_window: 200_000, calibration: 1.0, sender: cancelled },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m2", context_window: 200_000, calibration: 1.0, sender: never.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let err = handoff.summarize(&messages, 100_000).await.err().expect("aborted");
        assert!(matches!(err, CompactError::Aborted), "{err:?}");
        assert!(never.prompts().is_empty(), "cancellation never falls to next route");
    }
}

#[tokio::test]
async fn incremental_summary_update_preserves_still_true_finding_and_replaces_corrected_finding() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let first_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- Verify timeout and retry defaults\n\n## Progress\n### Done\n- Inspected config and retry\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- Confirm retry override\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / MAX_RETRIES — initial read showed 3 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry limit";
    let second_summary = "## Goal\n- Verify timeout and retry defaults\n\n## Constraints & Preferences\n- (none)\n\n## User Messages\n- Verify timeout and retry defaults\n\n## Progress\n### Done\n- Inspected config and retry override\n\n### In Progress\n- (none)\n\n### Blocked\n- (none)\n\n## Key Decisions\n- (none)\n\n## Next Steps\n- (none)\n\n## Critical Context\n- `src/config.rs` / DEFAULT_TIMEOUT — confirmed 30s default timeout\n- `src/retry.rs` / effective_retries — corrected: production override raises limit to 5 retries\n\n## Relevant Files\n- src/config.rs: timeout default\n- src/retry.rs: retry override";

    let sender = Arc::new(Scripted::answering(vec![first_summary.to_owned(), second_summary.to_owned()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "opus",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let compactor = planned_compactor(SummaryMode::Session, 200_000, 1, resolver);
    let task = "Verify timeout and retry defaults";

    // Pass 1: initial findings established.
    let turn1 = vec![
        system("rules"),
        AgentMessage::user(task),
        AgentMessage::assistant(
            String::new(),
            vec![call("r1", "read", json!({ "path": "src/config.rs" })), call("r2", "read", json!({ "path": "src/retry.rs" }))],
        ),
        AgentMessage::tool_text("r1", "pub const DEFAULT_TIMEOUT: u64 = 30;", ToolKind::Normal),
        AgentMessage::tool_text("r2", "pub const MAX_RETRIES: u32 = 3;", ToolKind::Normal),
    ];
    let pass1 = compactor.compact(request(&turn1, false)).await.expect("pass 1");

    // Pass 2: a later read corrects MAX_RETRIES while DEFAULT_TIMEOUT remains true.
    let mut turn2 = pass1.messages.clone();
    turn2.push(AgentMessage::assistant(String::new(), vec![call("r3", "read", json!({ "path": "src/retry.rs", "offset": 40 }))]));
    turn2.push(AgentMessage::tool_text("r3", "pub fn effective_retries() -> u32 { 5 } // overrides MAX_RETRIES=3", ToolKind::Normal));
    let pass2 = compactor.compact(request(&turn2, false)).await.expect("pass 2");

    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(!prompts[0].contains("<previous-summary>"));
    assert!(prompts[1].contains("<previous-summary>"), "pass 2 incrementally updates pass 1 summary");
    assert!(prompts[1].contains("confirmed 30s default timeout"), "still-true finding carried into update prompt");
    assert!(prompts[1].contains("initial read showed 3 retries"), "prior finding visible to replace");
    assert!(prompts[1].contains("effective_retries() -> u32 { 5 }"), "correcting tool result reaches writer");
    assert!(prompts[1].contains("<active-request>") && prompts[1].contains(task));

    let summaries: Vec<&AgentMessage> = pass2.messages.iter().filter(|m| m.source == Some(Source::CompactSummary)).collect();
    assert_eq!(summaries.len(), 1, "only one summary message kept after incremental update");
    let final_summary = summaries[0].text();
    assert!(final_summary.contains("confirmed 30s default timeout"), "still-true finding survives");
    assert!(final_summary.contains("raises limit to 5 retries"), "corrected finding replaces stale one");
    assert!(!final_summary.contains("initial read showed 3 retries"), "stale finding removed");
}

#[tokio::test]
async fn shape_based_secrets_in_arguments_and_results_past_offset_300_are_redacted_before_slicing() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("redacted-shapes")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "openai",
        model: "gpt-summary",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    let pem_closed =
        "-----BEGIN RSA PRIVATE KEY-----\nMIIEowIBAAKCAQEA_PEM_SECRET_BODY_LINE_1\nMIIEowIBAAKCAQEA_PEM_SECRET_BODY_LINE_2\n-----END RSA PRIVATE KEY-----";
    let pem_unclosed = "-----BEGIN OPENSSH PRIVATE KEY-----\nb3BlbnNzaC1rZXktdjE_UNCLOSED_SSH_BODY_1\nQyNTUxOQAAACB_UNCLOSED_SSH_BODY_2";
    let result_body = format!(
        "{}\n{pem_closed}\nconn=postgres://svc_admin:PG_PASS_999@db.internal:5432/prod\ncache=redis://:REDIS_PW_888@cache.internal:6379\nopenai=sk-proj-OPENAI_SECRET_TOKEN_777\nanthropic=sk-ant-api03-ANTHROPIC_SECRET_666\ngithub=ghp_GITHUBSECRETTOKEN1234567890\npat=github_pat_PATSECRET1234567890abcdef\nslack=xoxb-1234567890-SLACKSECRET\naws=AKIAIOSFODNN7EXAMPLE\ngoogle=AIzaSyDaGmWKa4JsXZ-HjGw7ISLn_3namBGqeTA\njwt=eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiJ1c2VyMTIzIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c\nheader=Basic dXNlcjpwYXNz\nkeep_ssh=ssh://git@github.com/org/repo.git\nkeep_prose=Basic authentication and auth::refresh and task-notification\n{}\n{pem_unclosed}",
        "pad_line_before_offset_300\n".repeat(20),
        "middle_pad\n".repeat(300),
    );
    let arg_body = format!("{} postgres://u:ARG_DB_PASS@host/db sk-live-ARG_SK_TOKEN_123456 ghp_ARG_GHP_TOKEN_1234567890", "x".repeat(400));

    let messages = vec![
        AgentMessage::user("inspect secrets"),
        AgentMessage::assistant(String::new(), vec![call("s1", "read", json!({ "path": "id_rsa", "note": arg_body }))]),
        AgentMessage::tool_text("s1", &result_body, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 100_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    for leaked in [
        "PEM_SECRET_BODY",
        "UNCLOSED_SSH_BODY",
        "PG_PASS_999",
        "REDIS_PW_888",
        "OPENAI_SECRET_TOKEN_777",
        "ANTHROPIC_SECRET_666",
        "GITHUBSECRETTOKEN1234567890",
        "PATSECRET1234567890",
        "SLACKSECRET",
        "AKIAIOSFODNN7EXAMPLE",
        "AIzaSyDaGmWKa4JsXZ",
        "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV",
        "dXNlcjpwYXNz",
        "ARG_DB_PASS",
        "ARG_SK_TOKEN_123456",
        "ARG_GHP_TOKEN_1234567890",
    ] {
        assert!(!prompt.contains(leaked), "shape-based secret leaked to summarizer: {leaked}");
    }
    assert!(prompt.contains("postgres://[redacted]@db.internal:5432/prod"));
    assert!(prompt.contains("redis://[redacted]@cache.internal:6379"));
    assert!(prompt.contains("ssh://git@github.com/org/repo.git"), "user-only ssh URL preserved");
    assert!(prompt.contains("Basic authentication and auth::refresh and task-notification"), "benign prose and :: paths preserved");
}

#[tokio::test(start_paused = true)]
async fn a_request_past_its_deadline_fails_that_route_and_the_next_route_summarizes_the_whole_history() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let mut messages = vec![AgentMessage::user("timeout check")];
    for i in 0..16 {
        let id = format!("t{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("FACT_{i} {}", "word ".repeat(600)), ToolKind::Normal));
    }

    // The Maintainer's request stalls 200ms > 100ms: it expires as NextRoute and Session writes the summary.
    let maint = Arc::new(DelayedSender::new(vec![200], Vec::new()));
    let session = Arc::new(DelayedSender::new(
        vec![20],
        vec![SummaryResponse {
            text: valid_summary("session-after-timeout"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 40, output_tokens: 9, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        }],
    ));
    let resolver = Arc::new(MapResolver(vec![
        RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "slow", context_window: 200_000, calibration: 1.0, sender: maint.clone() },
        RouteSpec { step: RouteStep::Session, provider: "p", model: "big", context_window: 200_000, calibration: 1.0, sender: session.clone() },
    ]));
    let mut handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
    handoff.config.timeout_ms = Some(100);
    let (step, got) = handoff.summarize(&messages, 100_000).await.expect("falls to session after timeout");
    assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("session-after-timeout")));
    assert_eq!(maint.prompts().len(), 1, "the timed-out route is not asked again");
    let prompts = session.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("FACT_0 ") && prompts[0].contains("FACT_15 "), "session summarizes the whole history");
    assert_eq!(got.calls, 1);
    let usage = got.usage.expect("usage");
    assert_eq!((usage.input_tokens, usage.output_tokens), (40, 9));
}

#[tokio::test]
async fn usage_from_rejected_routes_and_fallen_back_forks_is_accumulated_into_generated_usage() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // Smart mode: warm fork (empty, cache-excluding: in=100, out=7, cache_read=900)
    // -> Maintainer refused (in=60, out=20)
    // -> Lighter succeeds (in=80, out=15, cache_read=2, input_excludes_cache=false).
    {
        fresh!(_meter, ctx, &NoAttachments);
        let mut messages = vec![AgentMessage::user("count all spent tokens")];
        for i in 0..10 {
            let id = format!("u{i}");
            messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
            messages.push(AgentMessage::tool_text(&id, &format!("USAGE-{i} {}", "word ".repeat(600)), ToolKind::Normal));
        }
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: "refused".into(),
            tool_call: false,
            stop: Some(StopReason::Refusal),
            usage: Some(Usage { input_tokens: 60, output_tokens: 20, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })]));
        // The fork was the session route's request: nothing isolated follows on it.
        let own = Arc::new(Scripted::answering(vec![valid_summary("never")]));
        let lighter = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: valid_summary("lighter-final"),
            tool_call: false,
            stop: Some(StopReason::EndTurn),
            usage: Some(Usage { input_tokens: 80, output_tokens: 15, cache_read_tokens: 2, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })]));
        let resolver = MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m-maint", context_window: 200_000, calibration: 1.0, sender: maint },
            RouteSpec { step: RouteStep::Lighter, provider: "p", model: "m-light", context_window: 200_000, calibration: 1.0, sender: lighter },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: own.clone() },
        ]);
        let cx = summary_run::SummarizeContext {
            fresh: &ctx,
            fork: &CacheExcludingFork,
            resolver: &resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 100_000,
            context_window: 200_000,
            summary_tokens: 6_000,
            conversation_input: &messages,
            active_request: None,
            timeout_ms: None,
            spent: None,
        };
        let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Smart, true)).await.expect("lighter succeeds");
        assert_eq!(step, RouteStep::Lighter);
        assert!(own.prompts().is_empty());
        assert!(!got.input_excludes_cache);
        let usage = got.usage.expect("accumulated usage");
        // CacheExcludingFork restated into input_excludes_cache=false: input = 100 + 900 = 1000.
        assert_eq!(usage.input_tokens, 1000 + 60 + 80);
        assert_eq!(usage.output_tokens, 7 + 20 + 15);
        assert_eq!(usage.cache_read_tokens, 900 + 2);
    }

    // Maintainer mode with warm cache: Maintainer rejected with usage -> Session warm fork succeeds -> usage summed.
    {
        fresh!(_meter, ctx, &NoAttachments);
        let messages = dialogue();
        let maint = Arc::new(OutcomeSender::with_outcomes(vec![Ok(SummaryResponse {
            text: "refused".into(),
            tool_call: false,
            stop: Some(StopReason::Refusal),
            usage: Some(Usage { input_tokens: 45, output_tokens: 8, ..Usage::default() }),
            input_excludes_cache: false,
            model: None,
        })]));
        let session = Arc::new(Scripted::answering(vec![valid_summary("unused-isolated")]));
        let resolver = MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "m-maint", context_window: 200_000, calibration: 1.0, sender: maint },
            RouteSpec { step: RouteStep::Session, provider: "p", model: "m", context_window: 200_000, calibration: 1.0, sender: session },
        ]);
        let fork = WarmFork { text: valid_summary("warm-fork-won"), stop: StopReason::EndTurn };
        let cx = summary_run::SummarizeContext {
            fresh: &ctx,
            fork: &fork,
            resolver: &resolver,
            reserve_tokens: 0,
            compact_budget_tokens: 100_000,
            hard_budget_tokens: 100_000,
            context_window: 200_000,
            summary_tokens: 6_000,
            conversation_input: &messages,
            active_request: None,
            timeout_ms: None,
            spent: None,
        };
        let (step, got) = summary_run::summarize_on_plan(&cx, &summary_run::plan(SummaryMode::Maintainer, true)).await.expect("warm fork recovers");
        assert_eq!((step, got.mode), (RouteStep::Session, "shared-prefix"));
        let usage = got.usage.expect("usage includes rejected maintainer");
        assert_eq!((usage.input_tokens, usage.output_tokens), (100 + 45, 7 + 8));
    }
}

#[tokio::test]
async fn unknown_route_window_succeeds_for_session_and_custom_routes_without_borrowing_session_window_for_other_routes() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    // A ~35K-token history.
    let mut messages = vec![AgentMessage::user("summarize unknown-window routes")];
    for i in 0..35 {
        let id = format!("w{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("WIN-{i} {}", "tokenword ".repeat(400)), ToolKind::Normal));
    }

    // A. Session route with context_window == 0 (unlisted summary model / header missing contextWindow):
    //    uses the session's own cx.context_window (200,000) and succeeds in Session mode.
    {
        let sender = Arc::new(Scripted::answering(vec![valid_summary("session-unknown-window")]));
        let resolver = Arc::new(MapResolver(vec![RouteSpec {
            step: RouteStep::Session,
            provider: "custom",
            model: "unlisted-model",
            context_window: 0,
            calibration: 1.0,
            sender: sender.clone(),
        }]));
        let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("session route with unknown window succeeds");
        assert_eq!((step, got.summary), (RouteStep::Session, valid_summary("session-unknown-window")));
        assert_eq!(sender.prompts().len(), 1, "session route uses its own 200K window");
    }

    // B. Custom/unlisted Maintainer route with context_window == 0 on a 200K session: no window is assumed
    //    for it, so it is sent the whole history in one request.
    {
        let maint = Arc::new(Scripted::answering(vec![valid_summary("maint-whole")]));
        let session = Arc::new(Scripted::answering(vec![valid_summary("unused-session")]));
        let resolver = Arc::new(MapResolver(vec![
            RouteSpec { step: RouteStep::Maintainer, provider: "custom", model: "unlisted-maint", context_window: 0, calibration: 1.0, sender: maint.clone() },
            RouteSpec { step: RouteStep::Session, provider: "anthropic", model: "opus", context_window: 200_000, calibration: 1.0, sender: session.clone() },
        ]));
        let handoff = planned_handoff(SummaryMode::Maintainer, 200_000, 1, resolver);
        let (step, got) = handoff.summarize(&messages, 100_000).await.expect("custom maintainer with unknown window succeeds");
        assert_eq!((step, got.calls), (RouteStep::Maintainer, 1));
        let prompts = maint.prompts();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("WIN-0 ") && prompts[0].contains("WIN-34 "), "the whole history in the one request");
        assert!(session.prompts().is_empty());
    }
}

#[tokio::test]
async fn schema_repair_takes_the_goal_from_the_active_request() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let active_task = "Deploy the blue-green cutover script";
    // The answer omits `## Goal` and triggers schema repair.
    let sender = Arc::new(Scripted::answering(vec!["Found stale lockfile in deploy/cutover.sh blocking step 2.".to_owned()]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "p",
        model: "m",
        context_window: 200_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 200_000, 1, resolver);

    let mut messages = Vec::new();
    for i in 0..10 {
        let id = format!("g{i}");
        messages.push(AgentMessage::user(format!("older unrelated prompt {i}")));
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("f{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &format!("RECORD-{i} {}", "word ".repeat(550)), ToolKind::Normal));
    }
    messages.push(AgentMessage::user(active_task));

    let (_, got) = handoff.summarize(&messages, 100_000).await.expect("repaired");
    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("<active-request>") && prompts[0].contains(active_task), "the request carries orientation");
    assert!(got.repaired);
    assert!(summary_is_schema_valid(&got.summary), "{}", got.summary);
    assert!(got.summary.contains(&format!("## Goal\n- {active_task}")), "repaired Goal must come from active_request, got:\n{}", got.summary);
}

#[tokio::test]
async fn isolated_summary_keeps_typical_file_reads_whole_for_handoff() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let sender = Arc::new(Scripted::answering(vec![valid_summary("full-read")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "google",
        model: "gemini-2.5-pro",
        context_window: 256_000,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let handoff = planned_handoff(SummaryMode::Session, 256_000, 1, resolver);

    // ~18 KB file read (median ACP read is ~13.5 KB, p90 ~27 KB) with the decisive finding in the middle,
    // which the old 4,000-head / 1,500-tail cut dropped before the isolated summarizer ever saw it.
    let file_body = format!(
        "{}\nfn check_rollover_guard() {{ /* DECISIVE_MIDDLE_FINDING_LINE_420 */ }}\n{}",
        "let padding_head = 1;\n".repeat(400),
        "let padding_tail = 2;\n".repeat(400),
    );
    assert!(file_body.len() > 16_000 && file_body.len() < 24_000);

    let messages = vec![
        AgentMessage::user("Fix the rollover loop"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/runs.rs" }))]),
        AgentMessage::tool_text("r1", &file_body, ToolKind::Normal),
    ];

    handoff.summarize(&messages, 38_400).await.expect("summarizes");
    let prompt = &sender.prompts()[0];
    assert!(prompt.contains("DECISIVE_MIDDLE_FINDING_LINE_420"), "middle of a ~18 KB read must reach the isolated summarizer: {prompt}");
    assert!(!prompt.contains("chars omitted"), "typical ~18 KB file read must not be cropped: {prompt}");
}

/// Compares the sent output cap against the remaining-room formula on the metered prompt because the exact room depends on the meter's token count.
#[tokio::test]
async fn isolated_summary_narrows_provider_limit_to_remaining_window_room() {
    use mixdog_agent::compact::summary_run::ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS;
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_agent::compact::summary_run::isolated_summary_output_tokens;
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor, ModelCaps};
    use mixdog_ai::providers::compat::chat::CustomReplay;
    use mixdog_ai::providers::compat::{CompatChatCodec, CompatConfig, CompatProfile};
    use mixdog_ai::providers::custom;
    use mixdog_core_api::domain::provider::{Content, Message, ModelRequest, RequestOptions, WireCodec};

    assert_eq!(isolated_summary_output_tokens(256_000, 38_400), ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS);
    assert_eq!(isolated_summary_output_tokens(256_000, 8_000), 8_000);
    assert_eq!(isolated_summary_output_tokens(12_000, 100_000), 1_800);

    struct WireCapture {
        codec: Arc<dyn WireCodec>,
        model_max_output_tokens: Option<u32>,
        reply: String,
        reply_tokens: u64,
        calls: Mutex<Vec<(Option<u64>, Option<u64>, Value, String, String)>>,
    }

    #[async_trait]
    impl SummarySender for WireCapture {
        async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
            let request = ModelRequest {
                model: call.model.clone(),
                messages: vec![Message::new(Role::System, Content::Text(system.into())), Message::new(Role::User, Content::Text(prompt.into()))],
                tools: Vec::new(),
                options: RequestOptions {
                    model_max_output_tokens: self.model_max_output_tokens,
                    max_output_tokens_override: call.max_output_tokens.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                    max_output_tokens_at_most: call.max_output_tokens_at_most.map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
                    ..RequestOptions::default()
                },
            };
            let body: Value = serde_json::from_slice(&self.codec.encode(&request).expect("encodes").body).expect("json body");
            let wire_limit = body.get("max_tokens").and_then(Value::as_u64);
            let stop = if wire_limit.is_some_and(|limit| self.reply_tokens > limit) { StopReason::MaxTokens } else { StopReason::EndTurn };
            self.calls.lock().unwrap().push((call.max_output_tokens, call.max_output_tokens_at_most, body, system.to_owned(), prompt.to_owned()));
            Ok(SummaryResponse { text: self.reply.clone(), tool_call: false, stop: Some(stop), usage: None, input_excludes_cache: false, model: None })
        }
    }

    let custom_chat = || custom::chat_codec("custom-vllm", "https://llm.example.test/v1", CustomReplay(Arc::new(|_: &ModelRequest| false)));
    let anthropic_with = |cap: u32| -> Arc<dyn WireCodec> {
        let config = AnthropicConfig::new(Arc::new(move |_: &str| Some(ModelCaps { max_output_tokens: Some(cap), ..ModelCaps::default() })));
        Arc::new(AnthropicCodec::new(Flavor::ApiKey, config))
    };

    fresh!(meter, _ctx, &NoAttachments);
    // The prompt is counted with the 0.85 headroom its own budget is sized by, so an estimate that runs low still fits.
    let room = |window: u64, prompt_tokens: u64, calibration: f64| window - ((prompt_tokens as f64) * calibration / 0.85).ceil() as u64;
    let measure = |system: &str, prompt: &str| {
        let mut sys = AgentMessage::user(system);
        sys.message.role = Role::System;
        meter.messages(&[sys, AgentMessage::user(prompt)])
    };

    // 1. Failing uncommitted request: custom chat-compatible (`OutputLimit::MaxTokens`, default model_max_output_tokens = 16,384)
    //    on a 20,000-token window with a ~9k-token prompt. Without narrowing, prompt (~9k) + 16,384 > 20,000 (400 -> CompactFailed).
    //    Unlike HEAD (which capped to the 3,000 reserve), the wire carries the full remaining room (window - calibrated prompt).
    let medium_body = "finding ".repeat(4_000);
    let medium_messages = vec![
        AgentMessage::user("Investigate all callers"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/lib.rs" }))]),
        AgentMessage::tool_text("r1", &medium_body, ToolKind::Normal),
    ];
    let small_sender = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(16_384),
        reply: valid_summary("window-fit"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let small_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "qwen-20k",
        context_window: 20_000,
        calibration: 1.0,
        sender: small_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, small_resolver).summarize(&medium_messages, 100_000).await.expect("summarizes on 20k custom chat route");
    {
        let calls = small_sender.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (override_cap, at_most, body, system, prompt) = &calls[0];
        let prompt_tokens = measure(system, prompt);
        let expected_room = room(20_000, prompt_tokens, 1.0);
        assert!(prompt_tokens + 16_384 > 20_000, "test setup must overflow 20k window when uncapped (prompt={prompt_tokens})");
        assert_eq!(*override_cap, None);
        assert_eq!(*at_most, Some(expected_room));
        let sent_limit = body["max_tokens"].as_u64().expect("max_tokens sent");
        assert_eq!(sent_limit, expected_room);
        assert!(prompt_tokens + sent_limit < 20_000, "prompt + max_tokens fits 20k window with room for the estimate to run low");
        assert!(sent_limit > 3_000, "must not cut to HEAD's reserve, 15% of the 20,000 window ({sent_limit})");
        assert!(sent_limit < 16_384, "must narrow below custom default ({sent_limit})");
    }

    // Calibration > 1.0 scales the estimated prompt tokens before subtracting from the window.
    let cal_sender = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(16_384),
        reply: valid_summary("calibrated"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let cal_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "qwen-20k",
        context_window: 20_000,
        calibration: 1.25,
        sender: cal_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, cal_resolver).summarize(&medium_messages, 100_000).await.expect("summarizes with calibration");
    {
        let calls = cal_sender.calls.lock().unwrap();
        let (_, at_most, body, system, prompt) = &calls[0];
        let expected_room = room(20_000, measure(system, prompt), 1.25);
        assert_eq!(*at_most, Some(expected_room));
        assert_eq!(body["max_tokens"], expected_room);
    }

    // 2. Failing-at-HEAD Anthropic route: at HEAD `output_cap` was `None` on Anthropic, so a 64,000-limit
    //    model on a 70,000-token window with a ~9k-token prompt sent `max_tokens = 64,000` (prompt + 64,000 > 70,000).
    //    With `max_output_tokens_at_most`, the wire narrows `max_tokens` to `70,000 - prompt_tokens`.
    let tight_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(64_000),
        model_max_output_tokens: None,
        reply: valid_summary("tight-anthropic"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let tight_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-sonnet-4-6",
        context_window: 70_000,
        calibration: 1.0,
        sender: tight_anthropic.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 70_000, 1, tight_anthropic_resolver)
        .summarize(&medium_messages, 100_000)
        .await
        .expect("summarizes on 70k Anthropic route without overflowing window");
    {
        let calls = tight_anthropic.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        let (override_cap, at_most, body, system, prompt) = &calls[0];
        let prompt_tokens = measure(system, prompt);
        let expected_room = room(70_000, prompt_tokens, 1.0);
        assert!(prompt_tokens + 64_000 > 70_000, "HEAD's uncapped 64k would overflow 70k window (prompt={prompt_tokens})");
        assert_eq!(*override_cap, None);
        assert_eq!(*at_most, Some(expected_room));
        assert_eq!(body["max_tokens"], expected_room);
    }

    // 3. Large-window Anthropic route: keeps the model's 64,000 limit when remaining room allows,
    //    so a summary longer than 16,384 tokens is accepted whole instead of being cut.
    let small_messages = vec![
        AgentMessage::user("Investigate all callers"),
        AgentMessage::assistant(String::new(), vec![call("r1", "read", json!({ "file_path": "src/lib.rs" }))]),
        AgentMessage::tool_text("r1", "pub fn main_logic() {}", ToolKind::Normal),
    ];
    let long_summary =
        valid_summary("long-anthropic").replace("## Next Steps\n- (none)", &format!("## Next Steps\n{}", "- step alpha beta gamma delta\n".repeat(3_500)));
    let long_summary_tokens = meter.messages(&[AgentMessage::user(&long_summary)]);
    assert!(long_summary_tokens > ISOLATED_SUMMARY_MAX_OUTPUT_TOKENS, "summary must exceed 16,384 tokens (got {long_summary_tokens})");
    assert!(long_summary_tokens < 64_000, "summary must fit 64,000 model limit (got {long_summary_tokens})");
    let large_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(64_000),
        model_max_output_tokens: None,
        reply: long_summary.clone(),
        reply_tokens: long_summary_tokens,
        calls: Mutex::new(Vec::new()),
    });
    let large_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-sonnet-4-6",
        context_window: 200_000,
        calibration: 1.0,
        sender: large_anthropic.clone(),
    }]));
    let (_, generated) = planned_handoff(SummaryMode::Session, 200_000, 1, large_anthropic_resolver)
        .summarize(&small_messages, 64_000)
        .await
        .expect("large-window Anthropic summary >16,384 tokens must be accepted whole");
    assert_eq!(large_anthropic.calls.lock().unwrap()[0].2["max_tokens"], 64_000);
    assert_eq!(generated.summary.matches("- step alpha").count(), 3_500);

    // 3. Low model limit is never raised, and a route that sent no limit at HEAD still sends none.
    let low_chat = Arc::new(WireCapture {
        codec: custom_chat(),
        model_max_output_tokens: Some(4_096),
        reply: valid_summary("low-chat"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let low_chat_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "custom-vllm",
        model: "low-out",
        context_window: 256_000,
        calibration: 1.0,
        sender: low_chat.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 256_000, 1, low_chat_resolver).summarize(&small_messages, 38_400).await.expect("summarizes on low-limit chat route");
    assert_eq!(low_chat.calls.lock().unwrap()[0].2["max_tokens"], 4_096);

    let low_anthropic = Arc::new(WireCapture {
        codec: anthropic_with(8_192),
        model_max_output_tokens: None,
        reply: valid_summary("low-anthropic"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let low_anthropic_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-3-5-haiku",
        context_window: 200_000,
        calibration: 1.0,
        sender: low_anthropic.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 200_000, 1, low_anthropic_resolver)
        .summarize(&small_messages, 38_400)
        .await
        .expect("summarizes on low-limit anthropic route");
    assert_eq!(low_anthropic.calls.lock().unwrap()[0].2["max_tokens"], 8_192);

    let openrouter_sender = Arc::new(WireCapture {
        codec: Arc::new(CompatChatCodec::new(CompatProfile::openrouter(), CompatConfig::default())),
        model_max_output_tokens: None,
        reply: valid_summary("openrouter"),
        reply_tokens: 100,
        calls: Mutex::new(Vec::new()),
    });
    let openrouter_resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "openrouter",
        model: "openai/gpt-4.1",
        context_window: 20_000,
        calibration: 1.0,
        sender: openrouter_sender.clone(),
    }]));
    planned_handoff(SummaryMode::Session, 20_000, 1, openrouter_resolver)
        .summarize(&small_messages, 100_000)
        .await
        .expect("summarizes on openrouter without injecting max_tokens");
    assert!(openrouter_sender.calls.lock().unwrap()[0].2.get("max_tokens").is_none());
}

/// Defect caught: a route too small for the history accepted it with its older reads cut, although the next
/// route holds it whole: the finding in the middle of a read never reached the summary.
#[tokio::test]
async fn a_history_the_next_route_holds_whole_is_not_sent_cut_to_a_smaller_route_tried_first() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;

    let small = Arc::new(Scripted::answering(vec![valid_summary("small")]));
    let large = Arc::new(Scripted::answering(vec![valid_summary("large")]));
    let resolver = Arc::new(MapResolver(vec![
        RouteSpec { step: RouteStep::Maintainer, provider: "p", model: "small-maintainer", context_window: 32_000, calibration: 1.0, sender: small.clone() },
        RouteSpec { step: RouteStep::Session, provider: "anthropic", model: "huge", context_window: 2_000_000, calibration: 1.0, sender: large.clone() },
    ]));
    let mut messages = vec![AgentMessage::user("find why the retry is unsafe")];
    for i in 0..5 {
        let id = format!("r{i:02}");
        let body = format!("{}\nMIDDLE-FINDING-{i:02}\n{}", "alpha beta gamma delta epsilon\n".repeat(600), "alpha beta gamma delta epsilon\n".repeat(600));
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "path": format!("{id}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, &body, ToolKind::Normal));
    }
    let (step, _) =
        planned_handoff(SummaryMode::Maintainer, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("the larger route summarizes it");
    assert_eq!(step, RouteStep::Session);
    assert_eq!(small.prompts().len(), 0, "the route it does not fit is sent nothing");
    let prompts = large.prompts();
    assert_eq!(prompts.len(), 1);
    for i in 0..5 {
        assert!(prompts[0].contains(&format!("MIDDLE-FINDING-{i:02}")), "read {i} reaches the summary whole");
    }
    assert!(!prompts[0].contains("chars omitted"));
}

/// A tool body whose middle is lost when it is cut.
fn long_body(tag: &str) -> String {
    let filler = "alpha beta gamma delta epsilon\n".repeat(300);
    format!("{tag}_HEAD\n{filler}{tag}_MIDDLE\n{filler}{tag}_TAIL")
}

/// Tool groups an isolated summary reads whole.
const WHOLE_GROUPS: usize = 5;

/// A conversation with an earlier summary, one long result of each kind before the newest tool groups, and those.
fn long_history() -> Vec<AgentMessage> {
    let mut messages = vec![
        AgentMessage::sourced(Source::CompactSummary, valid_summary("EARLIER_SUMMARY")),
        AgentMessage::user(long_body("USER")),
        AgentMessage::assistant(long_body("PROSE"), Vec::new()),
    ];
    let mut push = |id: &str, name: &str, args: Value, body: String, kind: ToolKind| {
        messages.push(AgentMessage::assistant(String::new(), vec![call(id, name, args)]));
        messages.push(AgentMessage::tool_text(id, body, kind));
    };
    let batch = format!("read 2 (1 failed)\n\nsrc/batch.rs [ok]\n{}\n\nsrc/gone.rs [error]\nError: cannot read src/gone.rs (ENOENT)", long_body("BATCH"));
    push("answer", "ask_user", json!({ "question": "Which way?" }), long_body("ANSWER"), ToolKind::Normal);
    push("old_read", "read", json!({ "file_path": "src/old_read.rs", "offset": 40 }), long_body("OLD_READ"), ToolKind::Normal);
    push("old_batch", "read", json!({ "file_path": ["src/batch.rs", "src/gone.rs"] }), batch, ToolKind::Normal);
    push("old_grep", "grep", json!({ "pattern": "OLD_PATTERN" }), long_body("OLD_GREP"), ToolKind::Normal);
    push("failed_read", "read", json!({ "file_path": "src/denied.rs" }), long_body("FAILED_READ"), ToolKind::Error);
    push("old_shell", "shell", json!({ "command": "cargo nextest run" }), long_body("SHELL"), ToolKind::Normal);
    push("old_edit", "edit", json!({ "file_path": "src/changed.rs", "new_string": long_body("EDIT_ARGS") }), long_body("EDIT"), ToolKind::Normal);
    push("korean", "shell", json!({ "command": "type report.txt" }), format!("KOREAN_HEAD{}KOREAN_TAIL", "빌드 기록 ".repeat(1_000)), ToolKind::Normal);
    for i in 0..WHOLE_GROUPS {
        push(&format!("new_{i}"), "read", json!({ "file_path": format!("src/new_{i}.rs") }), long_body(&format!("NEW_{i}")), ToolKind::Normal);
    }
    messages.push(AgentMessage::user("carry on"));
    messages
}

fn own_route(sender: &Arc<Scripted>) -> RouteSpec {
    RouteSpec { step: summary_run::RouteStep::Session, provider: "p", model: "m", context_window: 2_000_000, calibration: 1.0, sender: sender.clone() }
}

fn assert_old_bodies_cut_and_the_rest_whole(prompt: &str) {
    for cut in ["OLD_READ", "BATCH", "OLD_GREP", "FAILED_READ", "SHELL", "EDIT"] {
        assert!(prompt.contains(&format!("{cut}_HEAD")) && prompt.contains(&format!("{cut}_TAIL")), "{cut} keeps its start and end");
        assert!(!prompt.contains(&format!("{cut}_MIDDLE")), "{cut} is cut");
    }
    assert_eq!(prompt.matches("chars omitted]").count(), 7, "each cut says so, and nothing else is cut");
    for id in ["old_read", "old_batch", "old_grep", "failed_read", "old_shell", "old_edit", "korean"] {
        let result = result_of(prompt, id);
        assert!(mixdog_js::utf16_len(result) <= 2_000, "{id} has {} characters", mixdog_js::utf16_len(result));
    }
    assert!(prompt.contains("KOREAN_HEAD") && prompt.contains("KOREAN_TAIL"));
    for named in
        ["{\"file_path\":\"src/old_read.rs\",\"offset\":40}", "[\"src/batch.rs\",\"src/gone.rs\"]", "OLD_PATTERN", "Error: cannot read src/gone.rs (ENOENT)"]
    {
        assert!(prompt.contains(named), "{named} missing");
    }
    assert!(prompt.contains("- EARLIER_SUMMARY") && prompt.contains("- parsed EARLIER_SUMMARY"), "the previous summary");
    let newest = (0..WHOLE_GROUPS).map(|i| format!("NEW_{i}"));
    for whole in ["USER", "PROSE", "ANSWER"].into_iter().map(str::to_owned).chain(newest) {
        assert!(prompt.contains(&long_body(&whole)), "{whole} is whole");
    }
    assert!(prompt.contains("EDIT_ARGS_MIDDLE"), "an edit's arguments are whole");
}

/// What the summary reads of the result of call `id`.
fn result_of<'a>(prompt: &'a str, id: &str) -> &'a str {
    let call = &prompt[prompt.find(&format!(" id={id}]\narguments:")).unwrap_or_else(|| panic!("{id} missing"))..];
    let label = call.find("\n[tool result").expect("a result") + 1;
    let body = &call[label + call[label..].find('\n').expect("a body") + 1..];
    let end = body.match_indices('\n').find(|(at, _)| {
        let next = &body[at + 1..];
        let digits = next.bytes().take_while(u8::is_ascii_digit).count();
        next.starts_with("</conversation-history>") || (digits > 0 && (next[digits..].starts_with(". assistant:\n") || next[digits..].starts_with(". user:\n")))
    });
    &body[..end.expect("an end").0]
}

/// Defect caught: a summary written on a route that reads no cache was sent every old read and search in full, though its
/// window had room.
#[tokio::test]
async fn a_cold_summary_cuts_every_old_tool_result_and_nothing_else() {
    let sender = Arc::new(Scripted::answering(vec![valid_summary("cold")]));
    let resolver = Arc::new(MapResolver(vec![own_route(&sender)]));
    let (_, done) = planned_handoff(summary_run::SummaryMode::Session, 2_000_000, 1, resolver).summarize(&long_history(), 500_000).await.expect("summarizes");
    assert_eq!((done.mode, done.shared_prefix_fallback), ("isolated", Some("cold_cache")));
    let prompts = sender.prompts();
    assert_eq!(prompts.len(), 1);
    assert_old_bodies_cut_and_the_rest_whole(&prompts[0]);
}

/// Defect caught: an old search that answered as a whole lost the error of a path, item or folder inside it when its middle
/// was cut.
#[tokio::test]
async fn a_cold_summary_keeps_the_errors_inside_an_old_result_that_succeeded() {
    let gone = "Error: path does not exist: src/gone (ENOENT)\nLocate with find on the basename before retrying.";
    let unindexed = "Error: code_graph: file not found: src/lost.rs";
    let grep = format!("# grep src/a\n{}\n\n# grep src/gone\n{gone}\n\n# grep src/b\n{}", long_body("GREP_A"), long_body("GREP_B"));
    let graph = format!(
        "# outline src/x.rs\n# project core [D:/core]\n{}\n\n# outline src/lost.rs\n# project core [D:/core]\n{unindexed}\n\n# outline src/y.rs\n# project core [D:/core]\n{}",
        long_body("GRAPH_X"),
        long_body("GRAPH_Y")
    );
    let denied: String = (0..80).map(|i| format!("\n[warning] readdir failed (EACCES): D:/locked/folder_{i:02}/with/a/long/enough/name")).collect();
    let list = format!("{}{denied}", long_body("LIST"));
    let missing = (0..80).map(|i| format!("directory does not exist: D:/absent/folder_{i:02}")).collect::<Vec<_>>().join(" | ");
    let glob = format!("{}\n... [warning] {missing}", long_body("GLOB"));

    let mut messages = vec![AgentMessage::user("search")];
    let old = [
        ("g", "grep", json!({ "pattern": "x", "path": ["src/a", "src/gone", "src/b"] }), grep),
        ("c", "code_graph", json!({ "mode": "outline", "files": ["src/x.rs", "src/lost.rs", "src/y.rs"] }), graph),
        ("l", "list", json!({ "path": "D:/locked" }), list.clone()),
        ("b", "glob", json!({ "pattern": ["a/**", "b/**"] }), glob.clone()),
    ];
    let newer = (0..WHOLE_GROUPS).map(|i| (format!("n{i}"), "read".to_owned(), json!({ "file_path": "src/new.rs" }), "1\tnew".to_owned()));
    for (id, name, args, body) in old.map(|(id, name, args, body)| (id.to_owned(), name.to_owned(), args, body)).into_iter().chain(newer) {
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, &name, args)]));
        messages.push(AgentMessage::tool_text(&id, body, ToolKind::Normal));
    }
    messages.push(AgentMessage::user("carry on"));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("cold")]));
    let resolver = Arc::new(MapResolver(vec![own_route(&sender)]));
    planned_handoff(summary_run::SummaryMode::Session, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];
    assert!(prompt.contains(&format!("# grep src/gone\n{gone}\n\n# grep src/b\nGREP_B_HEAD")), "the missing path's section is whole");
    assert!(
        prompt.contains(&format!("# outline src/lost.rs\n# project core [D:/core]\n{unindexed}\n\n# outline src/y.rs")),
        "the failed item's section is whole"
    );
    for cut in ["GREP_A", "GREP_B", "GRAPH_X", "GRAPH_Y"] {
        assert!(prompt.contains(&format!("{cut}_HEAD")) && prompt.contains(&format!("{cut}_TAIL")), "{cut} keeps its start and end");
        assert!(!prompt.contains(&format!("{cut}_MIDDLE")), "{cut} is cut");
    }
    assert!(!prompt.contains(&list) && denied.lines().all(|line| prompt.contains(line)), "the folders that could not be read are all named");
    assert!(!prompt.contains(&glob) && prompt.contains(&format!("... [warning] {missing}")), "the folders that do not exist are all named");
}

/// Defect caught: a cut result lost the line that says what failed, or its exit code, where they stood in its middle; and a
/// batch of many files the names of those in it.
#[tokio::test]
async fn a_cut_result_keeps_what_failed_and_the_files_it_was_of() {
    let filler = "\n   Compiling some-crate v0.1.0\n".repeat(150);
    let failures = [
        "error[E0308]: mismatched types",
        "thread 'rules::keeps' panicked at src/rules.rs:41:9:\nassertion `left == right` failed: the tail\n  left: 3\n right: 4",
        "        FAIL [   0.2s] mixdog-agent rules::keeps",
        "TypeError: x is not a function",
        "오류: 파일을 찾을 수 없습니다",
        "process exited with code 101",
        "test result: ok. 41 passed; 0 failed",
    ];
    let log = format!("[exit code: 1]\n\n{filler}{}\n{filler}", failures.join(&format!("\n{filler}")));
    let one_line = format!("{}\nError: disk full{}{}", "a ".repeat(4_000), " b".repeat(4_000), "\nc".repeat(800));
    let rows = "1\tlet error: Failed = failed();\n".repeat(100);
    let many: String = (0..12).map(|i| format!("\n\nsrc/part_{i:02}.rs [ok]\n{rows}")).collect();
    let batch = format!("read 13 (1 failed){many}\n\nsrc/gone.rs [error]\nError: cannot read src/gone.rs (ENOENT)");
    let old = [
        ("log", "shell", json!({ "command": "cargo nextest run" }), log.clone(), ToolKind::Error),
        ("line", "call_tool", json!({ "name": "disk" }), one_line, ToolKind::Normal),
        ("batch", "read", json!({ "file_path": ["src/part_*.rs", "src/gone.rs"] }), batch, ToolKind::Normal),
    ];
    let newer = (0..WHOLE_GROUPS).map(|_| ("n", "read", json!({ "file_path": "src/new.rs" }), "1\tnew".to_owned(), ToolKind::Normal));
    let mut messages = vec![AgentMessage::user("build it")];
    for (id, name, args, body, kind) in old.into_iter().chain(newer) {
        messages.push(AgentMessage::assistant(String::new(), vec![call(id, name, args)]));
        messages.push(AgentMessage::tool_text(id, body, kind));
    }
    messages.push(AgentMessage::user("carry on"));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("cold")]));
    let resolver = Arc::new(MapResolver(vec![own_route(&sender)]));
    planned_handoff(summary_run::SummaryMode::Session, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("summarizes");
    let prompt = &sender.prompts()[0];

    let kept = result_of(prompt, "log");
    assert!(kept.starts_with("[exit code: 1]\n"));
    for failure in failures {
        assert!(kept.contains(failure), "{failure} missing:\n{kept}");
    }
    let shown: usize = failures.iter().flat_map(|failure| failure.lines()).map(|line| line.chars().count()).sum();
    let omitted: usize = kept.split_once("… [").and_then(|(_, rest)| rest.split_once(" chars omitted]")).expect("a mark").0.parse().expect("a count");
    let head_and_tail = kept.split_once("\n… [").unwrap().0.chars().count() + kept.rsplit_once("\n…\n").unwrap().1.chars().count();
    assert_eq!(omitted + head_and_tail + shown, log.trim_end().chars().count(), "the mark counts what is missing");

    let line = result_of(prompt, "line");
    assert!(line.contains("Error: disk full") && line.len() < 2_500, "the start of the line that reports the failure, not all of it");

    let files = result_of(prompt, "batch");
    assert!((0..12).all(|i| files.contains(&format!("src/part_{i:02}.rs [ok]"))), "every file read is named");
    assert!(files.contains("src/gone.rs [error]\nError: cannot read src/gone.rs (ENOENT)"));
    assert!(files.len() < 3_000, "code that speaks of errors is not a failure");
}

/// What an isolated summary reads of `old` results, each `(id, tool, arguments, result)`, with newer ones after them.
async fn cold_prompt(old: Vec<(&str, &str, Value, AgentMessage)>) -> String {
    let mut messages = vec![AgentMessage::user("go")];
    for (id, name, args, result) in old {
        messages.push(AgentMessage::assistant(String::new(), vec![call(id, name, args)]));
        messages.push(result);
    }
    for i in 0..WHOLE_GROUPS {
        messages.extend(group(&format!("newer_{i}"), "1\tnew"));
    }
    messages.push(AgentMessage::user("carry on"));
    let sender = Arc::new(Scripted::answering(vec![valid_summary("cold")]));
    let resolver = Arc::new(MapResolver(vec![own_route(&sender)]));
    planned_handoff(summary_run::SummaryMode::Session, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("summarizes");
    sender.prompts().remove(0)
}

fn answered(id: &str, body: impl AsRef<str>) -> AgentMessage {
    AgentMessage::tool_text(id, body.as_ref(), ToolKind::Normal)
}

/// Defect caught: a header split by the end of the head, with less room left for it than the head already shows, ended the
/// compaction in a panic.
#[tokio::test]
async fn a_header_split_by_the_head_never_ends_the_compaction() {
    let mut old = Vec::new();
    let ids: Vec<String> = (0..60).map(|room| format!("grep_{room}")).collect();
    for (room, id) in ids.iter().enumerate() {
        let header = format!("# grep src/{}", "h".repeat(100));
        let lead = format!("# grep src/first\n{}\n\n", "a".repeat(1_120 - 17));
        let failure = format!("Error: {}", "e".repeat(6_000 - room - 1 - 7));
        let body = format!("{lead}{header}\n{failure}\n{}", "row\n".repeat(400));
        old.push((id.as_str(), "grep", json!({ "pattern": "x" }), answered(id, body)));
    }
    let prompt = cold_prompt(old).await;
    for id in &ids {
        assert!(result_of(&prompt, id).contains("Error: eee"));
    }
}

/// Defect caught: the note naming the file that holds the whole of a cut output was itself cut out.
#[tokio::test]
async fn a_cut_result_still_names_the_file_with_the_whole_output() {
    let rows = "a row of output\n".repeat(130);
    let marker = "[… 696 lines, 21.8 KB omitted: lines 11-706 — read with offset/limit or grep, full log: C:/data/jobs/task-1.stdout.log]";
    let notes = [
        marker,
        "[full stdout: C:/data/tool-results/ab.txt (90000 bytes) — use read to recover]",
        "[preview of 8000 chars; full output: C:/data/tool-results/cd.txt]",
        "[full output saved at C:/data/tool-results/ef.txt; this agent's inline text limit is 16 KB.]",
        "[tool output offloaded: grep → C:/data/tool-results/gh.txt (90 KB, 1200 lines)]",
        "log: C:/data/scratch/jobs/task-2.{stdout,stderr}.log",
    ];
    let noisy = format!("[exit code: 1]\n\n{rows}{marker}\n{}\n{rows}", (0..400).map(|i| format!("error: case {i} went wrong\n")).collect::<String>());
    let mut old = vec![("noisy", "shell", json!({ "command": "cargo test" }), answered("noisy", noisy))];
    let ids: Vec<String> = (0..notes.len()).map(|i| format!("note_{i}")).collect();
    for (id, note) in ids.iter().zip(notes) {
        let tool = if note.starts_with("[tool output") { "grep" } else { "shell" };
        old.push((id.as_str(), tool, json!({ "command": "run" }), answered(id, format!("{rows}{note}\n{rows}"))));
    }
    let prompt = cold_prompt(old).await;
    assert!(result_of(&prompt, "noisy").contains(marker), "failures do not push it out");
    for (id, note) in ids.iter().zip(notes) {
        let kept = result_of(&prompt, id);
        assert!(kept.contains(note) && kept.contains("chars omitted]"), "{note} missing:\n{kept}");
    }
}

/// Defect caught: counts of no failure, a zero exit code, prose and printed source were kept as failures, and filled the room
/// before the failure the command ended on.
#[tokio::test]
async fn a_cut_result_keeps_the_failures_a_command_ended_on_and_no_noise() {
    let filler = "   Compiling some-crate v0.1.0\n".repeat(80);
    let noise = [
        "0 failed, 0 errors",
        "exit code: 0",
        "the retry failed once and then it went on",
        "    Err(error) => return Err(format!(\"failed: {error}\")),",
        "실패한 요청은 다시 보낸다",
    ];
    let quiet = format!("[exit code: 0]\n\n{filler}{}\n{filler}", noise.join("\n"));
    let late = "error[E0425]: cannot find value `tail` in this scope";
    let crowded: String = (0..600).map(|i| format!("error: expected by case {i}\n")).collect();
    let crowded = format!("[exit code: 101]\n\n{filler}{crowded}{late}\n{filler}");
    let diff = format!("[exit code: 0]\n\n{filler}+    error: None,\n-FAILED = 1\nsrc/a.rs:12: panicked at x\n40\terror: text\n{filler}");
    let shell = |command: &str| json!({ "command": command });
    let prompt = cold_prompt(vec![
        ("quiet", "shell", shell("cargo test"), answered("quiet", quiet)),
        ("crowded", "shell", shell("cargo build"), answered("crowded", &crowded)),
        ("diff", "shell", shell("git --no-pager diff HEAD~1; rg -n error src"), answered("diff", diff)),
    ])
    .await;
    for id in ["quiet", "diff"] {
        assert!(!result_of(&prompt, id).contains("lines kept from there"), "{id}:\n{}", result_of(&prompt, id));
    }
    let kept = result_of(&prompt, "crowded");
    assert!(kept.contains(late) && kept.contains("by case 599\n") && !kept.contains("by case 0\n"), "{kept}");
    assert!(mixdog_js::utf16_len(kept) <= 8_100);
}

/// Defect caught: an answer of the user that came over the tool bridge was cut, a report lost most of an agent's work, and a
/// result with parts the marks of its files.
#[tokio::test]
async fn answers_reports_and_the_marks_of_media_stay() {
    let report = |tag: &str, rows: usize| format!("{tag}_HEAD\n{}{tag}_MIDDLE\n{}{tag}_TAIL", "found it here\n".repeat(rows), "found it here\n".repeat(rows));
    let bridged = |name: &str| json!({ "name": name, "arguments": { "question": "Which?", "query": "where" } });
    let text = |text: String| ContentPart::Text(text, None);
    let mut parts = answered("parts", "");
    let pdf = ContentPart::File {
        source: BinarySource::Base64("JVBERi0=".into()),
        mime_type: "application/pdf".into(),
        filename: Some("plan.pdf".into()),
        text: None,
    };
    let image = ContentPart::Image(ImageSource::Url("https://example.com/a.png".into()));
    parts.message.content = Content::Parts(vec![text("row\n".repeat(700)), image, pdf, text("row\n".repeat(700))]);
    let prompt = cold_prompt(vec![
        ("asked", "call_tool", bridged("ask_user"), answered("asked", report("ASKED", 400))),
        ("handed", "mcp__plugin_mixdog_mixdog__handoff_user", json!({}), answered("handed", report("HANDED", 400))),
        ("explored", "call_tool", bridged("explore"), answered("explored", report("EXPLORED", 200))),
        ("agent", "agent", json!({ "type": "read" }), answered("agent", report("AGENT", 200))),
        ("long", "explore", json!({ "query": "where" }), answered("long", report("LONG", 600))),
        ("parts", "browser", json!({}), parts),
    ])
    .await;
    for (id, tag, rows) in [("asked", "ASKED", 400), ("handed", "HANDED", 400), ("explored", "EXPLORED", 200), ("agent", "AGENT", 200)] {
        assert_eq!(result_of(&prompt, id), report(tag, rows), "{id} is whole");
    }
    let long = result_of(&prompt, "long");
    assert!(long.contains("LONG_HEAD") && long.contains("LONG_TAIL") && (5_800..=6_000).contains(&long.len()), "{}", long.len());
    let kept = result_of(&prompt, "parts");
    assert!(kept.contains("chars omitted]") && kept.contains("[image]") && kept.contains("[PDF: plan.pdf]"), "{kept}");

    let note = |body: &str| AgentMessage::sourced(Source::TaskNotification, format!("<agent tag=\"rev\" status=\"completed\">\n{body}\n</agent>"));
    let sender = Arc::new(Scripted::answering(vec![valid_summary("cold")]));
    let resolver = Arc::new(MapResolver(vec![own_route(&sender)]));
    let messages = [AgentMessage::user("go"), note(&report("NOTE", 200)), AgentMessage::assistant("read it", Vec::new()), AgentMessage::user("carry on")];
    planned_handoff(summary_run::SummaryMode::Session, 2_000_000, 1, resolver).summarize(&messages, 500_000).await.expect("summarizes");
    assert!(sender.prompts()[0].contains(&report("NOTE", 200)), "a report that came as a notification is whole");
}

/// Defect caught: a warm conversation whose summary goes to another model sent that model everything, because its cache was
/// warm for the model it could not use. On the conversation's own model the fork is the only request.
#[tokio::test]
async fn a_warm_cache_spares_the_cut_only_on_the_route_that_can_reuse_it() {
    use mixdog_agent::compact::compactor::PlannedHandoff;
    use summary_run::{RouteStep, SummaryMode};
    let fork = || Arc::new(WarmFork { text: valid_summary("forked"), stop: StopReason::EndTurn });

    let own = Arc::new(Scripted::answering(vec![valid_summary("isolated")]));
    let base = planned_handoff(SummaryMode::Session, 2_000_000, 1, Arc::new(MapResolver(vec![own_route(&own)])));
    let (_, done) = PlannedHandoff { fork: fork(), ..base }.summarize(&long_history(), 500_000).await.expect("forks");
    assert_eq!((done.mode, done.summary.contains("forked")), ("shared-prefix", true));
    assert_eq!(own.prompts().len(), 0, "no request is built beside the fork");

    let other = Arc::new(Scripted::answering(vec![valid_summary("other model")]));
    let routes = MapResolver(vec![RouteSpec { step: RouteStep::Maintainer, model: "light", ..own_route(&other) }, own_route(&own)]);
    let base = planned_handoff(SummaryMode::Maintainer, 2_000_000, 1, Arc::new(routes));
    let (step, done) = PlannedHandoff { fork: fork(), ..base }.summarize(&long_history(), 500_000).await.expect("summarizes");
    assert_eq!((step, done.shared_prefix_fallback), (RouteStep::Maintainer, Some("different_route")));
    assert_old_bodies_cut_and_the_rest_whole(&other.prompts()[0]);
}

/// Defect caught: a history no route's window holds whole, composed of large older `read`/`grep` results,
/// must progressively trim older successful `read`/`grep` bodies while preserving middle files of batch reads,
/// `shell`/`edit`/failed outputs, and all parallel calls in the newest two assistant tool groups.
#[tokio::test]
async fn large_isolated_summary_trims_older_read_grep_while_protecting_two_recent_parallel_groups_and_keeping_middle_batch_files() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_core_api::domain::provider::ToolCall;

    const ROUTE_WINDOW: u64 = 100_000;
    let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall { id: id.into(), name: name.into(), arguments, native_type: None };
    let big_body = |tag: &str| {
        format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL\n[lines 1-900 of 1200; offset:901 for more]", "alpha beta gamma delta epsilon\n".repeat(1_300))
    };
    let batch_body = format!(
        "read 3 (1 failed)\n\nsrc/batch_a.rs [ok]\n[lines 1-300]\nBATCH_A_HEAD\n{}\nBATCH_A_TAIL\n\nsrc/batch_mid.rs [ok]\n[lines 20-320]\nBATCH_MID_HEAD\n{}\nBATCH_MID_TAIL\n\nsrc/batch_err.rs [error]\nError: cannot read src/batch_err.rs (permission denied)",
        "batch_a_line_payload\n".repeat(800),
        "batch_mid_line_payload\n".repeat(800),
    );
    let shell_body = format!("SHELL_OLD_HEAD\n{}\nSHELL_OLD_TAIL", "test runner output line\n".repeat(600));
    let failed_read_body = format!("FAILED_READ_HEAD\n{}\nFAILED_READ_TAIL", "io error details line\n".repeat(600));

    let mut messages = vec![AgentMessage::user("investigate the compaction pipeline")];
    // Older batch read + 6 older single reads + grep + shell + failed read -> > 80K tokens total.
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("b1", "read", json!({ "file_path": ["src/batch_a.rs", "src/batch_mid.rs", "src/batch_err.rs"] }))],
    ));
    messages.push(AgentMessage::tool_text("b1", batch_body, ToolKind::Normal));
    for i in 1..=6 {
        let id = format!("old_r{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "file_path": format!("src/old_{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, big_body(&format!("OLD_R{i}")), ToolKind::Normal));
    }
    messages.push(AgentMessage::assistant(String::new(), vec![call("g1", "grep", json!({ "pattern": "compact" }))]));
    messages.push(AgentMessage::tool_text("g1", big_body("OLD_GREP"), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("sh1", "shell", json!({ "command": "cargo nextest" }))]));
    messages.push(AgentMessage::tool_text("sh1", shell_body.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("rf1", "read", json!({ "file_path": "src/denied.rs" }))]));
    messages.push(AgentMessage::tool_text("rf1", failed_read_body.clone(), ToolKind::Error));

    // Newest 2 parallel tool groups (2 calls each = 4 protected tool records).
    let rec_body_1a = big_body("RECENT_G1_A");
    let rec_body_1b = big_body("RECENT_G1_B");
    let rec_body_2a = big_body("RECENT_G2_A");
    let rec_body_2b = big_body("RECENT_G2_B");
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("rg1a", "read", json!({ "file_path": "src/recent_1a.rs" })), call("rg1b", "read", json!({ "file_path": "src/recent_1b.rs" }))],
    ));
    messages.push(AgentMessage::tool_text("rg1a", rec_body_1a.clone(), ToolKind::Normal));
    messages.push(AgentMessage::tool_text("rg1b", rec_body_1b.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(
        String::new(),
        vec![call("rg2a", "read", json!({ "file_path": "src/recent_2a.rs" })), call("rg2b", "read", json!({ "file_path": "src/recent_2b.rs" }))],
    ));
    messages.push(AgentMessage::tool_text("rg2a", rec_body_2a.clone(), ToolKind::Normal));
    messages.push(AgentMessage::tool_text("rg2b", rec_body_2b.clone(), ToolKind::Normal));
    messages.push(AgentMessage::user("continue the analysis"));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("trimmed-ok")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-haiku-4-5",
        context_window: ROUTE_WINDOW,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let (step, _) = planned_handoff(SummaryMode::Session, 256_000, 1, resolver)
        .summarize(&messages, 38_400)
        .await
        .expect("large summary must succeed after progressive trimming");
    assert_eq!(step, RouteStep::Session);

    let sent = sender.prompts();
    assert_eq!(sent.len(), 1);
    let prompt = &sent[0];
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    let prompt_tokens = meter.messages(&[sys, AgentMessage::user(prompt.clone())]);
    assert!(prompt_tokens < ROUTE_WINDOW, "trimmed prompt must fit the route's window (got {prompt_tokens})");
    assert!(prompt.contains("OLD_R1_HEAD") && prompt.contains("OLD_R1_TAIL"), "the oldest read is cut, not left out");
    assert!(!prompt.contains(&big_body("OLD_R1")), "the oldest read is cut");

    // Key-file guidance sentence is present in the summary prompt.
    assert!(prompt.contains("record `path:symbol` or the delivered line range (when known)"), "guidance missing");

    // Batch read preserves all entries including middle file and error entry verbatim.
    for needle in [
        "src/batch_a.rs [ok]",
        "BATCH_A_HEAD",
        "src/batch_mid.rs [ok]",
        "[lines 20-320]",
        "BATCH_MID_HEAD",
        "BATCH_MID_TAIL",
        "src/batch_err.rs [error]\nError: cannot read src/batch_err.rs (permission denied)",
    ] {
        assert!(prompt.contains(needle), "missing batch needle {needle:?}");
    }

    // Shell, failed read, and all 4 calls of the newest 2 parallel groups remain verbatim.
    assert!(prompt.contains(&shell_body), "shell output must stay verbatim");
    assert!(prompt.contains(&failed_read_body), "failed read must stay verbatim");
    for recent in [&rec_body_1a, &rec_body_1b, &rec_body_2a, &rec_body_2b] {
        assert!(prompt.contains(recent), "newest two parallel tool groups must stay verbatim");
    }
}

/// Defect caught: on a first compaction (no previous summary) of a single-instruction turn whose user
/// message is followed by a `<system-reminder>` row (`Source::SkillContext` or `Source::Hook`),
/// removing the latest instruction leaves the reminder at row 0, and `split_fresh_source` moves that
/// reminder into `protected_prefix` (dropping it from `head`). Without remapping `SummaryTrimPlan`
/// indices through `split_fresh_source`, every candidate index shifts by +1 and trims the next record
/// (`shell`, assistant prose, or the first protected recent tool group).
#[tokio::test]
async fn first_compaction_with_leading_skill_reminder_keeps_trim_indices_aligned_and_preserves_shell_and_prose() {
    use mixdog_agent::compact::summary_run::RouteStep;
    use mixdog_agent::compact::summary_run::SummaryMode;
    use mixdog_core_api::domain::provider::ToolCall;

    const ROUTE_WINDOW: u64 = 100_000;
    let call = |id: &str, name: &str, arguments: serde_json::Value| ToolCall { id: id.into(), name: name.into(), arguments, native_type: None };
    let big_body = |tag: &str| {
        format!("[lines 1-900]\n{tag}_HEAD\n{}\n{tag}_TAIL\n[lines 1-900 of 1200; offset:901 for more]", "alpha beta gamma delta epsilon\n".repeat(1_300))
    };

    let shell_body = format!(
        "SHELL_HEAD\n{}\nSHELL_MIDDLE_INVARIANT_MARKER\n{}\nSHELL_TAIL",
        "runner line before middle\n".repeat(400),
        "runner line after middle\n".repeat(400),
    );
    let prose = format!(
        "PROSE_HEAD\n{}\nPROSE_MIDDLE_INVARIANT_MARKER\n{}\nPROSE_TAIL",
        "analysis paragraph before middle\n".repeat(300),
        "analysis paragraph after middle\n".repeat(300),
    );

    // Single user instruction at index 0 -> removed from `rest` so the SkillContext reminder becomes row 0.
    let mut messages = vec![
        AgentMessage::user("investigate the single-turn compaction alignment"),
        AgentMessage::sourced(Source::SkillContext, "<system-reminder>\nLoaded skill context for this turn.\n</system-reminder>"),
    ];
    for i in 1..=8 {
        let id = format!("old_r{i}");
        messages.push(AgentMessage::assistant(String::new(), vec![call(&id, "read", json!({ "file_path": format!("src/old_{i}.rs") }))]));
        messages.push(AgentMessage::tool_text(&id, big_body(&format!("OLD_R{i}")), ToolKind::Normal));
    }
    messages.push(AgentMessage::assistant(String::new(), vec![call("sh1", "shell", json!({ "command": "cargo nextest" }))]));
    messages.push(AgentMessage::tool_text("sh1", shell_body.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(prose.clone(), Vec::new()));

    let rec_body_1 = big_body("RECENT_1");
    let rec_body_2 = big_body("RECENT_2");
    messages.push(AgentMessage::assistant(String::new(), vec![call("rg1", "read", json!({ "file_path": "src/recent_1.rs" }))]));
    messages.push(AgentMessage::tool_text("rg1", rec_body_1.clone(), ToolKind::Normal));
    messages.push(AgentMessage::assistant(String::new(), vec![call("rg2", "read", json!({ "file_path": "src/recent_2.rs" }))]));
    messages.push(AgentMessage::tool_text("rg2", rec_body_2.clone(), ToolKind::Normal));

    let sender = Arc::new(Scripted::answering(vec![valid_summary("aligned-ok")]));
    let resolver = Arc::new(MapResolver(vec![RouteSpec {
        step: RouteStep::Session,
        provider: "anthropic",
        model: "claude-haiku-4-5",
        context_window: ROUTE_WINDOW,
        calibration: 1.0,
        sender: sender.clone(),
    }]));
    let (step, _) = planned_handoff(SummaryMode::Session, 256_000, 1, resolver)
        .summarize(&messages, 38_400)
        .await
        .expect("first compaction with leading skill reminder must succeed");
    assert_eq!(step, RouteStep::Session);

    let sent = sender.prompts();
    assert_eq!(sent.len(), 1);
    let prompt = &sent[0];
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let mut sys = AgentMessage::user(COMPACTION_SYSTEM_PROMPT);
    sys.message.role = Role::System;
    let prompt_tokens = meter.messages(&[sys, AgentMessage::user(prompt.clone())]);
    assert!(prompt_tokens < ROUTE_WINDOW, "older reads must still trim down to the route's window (got {prompt_tokens})");
    assert!(!prompt.contains(&big_body("OLD_R1")), "the oldest read is cut");

    // Older read was trimmed rather than skipped, while shell, prose, and both newest groups stayed verbatim.
    assert!(prompt.contains("[tool call: read id=old_r1]"), "old read header must remain intact");
    assert!(prompt.contains("OLD_R1_HEAD") && prompt.contains("OLD_R1_TAIL"), "old read head/tail must remain");
    assert!(prompt.contains(&shell_body), "shell output (including middle) must stay verbatim");
    assert!(prompt.contains("SHELL_MIDDLE_INVARIANT_MARKER"), "shell middle must never be sliced");
    assert!(prompt.contains(&prose), "assistant prose (including middle) must stay verbatim");
    assert!(prompt.contains(&rec_body_1), "second-newest tool group must stay verbatim");
    assert!(prompt.contains(&rec_body_2), "newest tool group must stay verbatim");
}
