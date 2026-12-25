//! Usage: a model call's and a compaction's usage on the header, and the model-switch anchor.

use super::*;

/// After a compaction the conversation is the summary alone, so the switch anchors on the
/// summary entry: it has no history row, and the record names the compaction frame.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_switch_after_a_compaction_anchors_on_the_summary() {
    use mixdog_store::schema::record::Record;
    let rig = Rig::new();
    let id = ThreadId::from("sess_compacted");
    let item: Record = serde_json::from_value(json!({
        "k": "item", "iid": "u1", "form": "message", "model": true, "visible": true, "role": "user",
        "refs": [], "body": { "inline": { "role": "user", "content": "hi" } },
    }))
    .expect("item");
    let compacted: Record = serde_json::from_value(json!({
        "k": "compacted", "cid": "c1", "summary_iid": "sum1",
        "replacement": { "inline": [{ "iid": "sum1", "body": { "role": "user", "content": "[summary] earlier work" } }] },
    }))
    .expect("compacted");
    rig.store.seed(&id, vec![item, compacted]);
    let directory = SessionDirectory::new(rig.deps());
    let boundary = json!({ "provider": "openai", "modelId": "gpt-next", "at": 300 });
    assert!(super::super::record_model_switch(&directory, &id, &boundary).await.expect("record"));
    let anchors: Vec<(String, u64)> = rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::ModelSwitch(switch) => Some((switch.anchor.iid.as_str().to_owned(), switch.anchor.ordinal)),
            _ => None,
        })
        .collect();
    assert_eq!(anchors, [("sum1".to_owned(), 1)], "the compaction frame's ordinal");
}

