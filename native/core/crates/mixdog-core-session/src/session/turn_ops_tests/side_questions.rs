//! Side questions: answered, cancelled, run in the background and timed out.

use super::*;

/// `askSideQuestion` (`side-question.mjs`): Node's refusals, the `<side-question>` prompt, the
/// trimmed answer, and the tool-attempt and empty-answer texts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_side_question_is_answered_from_the_saved_request_with_nodes_texts() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let ask = |q: &'static str, op: &'static str| call(&handle, "thread/askSide", json!({ "question": q }), op);

    assert_eq!(plain_error(ask("  \n", "a-1").await.expect_err("empty")), "Side question is empty.");
    assert_eq!(plain_error(ask("why?", "a-2").await.expect_err("no request")), "Send a message first, then try /btw.");
    assert_eq!(rig.side.begins.load(std::sync::atomic::Ordering::SeqCst), 0, "a missing request aborts nothing");

    rig.side.request.store(true, std::sync::atomic::Ordering::SeqCst);
    *super::super::testing::lock(&rig.side.reply) = Some(reply("  because.\n", false));
    assert_eq!(ask("  why?  ", "a-3").await.expect("answered"), json!({ "text": "because." }));
    let prompt = super::super::testing::lock(&rig.side.prompts)[0].clone();
    assert!(prompt.starts_with("<side-question>\nThe user is asking you a quick side question.") && prompt.ends_with("\n\nwhy?\n</side-question>"), "{prompt}");

    *super::super::testing::lock(&rig.side.reply) = Some(reply("x", true));
    assert_eq!(
        ask("q", "a-4").await.expect("answered")["text"],
        "The model tried to use a tool instead of answering. A side question cannot run tools; try asking it differently."
    );
    *super::super::testing::lock(&rig.side.reply) = Some(reply(" ", false));
    assert_eq!(ask("q", "a-5").await.expect("answered")["text"], "The model returned no answer.");
    *super::super::testing::lock(&rig.side.reply) = Some(Err(super::super::turn_ops::SideFailure::Failed("provider down".into())));
    assert_eq!(plain_error(ask("q", "a-6").await.expect_err("failed")), "provider down");
}

