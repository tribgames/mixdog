//! Run stages: retries, compaction and thinking cues, and interrupts on a full control lane.

use super::*;

/// A recovery snapshot, and a second client attaching at the same sequence later, show `reconnecting` with the wait left at their own
/// delivery, on the core's clock: the deadline's absolute value is meaningless to a client and the clock the stage was published by
/// is not the one the wait is read by.
#[tokio::test(start_paused = true)]
async fn a_snapshot_mid_retry_carries_the_wait_left_at_its_delivery() {
    let rig = Rig::new();
    // A clock far from the wall: the wait published with the stage is nonsense, the delivered one is not.
    rig.clock.0.store(5, std::sync::atomic::Ordering::SeqCst);
    let run = stage_turn(&rig, &["reconnecting", "hold"], "done").await;
    let held = spinner_where(&rig, &run, "reconnecting", |spinner| spinner["mode"] == "reconnecting").await;
    let retry_at = held["retryAt"].as_i64().expect("the deadline is retained");
    assert_eq!(held["verb"], "Retrying");
    assert_eq!(
        (held["reasonClass"].as_str(), held["attempt"].as_u64(), held["max"].as_u64(), held["waitMs"].as_u64()),
        (Some("overloaded"), Some(2), Some(5), Some(60_000))
    );
    let (before, first, after) = (super::super::spinner::core_now_ms(), attached_spinner(&run.handle, 1).await, super::super::spinner::core_now_ms());
    assert_eq!(
        (
            first["mode"].as_str(),
            first["retryAt"].as_i64(),
            first["reasonClass"].as_str(),
            first["attempt"].as_u64(),
            first["max"].as_u64(),
            first["waitMs"].as_u64()
        ),
        (Some("reconnecting"), Some(retry_at), Some("overloaded"), Some(2), Some(5), Some(60_000))
    );
    let first_left = first["retryInMs"].as_i64().expect("the wait left");
    // The wait left is the deadline minus the core's clock at the delivery, which fell between the two readings; the published
    // clock (5) would have made it about 1.7e12.
    assert!((retry_at - after..=retry_at - before).contains(&first_left), "{first_left} is not the deadline less the core's clock at delivery: {first}");
    // Let the core's clock move on by 100 ms, awaiting the clock itself rather than assuming how long a sleep takes.
    while super::super::spinner::core_now_ms() < after + 100 {
        std::thread::yield_now();
    }
    // The same sequence: the encoded snapshot is the cached one, and the wait left is the delivery's.
    let second = attached_spinner(&run.handle, 2).await;
    let second_left = second["retryInMs"].as_i64().expect("the wait left");
    assert_eq!(second["retryAt"].as_i64(), Some(retry_at), "the retry keeps its identity");
    assert!(second_left <= first_left - 100, "{second_left} is not at least 100 ms shorter than {first_left}");
    // A read shows the same.
    let view = run.handle.cell.view.load_full();
    let mut read = serde_json::to_value(&view.state).expect("state");
    super::super::spinner::project_retry(&mut read["runtime"]["spinner"], super::super::spinner::core_now_ms());
    assert!(read["runtime"]["spinner"]["retryInMs"].as_i64().unwrap() <= second_left);
    run.gate.notify_one();
    spinner_gone(&rig, &run).await;
}

/// A retry that succeeds straight into a tool-only response leaves `reconnecting` on the request's `Streaming`, before any text:
/// the retry fields go with it and no text delta was needed.
#[tokio::test(start_paused = true)]
async fn a_retry_that_succeeds_into_a_tool_only_response_replaces_reconnecting() {
    let rig = Rig::new();
    let run = stage_turn(&rig, &["reconnecting", "hold", "streaming", "hold", "tool", "hold"], "done").await;
    spinner_where(&rig, &run, "reconnecting", |spinner| spinner["mode"] == "reconnecting").await;
    run.gate.notify_one();
    let left = spinner_where(&rig, &run, "responding", |spinner| spinner["mode"] != "reconnecting").await;
    assert_eq!(
        (
            left["retryAt"].is_null(),
            left["retryInMs"].is_null(),
            left["reasonClass"].is_null(),
            left["attempt"].is_null(),
            left["max"].is_null(),
            left["waitMs"].is_null()
        ),
        (true, true, true, true, true, true),
        "{left}"
    );
    run.gate.notify_one();
    spinner_where(&rig, &run, "tool-use", |spinner| spinner["mode"] == "tool-use").await;
    run.gate.notify_one();
    spinner_gone(&rig, &run).await;
    let deltas = rig.feeds.frames(run.handle.id.as_str()).into_iter().filter(|(_, method, _)| method.contains("delta")).count();
    assert_eq!(deltas, 0, "no text arrived");
}

