use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_app_protocol::v2::thread::ModelRequestPhase;
use mixdog_app_protocol::v2::thread::ToolBatchPhase;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::ids::ItemId;
use mixdog_protocol::ThreadItem;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use crate::session::RunOutcome;
use crate::session::SessionDirectory;
use crate::session::SessionHandle;
use crate::session::run::CallMark;
use crate::session::run::ItemCommit;
use crate::session::run::RunPort;
use crate::session::testing::Rig;
use crate::session::tests::caught_up;
use crate::session::tests::start_thread;
use crate::session::tests::turn;

/// The run's side of a barrier: it says it reached the step (`sent`) and waits to be let go (`go`).
struct Barrier {
    sent: mpsc::UnboundedSender<()>,
    go: mpsc::UnboundedReceiver<()>,
}

impl Barrier {
    async fn wait(&mut self) {
        let _ = self.sent.send(());
        self.go.recv().await;
    }
}

/// A turn whose run is `script(port, barrier)`, started, with the test's side of the barrier.
struct Turn {
    rig: Rig,
    directory: SessionDirectory,
    handle: Arc<SessionHandle>,
    sent: mpsc::UnboundedReceiver<()>,
    go: mpsc::UnboundedSender<()>,
}

impl Turn {
    async fn start<F, Fut>(script: F) -> Self
    where
        F: Fn(RunPort, Barrier) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<Output = ()> + Send + 'static,
    {
        let rig = Rig::new();
        let (sent_tx, sent) = mpsc::unbounded_channel();
        let (go, go_rx) = mpsc::unbounded_channel();
        let parts = Arc::new(Mutex::new(Some((sent_tx, go_rx))));
        let script = Arc::new(script);
        rig.set_script(Arc::new(move |run| {
            let (parts, script) = (parts.clone(), script.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let Some((sent, go)) = parts.lock().unwrap().take() else { return RunOutcome::Completed(Default::default()) };
                script(run.port.clone(), Barrier { sent, go }).await;
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "go", "op-1").await;
        Self { rig, directory, handle, sent, go }
    }

    /// The run reached its next barrier and the session took everything the run sent before it.
    async fn reached(&mut self) {
        crate::session::testing::awaiting(|| "the run's barrier".to_owned(), self.sent.recv()).await;
        caught_up(&self.handle).await;
    }

    /// The run goes on to its next barrier, or its end.
    fn release(&self) {
        self.go.send(()).expect("the run waits");
    }

    fn frames(&self) -> Vec<(u64, String, Value)> {
        self.rig.feeds.frames(self.handle.id.as_str())
    }

    fn position(&self, wanted: impl Fn(&str, &Value) -> bool) -> Option<usize> {
        self.frames().iter().position(|(_, method, params)| wanted(method, params))
    }

    /// A `thread/frame` follows the frame at `at`: a framed consumer (the phone's fold) is told the state at once too.
    fn framed_after(&self, at: usize) -> bool {
        self.frames().iter().skip(at + 1).any(|(_, method, _)| method == "thread/frame")
    }
}

fn row(iid: String, role: &str, body: Value) -> ItemCommit {
    ItemCommit { iid: ItemId::from(iid), role: Some(role.into()), model: true, visible: true, body, prompt: None }
}

fn usage() -> crate::session::UsageReport {
    crate::session::UsageReport {
        iteration: 1,
        usage: mixdog_core_api::domain::provider::Usage { input_tokens: 10, output_tokens: 2, ..Default::default() },
        model: "m".into(),
        requested_model: "m".into(),
        delta_tool_calls: 2,
        request_ms: 0,
        delta_prompt: 10,
        send_tools: Default::default(),
        reasoning_tokens: None,
        reasoning_tokens_complete: false,
        outgoing: Vec::new().into(),
        sent_at_ms: 0,
        input_excludes_cache: false,
        tail_book: None,
    }
}

fn calls() -> Value {
    json!([{ "id": "c1", "name": "shell", "arguments": { "command": "a" } }, { "id": "c2", "name": "shell", "arguments": { "command": "b" } }])
}

fn is_card(params: &Value, id: &str) -> bool {
    params["item"]["id"] == id
}

/// The ids of the items the feed completed, in the order it first showed each (a client's rows, in its order).
fn told_order(turn: &Turn) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (_, method, params) in turn.frames() {
        if method == "item/completed" {
            let id = params["item"]["id"].as_str().unwrap_or_default().to_owned();
            if !out.contains(&id) {
                out.push(id);
            }
        }
    }
    out
}

/// The ids of the items in the actor's published view (what a client that attaches now reads).
fn view_order(turn: &Turn) -> Vec<String> {
    turn.handle.cell.view.load_full().items.iter().map(|item: &Arc<ThreadItem>| item.id().as_str().to_owned()).collect()
}

async fn antigravity_occupancy(port: &RunPort) {
    let set = [("provider".into(), json!("acp-antigravity")), ("model".into(), json!("m"))].into_iter().collect();
    port.save_header(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }).await.expect("native route");
    let mut reading = usage();
    reading.delta_tool_calls = 0;
    reading.delta_prompt = 0;
    reading.usage = Default::default();
    reading.usage.raw = Some(json!({ "context_only": true, "input_tokens_scope": "turn", "context_tokens": 208_873 }));
    port.usage(reading).await.expect("occupancy");
}

fn unmetered_handoff() -> crate::session::UsageReport {
    crate::session::UsageReport { usage: Default::default(), delta_prompt: 0, ..usage() }
}

#[tokio::test(start_paused = true)]
async fn an_unmetered_antigravity_tool_handoff_does_not_reuse_the_previous_runs_occupancy() {
    let mut first = Turn::start(|port, mut barrier| async move {
        antigravity_occupancy(&port).await;
        barrier.wait().await;
    })
    .await;
    first.reached().await;
    first.release();
    let handle = &first.handle;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    let stats = || handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).expect("stats");
    assert_eq!(stats()["currentContextTokens"], json!(208_873));
    assert_eq!(handle.live_header().header()["lastContextTokens"], json!(208_873));
    first.rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.usage(unmetered_handoff()).await.expect("tool handoff");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(handle, "continue", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    assert_eq!(stats()["currentContextTokens"], Value::Null);
    assert_eq!(stats()["currentContextSource"], "pending");
    assert_eq!(handle.live_header().header()["lastContextTokens"], Value::Null);
    assert_eq!(handle.live_header().header()["totalToolCalls"], json!(2));
}

#[tokio::test(start_paused = true)]
async fn an_unmetered_antigravity_tool_handoff_keeps_the_last_measured_occupancy() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        antigravity_occupancy(&port).await;
        port.usage(unmetered_handoff()).await.expect("tool handoff");
        port.draft(json!({ "tools": true })).await.expect("draft");
        barrier.wait().await;
        let mut billed = usage();
        billed.iteration = 2;
        billed.delta_tool_calls = 0;
        billed.usage.raw = Some(json!({ "input_tokens_scope": "turn", "context_tokens": 209_000 }));
        port.usage(billed).await.expect("terminal usage");
    })
    .await;
    turn.reached().await;
    let stats = || turn.handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).expect("stats");
    assert_eq!(stats()["currentContextTokens"], json!(208_873));
    assert_eq!(stats()["currentContextSource"], json!("last_api_request"));
    let live = turn.handle.live_header();
    assert_eq!(live.header()["lastContextTokens"], json!(208_873));
    assert_eq!(live.header()["totalToolCalls"], json!(2));
    assert_eq!(live.header()["tokensCumulative"], json!(0));
    let files = turn.rig.store.draft_files(&turn.handle.id);
    let reading = files.iter().flat_map(|(_, bodies)| bodies).rev().find_map(|body| body.get("contextTokens"));
    assert_eq!(reading, Some(&json!(208_873)));
    turn.release();
    crate::eventually_on!(&[&turn.handle.cell.stepped], || crate::session::tests::idle(&turn.handle).then_some(())).await;
    assert_eq!(stats()["currentContextTokens"], json!(209_000));
    let live = turn.handle.live_header();
    assert_eq!(live.header()["totalToolCalls"], json!(2));
    assert_eq!(live.header()["tokensCumulative"], json!(12));
}