/// `cancelSide`: aborts the question in flight with `Side question canceled.`; a new question
/// aborts the previous one.
#[tokio::test(start_paused = true)]
async fn a_side_question_in_flight_is_canceled_by_cancel_side_or_a_newer_question() {
    let rig = Rig::new();
    rig.side.request.store(true, std::sync::atomic::Ordering::SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let begun = |n: usize| rig.side.begins.load(std::sync::atomic::Ordering::SeqCst) == n;

    let mut first = {
        let (handle, q) = (handle.clone(), json!({ "question": "one" }));
        tokio::spawn(async move { call(&handle, "thread/askSide", q, "s-1").await })
    };
    eventually_on_until!(&[&rig.side.began], || begun(1).then_some(()), &mut first).await;
    assert_eq!(call(&handle, "thread/cancelSide", json!({}), "s-2").await.expect("canceled"), Value::Null);
    assert_eq!(plain_error(first.await.expect("joined").expect_err("canceled")), "Side question canceled.");

    let mut second = {
        let (handle, q) = (handle.clone(), json!({ "question": "two" }));
        tokio::spawn(async move { call(&handle, "thread/askSide", q, "s-3").await })
    };
    eventually_on_until!(&[&rig.side.began], || (begun(2) && super::super::testing::lock(&rig.side.prompts).len() == 2).then_some(()), &mut second).await;
    *super::super::testing::lock(&rig.side.reply) = Some(reply("done", false));
    assert_eq!(call(&handle, "thread/askSide", json!({ "question": "three" }), "s-4").await.expect("answered"), json!({ "text": "done" }));
    assert_eq!(plain_error(second.await.expect("joined").expect_err("replaced")), "Side question canceled.");
}

/// A question the client asks on its own (`background`) never takes the session's side run: beside the user's question
/// it is answered with nothing, a second one asked while the first runs waits for the first's answer instead of
/// starting, and a turn that starts ends it.
#[tokio::test(start_paused = true)]
async fn a_background_side_question_leaves_the_users_running_is_asked_once_and_ends_with_the_next_turn() {
    let rig = Rig::new();
    rig.side.request.store(true, std::sync::atomic::Ordering::SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let begun = |n: usize| rig.side.begins.load(std::sync::atomic::Ordering::SeqCst) == n;
    let guess = |op: &'static str| call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), op);

    let mut user = {
        let (handle, q) = (handle.clone(), json!({ "question": "one" }));
        tokio::spawn(async move { call(&handle, "thread/askSide", q, "b-1").await })
    };
    eventually_on_until!(&[&rig.side.began], || begun(1).then_some(()), &mut user).await;
    assert_eq!(guess("b-2").await.expect("answered"), json!({ "text": "" }));
    assert!(begun(1), "the user's question kept the side run");
    call(&handle, "thread/cancelSide", json!({}), "b-3").await.expect("canceled");
    assert_eq!(plain_error(user.await.expect("joined").expect_err("canceled")), "Side question canceled.");

    let mut first = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), "b-4").await })
    };
    eventually_on_until!(&[&rig.side.began], || (begun(2) && super::super::testing::lock(&rig.side.prompts).len() == 2).then_some(()), &mut first).await;
    let second = guess("b-5");
    tokio::pin!(second);
    assert!(futures::poll!(&mut second).is_pending(), "it waits for the one in flight");
    // The turn's start reaches the session after the second request did.
    turn(&handle, "work", "b-6").await;
    assert_eq!(first.await.expect("joined").expect("ended by the turn"), json!({ "text": "" }));
    assert_eq!(second.await.expect("answered"), json!({ "text": "" }));
    assert!(begun(2), "the second request started no side run of its own");

    // An answered one is kept until the next turn: the surface that asks later gets it without another run.
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(std::sync::atomic::Ordering::SeqCst)).then_some(())).await;
    *super::super::testing::lock(&rig.side.reply) = Some(reply(" next ", false));
    assert_eq!(guess("b-7").await.expect("answered"), json!({ "text": "next" }));
    assert_eq!(guess("b-8").await.expect("answered"), json!({ "text": "next" }));
    assert!(begun(3), "asked once for the turn");
}