/// A model call's usage is written to the session header when it is reported (`persistIterationMetrics`), not at
/// the turn's end, and every turn counts its calls under a new id (`bumpUsageMetricsTurnId`).
#[tokio::test(start_paused = true)]
async fn a_model_calls_usage_reaches_the_header_when_it_is_reported() {
    let rig = Rig::new();
    let gate: Arc<tokio::sync::Notify> = Arc::default();
    let release = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let release = release.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let usage = mixdog_core_api::domain::provider::Usage {
                input_tokens: 10,
                output_tokens: 5,
                cache_read_tokens: 3,
                cache_write_tokens: 2,
                ..Default::default()
            };
            run.port
                .usage(crate::session::UsageReport {
                    iteration: 1,
                    usage,
                    model: "m".into(),
                    requested_model: "m".into(),
                    delta_tool_calls: 2,
                    request_ms: 340,
                    delta_prompt: 15,
                    send_tools: Default::default(),
                    reasoning_tokens: Some(4),
                    reasoning_tokens_complete: true,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 4242,
                    input_excludes_cache: false,
                    tail_book: None,
                })
                .await
                .expect("usage");
            release.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    // While the turn still runs: the call is already counted.
    eventually_on!(&[&handle.cell.stepped], || (handle.live_header().header().get("totalInputTokens") == Some(&json!(10))).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let live = handle.live_header();
    let header = live.header();
    for (key, want) in [
        ("usageMetricsTurnId", json!(1)),
        ("totalInputTokens", json!(10)),
        ("totalOutputTokens", json!(5)),
        ("totalToolCalls", json!(2)),
        ("tokensCumulative", json!(15)),
        ("totalCachedReadTokens", json!(3)),
        ("totalCacheWriteTokens", json!(2)),
        ("totalUncachedInputTokens", json!(5)),
        ("lastContextTokens", json!(10)),
        ("lastIterationIndex", json!(1)),
        ("lastProviderSendAt", json!(4242)),
        ("reasoningUsage", json!({ "reasoningTokens": 4, "reasoningTokensComplete": true })),
        ("usageReadout", json!({ "input": 10, "cacheRead": 3, "cacheWrite": 2, "output": 5, "requestOutputTokens": 5, "requestMs": 340 })),
    ] {
        assert_eq!(header.get(key), Some(&want), "{key}");
    }
}

/// A tool call's arguments streaming (`RunEvent::ToolStream`) reach the stored `lastHeartbeatAt` through the whole
/// path, one write per minute: the first event stamps it, one exactly 60 s later does not, one 1 ms past does.
#[tokio::test(start_paused = true)]
async fn a_streaming_tool_call_stamps_the_stored_heartbeat_once_a_minute() {
    const START: u64 = 1_700_000_000_000;
    let rig = Rig::new();
    rig.clock.0.store(START, std::sync::atomic::Ordering::SeqCst);
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<u32>();
    let rx = Arc::new(tokio::sync::Mutex::new(Some(rx)));
    rig.set_script(Arc::new(move |run| {
        let rx = rx.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let mut steps = rx.lock().await.take().expect("one run");
            while let Some(step) = steps.recv().await {
                run.port.tool_stream().await.expect("tool stream");
                // The lane is ordered: the call counted here has the stream event before it applied.
                let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 1, output_tokens: 1, ..Default::default() };
                run.port
                    .usage(crate::session::UsageReport {
                        iteration: step,
                        usage,
                        model: "m".into(),
                        requested_model: "m".into(),
                        delta_tool_calls: 0,
                        request_ms: 0,
                        delta_prompt: 1,
                        send_tools: Default::default(),
                        reasoning_tokens: None,
                        reasoning_tokens_complete: false,
                        outgoing: Vec::new().into(),
                        sent_at_ms: 0,
                        input_excludes_cache: false,
                        tail_book: None,
                    })
                    .await
                    .expect("usage");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    for (step, (offset, stamped)) in [(0u64, START), (60_000, START), (60_001, START + 60_001)].into_iter().enumerate() {
        let step = step as u32 + 1;
        rig.clock.0.store(START + offset, std::sync::atomic::Ordering::SeqCst);
        tx.send(step).expect("script alive");
        eventually_on!(&[&handle.cell.stepped], || (handle.live_header().header().get("lastIterationIndex") == Some(&json!(step))).then_some(())).await;
        assert_eq!(handle.live_header().header().get("lastHeartbeatAt"), Some(&json!(stamped)), "at +{offset} ms");
    }
    drop(tx);
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
}

/// The summary model's usage of a compaction pass is a usage report of the turn (`accumulateCompactUsage` ->
/// `onUsageDelta`): it reaches the header totals beside the calls', its output timed by its request in the readout's speed as
/// the usage ledger times it, and does not move the usage epoch.
#[tokio::test(start_paused = true)]
async fn a_compaction_passs_summary_usage_reaches_the_header_totals() {
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let usage = |input| mixdog_core_api::domain::provider::Usage { input_tokens: input, output_tokens: 1, ..Default::default() };
            run.port
                .usage(crate::session::UsageReport {
                    iteration: 1,
                    usage: usage(10),
                    model: "m".into(),
                    requested_model: "m".into(),
                    delta_tool_calls: 0,
                    request_ms: 1000,
                    delta_prompt: 10,
                    send_tools: Default::default(),
                    reasoning_tokens: None,
                    reasoning_tokens_complete: false,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 0,
                    input_excludes_cache: false,
                    tail_book: None,
                })
                .await
                .expect("usage");
            run.port
                .compact_usage(crate::session::CompactUsageReport {
                    iteration: 1,
                    usage: usage(200),
                    reasoning_tokens: None,
                    reasoning_tokens_complete: false,
                    input_excludes_cache: false,
                    request_ms: 500,
                })
                .await
                .expect("compact usage");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let live = handle.live_header();
    let header = live.header();
    assert_eq!(header.get("totalInputTokens"), Some(&json!(210)));
    let readout = header.get("usageReadout").cloned().unwrap_or_default();
    assert_eq!((readout["requestOutputTokens"].clone(), readout["requestMs"].clone()), (json!(2), json!(1500)));
    assert_eq!(header.get("usageMetricsEpoch").and_then(Value::as_u64).unwrap_or(0), 0);
}

/// A summary call's cache reads are part of its prompt, whichever way its provider states the input: the record's readout
/// and the published one count them once. A summary is no request of the conversation: its share is kept apart, and leaves
/// the conversation no cache hit rate.
#[tokio::test(start_paused = true)]
async fn a_compaction_summarys_cache_is_counted_once_under_either_input_convention() {
    for (input, input_excludes_cache) in [(1000, false), (300, true)] {
        let rig = Rig::new();
        rig.set_script(Arc::new(move |run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let usage = mixdog_core_api::domain::provider::Usage {
                    input_tokens: input,
                    output_tokens: 5,
                    cache_read_tokens: 600,
                    cache_write_tokens: 100,
                    ..Default::default()
                };
                run.port
                    .compact_usage(crate::session::CompactUsageReport {
                        iteration: 1,
                        usage,
                        reasoning_tokens: None,
                        reasoning_tokens_complete: false,
                        input_excludes_cache,
                        request_ms: 500,
                    })
                    .await
                    .expect("compact usage");
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "go", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        let want = json!({ "input": 300, "cacheRead": 600, "cacheWrite": 100, "output": 5, "requestOutputTokens": 5, "requestMs": 500, "summaryPrompt": 1000, "summaryCacheRead": 600 });
        let live = handle.live_header();
        let stored = live.header().get("usageReadout").cloned().unwrap_or_default();
        assert_eq!(stored, want, "excludes: {input_excludes_cache}");
        let shown = handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).unwrap_or_default();
        assert_eq!(shown["usageReadout"], want, "published, excludes: {input_excludes_cache}");
    }
}

/// A compaction inside a running turn changes the context the last call measured: the session's reading turns pending at the
/// pass, not at the next call's usage, so the gauge never shows the pre-compaction figure over the compacted context.
#[tokio::test(start_paused = true)]
async fn a_compaction_inside_a_turn_leaves_the_reading_pending_until_the_next_call() {
    let rig = Rig::new();
    let compact = Arc::new(tokio::sync::Notify::new());
    let (gate, release) = (compact.clone(), Arc::new(tokio::sync::Notify::new()));
    let end = release.clone();
    rig.set_script(Arc::new(move |run| {
        let (gate, end) = (gate.clone(), end.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let usage = mixdog_core_api::domain::provider::Usage { input_tokens: 495_000, output_tokens: 1, ..Default::default() };
            run.port
                .usage(crate::session::UsageReport {
                    iteration: 1,
                    usage,
                    model: "m".into(),
                    requested_model: "m".into(),
                    delta_tool_calls: 0,
                    request_ms: 0,
                    delta_prompt: 495_000,
                    send_tools: Default::default(),
                    reasoning_tokens: None,
                    reasoning_tokens_complete: false,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 0,
                    input_excludes_cache: false,
                    tail_book: None,
                })
                .await
                .expect("usage");
            gate.notified().await;
            let stage =
                mixdog_agent::env::PassStage::Done { changed: true, handoff_source: "session-local", after_tokens: 9_000, duration_ms: 1, after: Vec::new() };
            let pass = mixdog_agent::env::CompactPass {
                request: std::sync::Arc::from(Vec::new()),
                tools: Vec::new(),
                reactive: false,
                trigger: mixdog_agent::env::CompactTrigger::Auto,
                stage,
            };
            run.port.compact_pass(Box::new(pass)).await.expect("pass");
            end.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    let stats = |handle: &super::super::SessionHandle| handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).unwrap_or_default();
    eventually_on!(&[&handle.cell.stepped], || (stats(&handle)["currentContextTokens"] == json!(495_000)).then_some(())).await;
    compact.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (stats(&handle)["currentContextSource"] == json!("pending")).then_some(())).await;
    assert_eq!(stats(&handle)["currentContextTokens"], Value::Null, "the pre-compaction figure is gone");
    release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
}

/// The reading of a finished turn is of the model that answered it: a route change resets the header's, and the session shows
/// none until the new model has counted a request, not the old model's tokens over the new model's window.
#[tokio::test(start_paused = true)]
async fn a_model_switch_leaves_the_reading_pending_until_the_new_model_counts() {
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port
                .usage(crate::session::UsageReport {
                    iteration: 1,
                    usage: mixdog_core_api::domain::provider::Usage { input_tokens: 477_000, output_tokens: 1, ..Default::default() },
                    model: "m".into(),
                    requested_model: "m".into(),
                    delta_tool_calls: 0,
                    request_ms: 0,
                    delta_prompt: 477_000,
                    send_tools: Default::default(),
                    reasoning_tokens: None,
                    reasoning_tokens_complete: false,
                    outgoing: Vec::new().into(),
                    sent_at_ms: 0,
                    input_excludes_cache: false,
                    tail_book: None,
                })
                .await
                .expect("usage");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    let stats = |handle: &super::super::SessionHandle| handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).unwrap_or_default();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && stats(&handle)["currentContextTokens"] == json!(477_000)).then_some(())).await;
    let params = json!({ "threadId": handle.id, "set": {
        "provider": "openai", "model": "small", "contextWindow": 272_000, "rawContextWindow": 272_000,
        "lastContextTokens": 0, "lastContextTokensUpdatedAt": 9_000, "lastContextTokensStaleAfterCompact": false,
    }, "unset": [] });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("switched");
    eventually_on!(&[&handle.cell.stepped], || (stats(&handle)["currentContextSource"] == json!("pending")).then_some(())).await;
    assert_eq!(stats(&handle)["currentContextTokens"], Value::Null, "the old model's figure is gone");
    assert_eq!(stats(&handle)["promptTokens"], json!(477_000), "what the session spent stays");
}