#[tokio::test(start_paused = true)]
async fn antigravity_billed_steering_preserves_same_turn_occupancy_across_subsequent_handoffs() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        antigravity_occupancy(&port).await;
        let mut steer = usage();
        steer.iteration = 2;
        steer.delta_tool_calls = 2;
        steer.usage.raw = Some(json!({ "input_tokens_scope": "turn", "context_tokens": 208_873 }));
        port.usage(steer).await.expect("billed steering");
        port.usage(unmetered_handoff()).await.expect("handoff 1");
        port.usage(unmetered_handoff()).await.expect("handoff 2");
        port.draft(json!({ "tools": true })).await.expect("draft");
        barrier.wait().await;
        let mut steer_updated = usage();
        steer_updated.iteration = 5;
        steer_updated.delta_tool_calls = 1;
        steer_updated.usage.raw = Some(json!({ "input_tokens_scope": "turn", "context_tokens": 215_000 }));
        port.usage(steer_updated).await.expect("billed steering updated");
        port.usage(unmetered_handoff()).await.expect("handoff 3");
    })
    .await;
    turn.reached().await;
    let stats = || turn.handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).expect("stats");
    assert_eq!(stats()["currentContextTokens"], json!(208_873));
    assert_eq!(stats()["currentContextSource"], json!("last_api_request"));
    let live = turn.handle.live_header();
    assert_eq!(live.header()["lastContextTokens"], json!(208_873));
    assert_eq!(live.header()["lastContextTokensStaleAfterCompact"], json!(false));
    assert_eq!(live.header()["totalToolCalls"], json!(6));
    assert_eq!(live.header()["tokensCumulative"], json!(12));
    let files = turn.rig.store.draft_files(&turn.handle.id);
    let reading = files.iter().flat_map(|(_, bodies)| bodies).rev().find_map(|body| body.get("contextTokens"));
    assert_eq!(reading, Some(&json!(208_873)));

    turn.release();
    crate::eventually_on!(&[&turn.handle.cell.stepped], || crate::session::tests::idle(&turn.handle).then_some(())).await;
    assert_eq!(stats()["currentContextTokens"], json!(215_000));
    assert_eq!(stats()["currentContextSource"], json!("last_api_request"));
    let live = turn.handle.live_header();
    assert_eq!(live.header()["lastContextTokens"], json!(215_000));
    assert_eq!(live.header()["lastContextTokensStaleAfterCompact"], json!(false));
    assert_eq!(live.header()["totalToolCalls"], json!(9));
    assert_eq!(live.header()["tokensCumulative"], json!(24));
}