/// An approval still waiting on the person after the turn ended (a call its run let go of asked it) holds the guess back:
/// the person answers that first. Once the ask is closed, the guess runs.
#[tokio::test(start_paused = true)]
async fn a_background_side_question_is_skipped_while_an_approval_waits() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.side.request.store(true, SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let asked = super::super::tests::asked_past_its_run(&rig, &directory).await;
    let handle = asked.handle.clone();
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.busy.load(SeqCst)).then_some(())).await;
    let guess = |op: &'static str| call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), op);
    *super::super::testing::lock(&rig.side.reply) = Some(reply("run tests", false));

    assert_eq!(guess("p-1").await.expect("answered"), json!({ "text": "" }));
    assert_eq!(rig.side.begins.load(SeqCst), 0, "an open approval starts no background side run");

    asked.asking.abort();
    mixdog_core_api::domain::approval::ApprovalGate::released(&asked.port, "c1").await;
    let closed =
        || rig.sink.events().into_iter().any(|event| matches!(&event, mixdog_core_api::mock::ServerRequestEvent::Resolved(id, _) if *id == asked.request.id));
    eventually_on!(&[&handle.cell.stepped], || closed().then_some(())).await;
    assert_eq!(guess("p-2").await.expect("answered"), json!({ "text": "run tests" }));
    assert_eq!(rig.side.begins.load(SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn a_background_side_question_is_skipped_after_failed_or_interrupted_turns() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    let rig = Rig::new();
    rig.side.request.store(true, SeqCst);
    let step = Arc::new(AtomicUsize::new(0));
    let next_step = step.clone();
    rig.set_script(Arc::new(move |run| {
        let next_step = next_step.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            match next_step.fetch_add(1, SeqCst) {
                0 | 3 => RunOutcome::Failed(mixdog_protocol::TurnError { message: "boom".into(), data: json!({}), provider_error: None }),
                1 => RunOutcome::Interrupted,
                _ => RunOutcome::Completed(Default::default()),
            }
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let begun = |n: usize| rig.side.begins.load(SeqCst) == n;
    let guess = |op: &'static str| call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), op);

    turn(&handle, "first", "f-1").await;
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 1 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(guess("f-2").await.expect("answered"), json!({ "text": "" }));
    assert!(begun(0), "failed turn starts no background side run");

    turn(&handle, "second", "f-3").await;
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 2 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(guess("f-4").await.expect("answered"), json!({ "text": "" }));
    assert!(begun(0), "interrupted turn starts no background side run");

    turn(&handle, "third", "f-5").await;
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 3 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    *super::super::testing::lock(&rig.side.reply) = Some(reply("run tests", false));
    assert_eq!(guess("f-6").await.expect("answered"), json!({ "text": "run tests" }));
    assert!(begun(1), "completed turn runs background side question");

    turn(&handle, "fourth", "f-7").await;
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 4 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(guess("f-8").await.expect("answered"), json!({ "text": "" }));
    assert!(begun(1), "later failed turn starts no background side run");
    *super::super::testing::lock(&rig.side.reply) = Some(reply("still works", false));
    assert_eq!(call(&handle, "thread/askSide", json!({ "question": "why?" }), "f-9").await.expect("answered"), json!({ "text": "still works" }));
    assert!(begun(2), "user side question still runs after failed turn");
}

#[tokio::test(start_paused = true)]
async fn a_hung_background_side_question_times_out_and_cancels_its_run() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.side.request.store(true, SeqCst);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let begun = |n: usize| rig.side.begins.load(SeqCst) == n;

    let mut hung = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), "t-1").await })
    };
    eventually_on_until!(&[&rig.side.began], || (begun(1) && super::super::testing::lock(&rig.side.prompts).len() == 1).then_some(()), &mut hung).await;

    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    assert_eq!(hung.await.expect("joined").expect("answered"), json!({ "text": "" }));

    turn(&handle, "work", "t-2").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::tests::runs_started(&rig, &handle.id) == 1 && idle(&handle) && !handle.cell.busy.load(SeqCst))
        .then_some(()))
    .await;
    *super::super::testing::lock(&rig.side.reply) = Some(reply("run tests", false));
    assert_eq!(
        call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), "t-3").await.expect("answered"),
        json!({ "text": "run tests" })
    );
    assert!(begun(2), "timed-out run cancelled its token so a later background guess can run");
}

