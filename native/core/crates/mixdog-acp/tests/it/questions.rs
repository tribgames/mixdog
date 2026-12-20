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

async fn routed_question(world: &World, prompt: &str) -> Result<AgentAnswer, AgentAskError> {
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let Some(RouteSender::Agent(agent)) = facts.sender(None, &world.preset.provider).await.unwrap() else { panic!("expected agent") };
    within("the answer", agent.ask_routed("default", None, "SUMMARIZE", prompt)).await
}

/// What a question outside every conversation learns of the account is the agent's state, as a turn's is: a refusal
/// of the account and a sign-in that no longer holds show on the agent's row.
#[tokio::test]
async fn a_questions_word_on_the_account_is_the_agents_state() {
    for (word, state) in [("suspended", "failed"), ("notice UNAUTHENTICATED (code 401)", "signedOut")] {
        let world = World::new(&[]);
        assert_eq!(world.checked().await["state"], "ready");
        let answered = routed_question(&world, word).await;
        assert!(matches!(answered, Err(AgentAskError::Unavailable(_))), "{word}: {answered:?}");
        assert_eq!(world.agents.status()["agents"][0]["state"], state, "{word}");
    }
}

#[tokio::test]
async fn a_routed_question_can_replace_an_absent_or_exhausted_agent_but_not_a_refusal() {
    assert!(matches!(routed_question(&uninstalled(&[]), "whoami").await, Err(AgentAskError::Unavailable(_))));
    let world = World::official(&[]);
    let quota = routed_question(&world, "quotanotice").await;
    assert!(matches!(quota, Err(AgentAskError::Unavailable(message)) if message.starts_with("Usage Limit Reached")));
    assert!(matches!(routed_question(&world, "stopreason_n 2 refusal").await, Err(AgentAskError::Failed(_))));
}

/// A title the agent's output limit stopped is told from other failures, so the next route is asked for it.
#[tokio::test]
async fn a_title_question_the_output_limit_stops_is_an_output_limit_not_a_failure() {
    let world = World::new(&[]);
    let capped = routed_question(&world, "stopreason max_tokens").await;
    assert!(matches!(&capped, Err(AgentAskError::OutputLimit(message)) if message.contains("output tokens")), "{capped:?}");
    for other in ["stopreason refusal", "stopreason max_turn_requests"] {
        assert!(matches!(routed_question(&world, other).await, Err(AgentAskError::Failed(_))), "{other}");
    }
}