#[tokio::test(start_paused = true)]
async fn antigravity_billed_steering_does_not_promote_prior_run_stale_or_missing_occupancy() {
    // 1. Prior run occupancy repeated in a new turn's billed report must not grant live occupancy to a following handoff.
    let mut first = Turn::start(|port, mut barrier| async move {
        antigravity_occupancy(&port).await;
        barrier.wait().await;
    })
    .await;
    first.reached().await;
    first.release();
    let handle = &first.handle;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    first.rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let mut billed = usage();
            billed.delta_tool_calls = 1;
            billed.usage.raw = Some(json!({ "input_tokens_scope": "turn", "context_tokens": 208_873 }));
            run.port.usage(billed).await.expect("prior occupancy repeated in billed report");
            run.port.usage(unmetered_handoff()).await.expect("subsequent handoff");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(handle, "next turn", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    let stats = || handle.cell.view.load_full().state.context.clone().and_then(|context| context.stats).expect("stats");
    assert_eq!(stats()["currentContextTokens"], Value::Null);
    assert_eq!(stats()["currentContextSource"], json!("pending"));
    assert_eq!(handle.live_header().header()["lastContextTokens"], Value::Null);

    // 2. Same-turn billed steering with missing context_tokens clears occupancy instead of preserving stale tokens.
    first.rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            antigravity_occupancy(&run.port).await;
            let mut no_ctx = usage();
            no_ctx.delta_tool_calls = 1;
            no_ctx.usage.raw = Some(json!({ "input_tokens_scope": "turn" }));
            run.port.usage(no_ctx).await.expect("billed without context_tokens");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(handle, "missing ctx", "op-3").await;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    assert_eq!(stats()["currentContextTokens"], Value::Null);
    assert_eq!(stats()["currentContextSource"], json!("pending"));
    assert_eq!(handle.live_header().header()["lastContextTokens"], Value::Null);

    // 3. Same-turn compaction invalidates occupancy even if a subsequent billed report carries context_tokens.
    first.rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            antigravity_occupancy(&run.port).await;
            let set = [("lastContextTokensStaleAfterCompact".into(), json!(true))].into_iter().collect();
            run.port.save_header(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }).await.expect("stale");
            let mut billed = usage();
            billed.delta_tool_calls = 1;
            billed.usage.raw = Some(json!({ "input_tokens_scope": "turn", "context_tokens": 208_873 }));
            run.port.usage(billed).await.expect("billed after stale");
            run.port.usage(unmetered_handoff()).await.expect("handoff after stale");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(handle, "stale ctx", "op-4").await;
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(handle).then_some(())).await;
    assert_eq!(stats()["currentContextTokens"], Value::Null);
    assert_eq!(stats()["currentContextSource"], json!("pending"));
    assert_eq!(handle.live_header().header()["lastContextTokens"], Value::Null);
}