#[tokio::test(start_paused = true)]
async fn a_late_background_completion_does_not_poison_a_new_turn_or_coalesce_across_turns() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
    use tokio::sync::Notify;

    struct LateSide {
        begins: AtomicUsize,
        sends: AtomicUsize,
        started: Notify,
        release_first: Notify,
        release_second: Notify,
    }

    #[async_trait::async_trait]
    impl super::super::turn_ops::SideQuestions for LateSide {
        async fn has_request(&self, _: &mixdog_core_api::ids::ThreadId) -> bool {
            true
        }
        fn begin(&self, _: &mixdog_core_api::ids::ThreadId) -> super::super::turn_ops::SideRun {
            super::super::turn_ops::SideRun { cancel: CancellationToken::new(), end: Box::new(()) }
        }
        fn begin_free(&self, _: &mixdog_core_api::ids::ThreadId) -> Option<super::super::turn_ops::SideRun> {
            self.begins.fetch_add(1, SeqCst);
            Some(super::super::turn_ops::SideRun { cancel: CancellationToken::new(), end: Box::new(()) })
        }
        fn cancel(&self, _: &mixdog_core_api::ids::ThreadId) -> bool {
            false
        }
        fn forget(&self, _: &mixdog_core_api::ids::ThreadId, _: super::super::turn_ops::SideEnd) {}
        async fn send(
            &self,
            _: &mixdog_core_api::ids::ThreadId,
            _: &str,
            _: &str,
            _: bool,
            _: &CancellationToken,
        ) -> Result<super::super::turn_ops::SideReply, super::super::turn_ops::SideFailure> {
            let call = self.sends.fetch_add(1, SeqCst);
            self.started.notify_waiters();
            if call == 0 {
                self.release_first.notified().await;
                Ok(super::super::turn_ops::SideReply { content: "stale gen 0".into(), tool_call: false })
            } else {
                self.release_second.notified().await;
                Ok(super::super::turn_ops::SideReply { content: "fresh gen 1".into(), tool_call: false })
            }
        }
    }

    let rig = Rig::new();
    let side = Arc::new(LateSide {
        begins: AtomicUsize::new(0),
        sends: AtomicUsize::new(0),
        started: Notify::new(),
        release_first: Notify::new(),
        release_second: Notify::new(),
    });
    let step = Arc::new(AtomicUsize::new(0));
    let turn_gate = Arc::new(Notify::new());
    let (next_step, gate) = (step.clone(), turn_gate.clone());
    rig.set_script(Arc::new(move |run| {
        let (next_step, gate) = (next_step.clone(), gate.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            match next_step.fetch_add(1, SeqCst) {
                0 => {
                    gate.notified().await;
                    RunOutcome::Completed(Default::default())
                }
                _ => RunOutcome::Failed(mixdog_protocol::TurnError { message: "boom".into(), data: json!({}), provider_error: None }),
            }
        })
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.side = side.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let guess = |op: &'static str| call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), op);

    let mut stale = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), "g-1").await })
    };
    eventually_on_until!(&[&side.started], || (side.sends.load(SeqCst) == 1).then_some(()), &mut stale).await;
    let coalesced = guess("g-2");
    tokio::pin!(coalesced);
    assert!(futures::poll!(&mut coalesced).is_pending(), "second waiter coalesces onto gen-0 job");

    turn(&handle, "first", "t-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    assert_eq!(coalesced.await.expect("flushed on turn start"), json!({ "text": "" }));

    assert_eq!(guess("g-3").await.expect("refused while busy"), json!({ "text": "" }));
    assert_eq!(side.begins.load(SeqCst), 1);

    turn_gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 1 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;

    let mut fresh = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/askSide", json!({ "question": "guess", "background": true }), "g-4").await })
    };
    eventually_on_until!(&[&side.started], || (side.sends.load(SeqCst) == 2).then_some(()), &mut fresh).await;
    let fresh_waiter = guess("g-5");
    tokio::pin!(fresh_waiter);
    assert!(futures::poll!(&mut fresh_waiter).is_pending(), "waiter coalesces onto gen-1 job");

    side.release_first.notify_one();
    assert_eq!(stale.await.expect("joined").expect("stale discarded"), json!({ "text": "" }));
    assert!(futures::poll!(&mut fresh_waiter).is_pending(), "stale gen-0 completion does not disturb gen-1 waiters");

    side.release_second.notify_one();
    assert_eq!(fresh.await.expect("joined").expect("fresh answer"), json!({ "text": "fresh gen 1" }));
    assert_eq!(fresh_waiter.await.expect("coalesced gen-1 answer"), json!({ "text": "fresh gen 1" }));
    assert_eq!(guess("g-6").await.expect("cached gen-1 answer"), json!({ "text": "fresh gen 1" }));
    assert_eq!(side.begins.load(SeqCst), 2);

    turn(&handle, "second", "t-2").await;
    eventually_on!(&[&handle.cell.stepped], || (step.load(SeqCst) == 2 && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(guess("g-7").await.expect("skipped after failure"), json!({ "text": "" }));
    assert_eq!(side.begins.load(SeqCst), 2);
}
