//! Usage: a model call's and a compaction's usage on the header, and the model-switch anchor.

use super::*;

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