/// A usage report moves the header once: the live header it shows until its save is the one the stored state holds after it,
/// and no state makes a copy of its own (a header holds the whole prompt and tool catalog).
#[tokio::test(start_paused = true)]
async fn a_usage_reports_header_is_copied_once() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        barrier.wait().await;
        port.usage(usage()).await.expect("usage");
        barrier.wait().await;
    })
    .await;
    turn.reached().await;
    let handle = turn.handle.clone();
    let landed = || handle.cell.unacked.load(SeqCst) == 0;
    crate::eventually_on!(&[&handle.cell.stepped], || landed().then_some(())).await;
    turn.release();
    turn.reached().await;
    let calls = || turn.rig.store.stored_header(&handle.id).expect("the header").get("totalToolCalls").cloned();
    let reported = handle.cell.header.load_full();
    assert_eq!(reported.get("totalToolCalls"), Some(&json!(2)));
    assert_ne!(calls(), Some(json!(2)), "the report waits for its save");
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    crate::eventually_on!(&[&handle.cell.stepped], || (calls() == Some(json!(2)) && landed()).then_some(())).await;
    assert!(Arc::ptr_eq(&reported, &handle.cell.header.load_full()), "the stored header is another copy than the report left");
    turn.release();
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::idle(&handle).then_some(())).await;
}

