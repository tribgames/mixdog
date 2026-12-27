//! Questions answered outside every conversation.

use super::*;

/// What the session's own model writes outside a turn (a summary) an agent writes in a process and a session of
/// its own: it holds nothing of any conversation, takes the instructions where the agent takes a system prompt (else
/// ahead of the question), and ends with the answer.
#[tokio::test]
async fn a_question_outside_every_conversation_is_answered_in_a_session_of_its_own_that_ends_with_it() {
    let world = World::new(&[]);
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    // The check's own session is closed as well: what the question adds is counted.
    world.checked().await;
    let closed = world.logged("session/close");
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now.clone())).await.expect("an answer");
    assert_eq!(world.logged("session/close"), closed + 1, "the question's session is closed in the agent, so it is in no list of the agent's");
    assert!(answered.text.starts_with("session=sess-1 resumed=false loaded=false append=SUMMARIZE model=m1"), "{answered:?}");
    assert!(answered.text.ends_with(" lead= images=0"), "{answered:?}");
    assert_eq!(answered.stop_reason.as_deref(), Some("end_turn"));
    assert_eq!(answered.usage.as_ref().map(|usage| (usage.input_tokens, usage.output_tokens)), Some((10, 5)));
    world.all_exited().await;
    assert!(world.agents.running(&thread()).is_none(), "the question's process is no session's");

    let plain = World::new(&[("FAKE_AGENT_NO_APPEND", "1")]);
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&plain.agents, &plain.preset, "default", "SUMMARIZE", "whoami", now.clone())).await.expect("an answer");
    assert!(answered.text.contains(" append= ") && answered.text.ends_with(" lead=SUMMARIZE images=0"), "{answered:?}");

    world.enabled.store(false, Ordering::SeqCst);
    assert!(within("the refusal", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "whoami", now)).await.is_err());
}

/// A question outside every conversation has nobody to approve what the agent asks to do: the agent is refused the
/// call and goes on to answer, as a session with nobody to approve refuses it.
#[tokio::test]
async fn a_permission_the_agent_asks_for_during_a_question_is_refused_and_the_question_answered() {
    let world = World::new(&[]);
    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let answered = within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "permission delete_file", now)).await;
    assert_eq!(answered.map(|answered| answered.text), Ok("option:no".to_owned()));
}