/// `compacting` is the mode until the next requesting or streaming, or the turn's end: a pass that succeeds, one that is skipped
/// and one that fails each leave the mode of what came next.
#[tokio::test(start_paused = true)]
async fn compacting_ends_on_the_next_phase_or_the_turns_end() {
    let cases: [(&str, &'static [&'static str], &str, &[&str]); 3] = [
        ("success", &["compacting", "hold", "requesting", "hold", "streaming", "hold"], "done", &["compacting", "requesting", "responding"]),
        ("skipped", &["compacting", "hold", "requesting", "hold"], "done", &["compacting", "requesting"]),
        ("failed", &["compacting", "hold"], "failed", &["compacting"]),
    ];
    for (name, steps, ending, modes) in cases {
        let rig = Rig::new();
        let run = stage_turn(&rig, steps, ending).await;
        for mode in modes {
            spinner_where(&rig, &run, mode, |spinner| spinner["mode"] == *mode).await;
            run.gate.notify_one();
        }
        spinner_gone(&rig, &run).await;
        let _ = name;
    }
}

/// The provider's "still thinking" stage is the mode `model-thinking`, and the request's `Streaming` ends it.
#[tokio::test(start_paused = true)]
async fn model_thinking_ends_on_streaming() {
    let rig = Rig::new();
    let run = stage_turn(&rig, &["model_thinking", "hold", "streaming", "hold"], "done").await;
    spinner_where(&rig, &run, "model-thinking", |spinner| spinner["mode"] == "model-thinking").await;
    run.gate.notify_one();
    spinner_where(&rig, &run, "responding", |spinner| spinner["mode"] == "responding").await;
    run.gate.notify_one();
    spinner_gone(&rig, &run).await;
}

/// The quiet cue is its own field of the spinner: a stage neither sets nor clears it, and progress that resumes is what clears it.
#[tokio::test(start_paused = true)]
async fn the_quiet_cue_is_independent_of_the_stage_and_clears_when_progress_resumes() {
    let rig = Rig::new();
    let run = stage_turn(&rig, &["quiet", "hold", "reconnecting", "hold", "streaming", "resumed", "hold"], "done").await;
    let quiet = spinner_where(&rig, &run, "quiet", |spinner| !spinner["quiet"].is_null()).await;
    assert_eq!(quiet["quiet"]["quietMs"], 30_000);
    run.gate.notify_one();
    let retrying = spinner_where(&rig, &run, "reconnecting", |spinner| spinner["mode"] == "reconnecting").await;
    assert!(!retrying["quiet"].is_null(), "the stage did not clear the quiet cue");
    run.gate.notify_one();
    let resumed = spinner_where(&rig, &run, "resumed", |spinner| spinner["mode"] == "responding" && spinner["quiet"].is_null()).await;
    assert!(resumed["retryAt"].is_null());
    run.gate.notify_one();
    spinner_gone(&rig, &run).await;
}

/// `abortRuntime` aborts synchronously: a control lane that is full (the actor has not drained it) cannot
/// refuse the user's stop.
#[tokio::test(start_paused = true)]
async fn interrupt_cancels_the_run_while_the_control_lane_is_full() {
    let rig = Rig::new();
    let (seen_tx, seen_rx) = tokio::sync::oneshot::channel::<String>();
    let seen_tx = Mutex::new(Some(seen_tx));
    let seen_tx = Arc::new(seen_tx);
    rig.set_script(Arc::new(move |run| {
        let seen_tx = seen_tx.clone();
        Box::pin(async move {
            run.cancel.cancelled().await;
            if let Some(tx) = seen_tx.lock().unwrap().take() {
                let _ = tx.send(run.signal.reason());
            }
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let started = turn(&handle, "long job", "op-1").await;
    let turn_id = TurnId::from(started["turnId"].as_str().expect("turn id"));

    // No await between the fill and the interrupt: the actor drains nothing.
    let mut filled = 0;
    while handle.cell.ctl_tx.try_send(crate::session::control::Ctl::RefreshSurface).is_ok() {
        filled += 1;
    }
    assert_eq!(filled, 32, "the control lane holds 32");
    handle.interrupt(&turn_id, None).expect("interrupt");

    let expected = format!("Session \"{}\" closed: runtime abort (reason=user-cancel)", handle.id.as_str());
    assert_eq!(seen_rx.await.expect("the script observed the cancel"), expected);
}