/// A header change that lands while a usage report waits for its save leaves both in the live header, and in the stored one.
#[tokio::test(start_paused = true)]
async fn a_header_change_beside_an_unsaved_usage_report_keeps_both() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        port.usage(usage()).await.expect("usage");
        let set = [("title".into(), json!("renamed"))].into_iter().collect();
        port.save_header(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }).await.expect("the title");
        barrier.wait().await;
    })
    .await;
    turn.reached().await;
    let handle = turn.handle.clone();
    let told = |header: &mixdog_store::schema::record::Header| (header.get("title").cloned(), header.get("totalToolCalls").cloned());
    let both = (Some(json!("renamed")), Some(json!(2)));
    assert_eq!(told(&handle.cell.header.load_full()), both);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let stored = || told(&turn.rig.store.stored_header(&handle.id).expect("the header"));
    crate::eventually_on!(&[&handle.cell.stepped], || (stored() == both).then_some(())).await;
    assert_eq!(told(&handle.cell.header.load_full()), both);
    turn.release();
    crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::idle(&handle).then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn a_step_with_a_call_still_blocked_is_published_as_it_happens() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        port.model_request(1, ModelRequestPhase::Completed, Some(vec![json!({ "id": "synthetic-1" })])).await.expect("shown");
        port.usage(usage()).await.expect("usage");
        port.call_mark(CallMark::ToolCall).await.expect("shown");
        let (p, item) = (port.clone(), row("a-1".into(), "assistant", json!({ "text": "listing", "toolCalls": calls() })));
        let call_row = tokio::spawn(async move { p.commit_item(item).await });
        port.tool_batch(1, ToolBatchPhase::Started, None).await.expect("the batch starts");
        let (p, item) = (port.clone(), row("t-1".into(), "tool", json!({ "toolCallId": "c1", "text": "a.txt" })));
        let first_result = tokio::spawn(async move { p.commit_item(item).await });
        // The second call is blocked: nothing below happens until the test lets the run go.
        barrier.wait().await;
        let (p, item) = (port.clone(), row("t-2".into(), "tool", json!({ "toolCallId": "c2", "text": "b.txt" })));
        p.commit_item(item).await.expect("the second result");
        port.call_mark(CallMark::ToolPhaseCompleted).await.expect("shown");
        call_row.await.expect("task").expect("the call row");
        first_result.await.expect("task").expect("the first result");
    })
    .await;
    turn.reached().await;
    // The person's message and a toast arrive while the batch is blocked.
    let typed = crate::session::tests::turn(&turn.handle, "typed while blocked", "op-2").await;
    let _ = typed;
    turn.directory.hosting(&turn.handle.id).expect("hosted").push_toast("setup needed", "info").await.expect("toast");
    caught_up(&turn.handle).await;

    let usage_at = turn.position(|method, _| method == "thread/tokenUsage/updated").expect("the step's usage is published");
    let card_1 = turn.position(|method, params| method == "item/completed" && is_card(params, "call:c1")).expect("the first card is shown");
    turn.position(|method, params| method == "item/completed" && is_card(params, "call:c2")).expect("the second card is shown");
    let closed = turn
        .position(|method, params| method == "item/completed" && is_card(params, "call:c1") && !params["item"]["run"]["completedAt"].is_null())
        .expect("the first call's result closes its card");
    assert!(card_1 <= closed, "the same card, shown before it was closed");
    let batch = turn.position(|method, params| method == "thread/toolBatch/updated" && params["phase"] == "started").expect("the batch's start is published");
    let queued = turn.position(|method, _| method == "thread/queue/changed").expect("the person's message is published");
    let toast = turn
        .position(|method, params| {
            method == "thread/runtime/updated"
                && params["value"]["toasts"].as_array().is_some_and(|toasts| toasts.iter().any(|toast| toast["text"] == "setup needed"))
        })
        .expect("the toast is published");
    // A framed consumer is told the state of each change at the next frame boundary (a timer of the session's: the paused clock is
    // moved past it).
    tokio::time::advance(std::time::Duration::from_millis(20)).await;
    for at in [usage_at, closed, batch, queued, toast] {
        crate::eventually_on!(&[&turn.handle.cell.stepped], || turn.framed_after(at).then_some(())).await;
    }
    assert_eq!(told_order(&turn).iter().filter(|id| id.starts_with("call:")).count(), 2, "each card once, in the feed's order");

    turn.release();
    crate::eventually_on!(&[&turn.handle.cell.stepped], || crate::session::tests::idle(&turn.handle).then_some(())).await;
}

/// Rows are appended by a client in the order the feed tells them: a tool row, then a notice and a person's message, told before the
/// batch ends, are in that order for the live fold, the actor's view and so for a client that attaches.
#[tokio::test(start_paused = true)]
async fn rows_told_before_the_batch_ends_are_in_one_order_for_the_feed_and_the_view() {
    let mut turn = Turn::start(|port, mut barrier| async move {
        let (p, item) = (port.clone(), row("a-1".into(), "assistant", json!({ "text": "listing", "toolCalls": calls() })));
        let call_row = tokio::spawn(async move { p.commit_item(item).await });
        port.notice("heads up".into(), mixdog_agent::env::Tone::Info).await.expect("notice");
        barrier.wait().await;
        call_row.await.expect("task").expect("the call row");
    })
    .await;
    turn.reached().await;
    crate::session::tests::turn(&turn.handle, "typed while blocked", "op-2").await;
    caught_up(&turn.handle).await;
    let told = told_order(&turn);
    let view = view_order(&turn);
    let in_view: Vec<String> = told.iter().filter(|id| view.contains(id)).cloned().collect();
    assert!(in_view.iter().any(|id| id.starts_with("call:")), "the cards are in view: {view:?}");
    assert_eq!(in_view, view.iter().filter(|id| told.contains(id)).cloned().collect::<Vec<_>>(), "the feed's order is the view's");
    turn.release();
    crate::eventually_on!(&[&turn.handle.cell.stepped], || crate::session::tests::idle(&turn.handle).then_some(())).await;
}

/// An approval is published, with the spinner's `tool-approval`, at once: before or after the step's card, and while the batch's
/// other calls and its end are still to come; the cards the feed told are those a client that attaches then reads.
async fn the_approval_is_published_at_once(approval_first: bool) {
    let mut turn = Turn::start(move |port, mut barrier| async move {
        let ask = || ApprovalAsk {
            kind: ApprovalKind::Tool,
            call_id: None,
            tool: Some("shell".into()),
            action_kind: None,
            reason: Some("shell needs a look".into()),
            payload: json!({ "name": "shell" }),
            remember: Vec::new(),
            expires_after: None,
        };
        let card = |port: RunPort| {
            let item = row("a-1".into(), "assistant", json!({ "text": "listing", "toolCalls": calls() }));
            tokio::spawn(async move { port.commit_item(item).await })
        };
        let mut call_row = None;
        if !approval_first {
            call_row = Some(card(port.clone()));
            barrier.wait().await;
        }
        port.call_mark(CallMark::ToolApproval).await.expect("shown");
        let asking = port.clone();
        let asked = tokio::spawn(async move { asking.request(ask()).await });
        if approval_first {
            call_row = Some(card(port.clone()));
        }
        port.usage(usage()).await.expect("usage");
        barrier.wait().await;
        asked.abort();
        call_row.expect("the card").await.expect("task").expect("the call row");
    })
    .await;
    turn.reached().await;
    if !approval_first {
        // The card is out and attached to; the approval comes later in the same step.
        let attached = view_order(&turn);
        assert!(attached.iter().any(|id| id == "call:c1"), "an attaching client reads the card: {attached:?}");
        turn.release();
        turn.reached().await;
    }
    let mode = |method: &str, params: &Value| method == "thread/runtime/updated" && params["value"]["spinner"]["mode"] == "tool-approval";
    let approval = turn.position(mode).expect("the approval's spinner transition is published without the step's end");
    turn.position(|method, params| method == "item/completed" && is_card(params, "call:c1")).expect("the card is published too");
    crate::eventually_on!(&[&turn.handle.cell.stepped], || turn.framed_after(approval).then_some(())).await;
    let told: Vec<String> = told_order(&turn).into_iter().filter(|id| id.starts_with("call:")).collect();
    let attached: Vec<String> = view_order(&turn).into_iter().filter(|id| id.starts_with("call:")).collect();
    assert_eq!(told, attached, "the live client and the attaching one hold the same cards");
    turn.release();
    crate::eventually_on!(&[&turn.handle.cell.stepped], || crate::session::tests::idle(&turn.handle).then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn an_approval_raised_before_its_card_is_published_at_once() {
    the_approval_is_published_at_once(true).await;
}

#[tokio::test(start_paused = true)]
async fn an_approval_raised_after_its_card_is_published_at_once() {
    the_approval_is_published_at_once(false).await;
}
