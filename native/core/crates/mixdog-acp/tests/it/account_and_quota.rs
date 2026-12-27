//! Account refusals, sign-outs, failure notices and spent quotas.

use super::*;

/// No committed row of `surface` shows the agent's notice of a failure.
fn no_notice_shown(surface: &Surface) {
    assert!(!surface.rows().iter().any(|row| row.to_string().contains('⚠')), "{:?}", surface.rows());
}

/// A reply that ends on the agent's notice of a failure of its own is no answer: the turn fails with what the notice
/// says, and the agent's state stands.
#[tokio::test]
async fn a_failure_notice_the_reply_ends_on_is_the_turns_error() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let failed = "failed to construct executor: plan model not specified; you must specify a valid model";
    let end = world.ask(&surface, &format!("notice {failed}"), Turns::default()).await;
    assert_eq!(end, TurnEnd::Failed { message: failed.into(), code: None, reported: true, notice: None });
    no_notice_shown(&surface);
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}

/// A notice that the agent's sign-in no longer holds fails the turn and signs the agent out: its row says so, and the
/// next turn's start finds it signed out, with the sign-in to offer.
#[tokio::test]
async fn an_authentication_notice_the_reply_ends_on_fails_the_turn_and_signs_the_agent_out() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "notice UNAUTHENTICATED (code 401)", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == "UNAUTHENTICATED (code 401)"), "{end:?}");
    no_notice_shown(&surface);
    assert_eq!(world.agents.status()["agents"][0]["state"], "signedOut");
    let refusal = world.agents.selectable(&world.preset).err().expect("a signed-out agent runs no turn");
    assert_eq!(refusal.message(&world.preset), "Antigravity is signed out. Sign in to it in Settings.");
    // The refusal reaches the run as a sign-in failure, typed as a provider's authentication failure is.
    assert!(refusal.signed_out());
    let error = world.agents.failure(&world.preset, refusal.message(&world.preset), Some(-32000), json!({}), None).await;
    assert_eq!(error.provider_error.map(|detail| (detail.provider, detail.kind)), Some((world.preset.provider.clone(), "auth".to_owned())));
}

/// Drives one turn on `world.preset` through `runs::drive` (the full `serve_with_refusal` -> `Agents::failure` chain)
/// and returns its outcome together with the observed surface and outer-failover guards.
async fn drive_quota_turn(
    world: &World,
    prompt: &str,
    model: &str,
    now_ms: i64,
) -> (mixdog_core_session::session::RunOutcome, Surface, Arc<AtomicBool>, Arc<Mutex<Option<ItemCommit>>>) {
    let surface = Surface::default();
    let output_produced = Arc::new(AtomicBool::new(false));
    let defer_final = Arc::new(Mutex::new(None));
    let turns = Arc::new(Turns::default());
    let header = json!({ "cwd": world.dir.path().to_string_lossy(), "model": model }).as_object().expect("header map").clone();
    let turn = mixdog_acp::runs::AgentTurn {
        thread: thread(),
        turn: TurnId::from("turn-1"),
        header,
        input: json!({ "role": "user", "content": prompt }),
        rules: Some("RULES".into()),
        surface: Arc::new(surface.clone()),
        cancel: CancellationToken::new(),
        progress: None,
        transcript: None,
        calls: None,
        conversation: turns.clone(),
        attachments: turns,
        on_tool_result: None,
        prompt_permit: None,
        steer_port: None,
        send_now: None,
        output_produced: Some(output_produced.clone()),
        defer_final: Some(defer_final.clone()),
        compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
    };
    let outcome = within("driven quota turn", mixdog_acp::runs::drive(&world.agents, &world.preset, Arc::new(move || now_ms), turn)).await;
    (outcome, surface, output_produced, defer_final)
}

/// Official `agy_acp_server` sends a CCPA quota stop as a plain text chunk plus `end_turn` with no usage. Driven through
/// `runs::drive` (the real `serve_with_refusal` -> `Agents::failure` chain), holding the chunk until turn end keeps
/// visible output, `defer_final` and `output_produced` clean so outer failover can take over:
/// - the server's own answer to `/usage` showing the model exhausted supplies its authoritative reset time;
/// - an answer that is silent about the model still classifies via the verbatim notice and parsed reset time;
/// - an answer that positively shows room for the model overrides the notice;
/// - the CLI's report is of the CLI's own sign-in, never the server's: its room overrides nothing, and it is not run;
/// - when the server cannot be asked, the verbatim notice classifies with its parsed reset time;
/// - trailing whitespace-only message or thought chunks after the notice do not flush it back into reply text.
#[tokio::test]
async fn an_official_quota_notice_fails_without_visible_output_so_fallback_can_take_over() {
    use mixdog_core_session::session::RunOutcome;

    let expected = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.";
    let now_ms = 1_700_000_000_000_i64;
    let parsed_reset_at = (now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64;
    let assert_clean_for_failover = |surface: &Surface, output_produced: &AtomicBool, defer_final: &Mutex<Option<ItemCommit>>| {
        assert!(
            !surface
                .events()
                .iter()
                .any(|event| matches!(event, Event::Started(_) | Event::Delta(_) | Event::ReasoningDelta(_) | Event::ReasoningDone(_) | Event::Commit(_))),
            "quota notice must emit no visible output before failover: {:?}",
            surface.events()
        );
        assert!(!output_produced.load(Ordering::SeqCst), "output_produced must stay false so outer failover runs");
        assert!(defer_final.lock().unwrap().is_none(), "defer_final must stay empty");
    };

    // The official server's own answer to `/usage`, as shipped: asked of a server of the read's own, under its sign-in.
    let server_said = |limit: &str| {
        let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE_TEXT", &format!("### Quota Limits\n{limit}"))], |_, _| {});
        async move {
            assert_eq!(world.checked().await["state"], "ready");
            let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&world, "quotanotice", "gemini-4-neon", now_ms).await;
            assert_clean_for_failover(&surface, &output_produced, &defer_final);
            assert_eq!((world.logged("usage prompt"), world.logged("usage")), (1, 0), "the server was asked, the CLI not run: {:?}", world.log());
            outcome
        }
    };

    // 1. Authoritative exhausted answer.
    let gemini_spent = "- **Gemini Models**\n  - **Five Hour Limit Remaining:** 0% remaining (resets Jan 01, 2030, 05:00 UTC)";
    let RunOutcome::Failed(spent) = server_said(gemini_spent).await else { panic!("expected a Failed outcome") };
    assert_eq!(spent.message, expected);
    assert_eq!(spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(1_893_474_000_000_u64));

    // 2. An answer silent about the model that ran (only the other models' group): the verbatim notice wins.
    let others_only = "- **Claude and GPT models**\n  - **Five Hour Limit Remaining:** 50% remaining (resets Jan 01, 2030, 06:00 UTC)";
    let RunOutcome::Failed(from_notice) = server_said(others_only).await else { panic!("expected a Failed outcome") };
    assert_eq!(from_notice.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(from_notice.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));

    // 3. An answer positively showing remaining room for the model overrides the notice.
    let gemini_left = "- **Gemini Models**\n  - **Five Hour Limit Remaining:** 40% remaining (resets Jan 01, 2030, 05:00 UTC)";
    let RunOutcome::Failed(not_spent) = server_said(gemini_left).await else { panic!("expected a Failed outcome") };
    assert!(not_spent.provider_error.is_none(), "the server's answer with room left must win: {not_spent:?}");

    // 4. The CLI ready with a report showing room: it is the CLI's sign-in, which may be another account, so the notice
    // still classifies the server's turn (whose own answer is silent about the model) and the CLI's report is not run.
    let left = r#"{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.4,"reset_time":"2030-01-01T05:00:00Z"}]}]}"#;
    let world_left = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE", left)], |_, _| {});
    assert_eq!(world_left.checked().await["state"], "ready");
    let cli_left = world_left.agents.presets().iter().find(|p| p.id == "antigravity-cli").expect("cli preset").clone();
    assert!(matches!(within("cli look left", world_left.agents.look(&cli_left)).await, Some(Readiness::Ready { .. })));
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&world_left, "quotanotice", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(other_sign_in) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(other_sign_in.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"), "{other_sign_in:?}");
    assert_eq!(other_sign_in.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));
    assert_eq!(world_left.logged("usage"), 0, "the CLI's report is not the server's account: {:?}", world_left.log());
    assert_eq!(world_left.logged("usage prompt"), 1, "the server's own answer was asked: {:?}", world_left.log());

    // 5. With a server that lists no `/usage` and no CLI, the verbatim notice classifies with its parsed reset.
    let official_only = World::official(&[("FAKE_AGENT_NO_USAGE_COMMAND", "1")]);
    assert_eq!(official_only.checked().await["state"], "ready");
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&official_only, "quotanotice", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(parsed) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(parsed.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(parsed.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));

    // 6. Trailing whitespace-only message and thought chunks after the notice must not flush it into reply text.
    let (outcome, surface, output_produced, defer_final) = drive_quota_turn(&official_only, "quotanoticews", "gemini-4-neon", now_ms).await;
    assert_clean_for_failover(&surface, &output_produced, &defer_final);
    let RunOutcome::Failed(ws_spent) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(ws_spent.message, expected);
    assert_eq!(ws_spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(ws_spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(parsed_reset_at));
}

/// When the official server hits a quota stop mid-turn after earlier work already recorded usage, the trailing quota
/// notice still fails the turn as `quota_exhausted` through `runs::drive` (enabling `continue_in_model`), keeps the
/// earlier output and usage, and does not commit the quota notice text as an assistant message.
#[tokio::test]
async fn an_official_mid_turn_quota_notice_fails_with_usage_preserved_and_notice_hidden() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let now_ms = 1_700_000_000_000_i64;
    let expected = "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.";
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticemid", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.message, expected);
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(err.data["providerFacts"]["quotaExhausted"]["resetAt"], json!((now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64));
    assert!(shown(&surface, "Working on it."), "earlier work stays committed: {:?}", surface.rows());
    assert!(!shown(&surface, "Usage Limit Reached"), "quota notice must not be committed: {:?}", surface.rows());
    let usage = surface.usage();
    assert_eq!((usage.input_tokens, usage.output_tokens), (50, 12));
}

/// An image prompt the server cancels on its own, with no usage, while the quota notice is held: a cancellation.
#[tokio::test]
async fn an_image_cancelled_by_the_server_while_the_quota_notice_is_held_is_a_cancellation() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_CANCELLED".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("the image is cancelled");
    assert_eq!(err.kind, mixdog_acp::image::AcpImageErrorKind::Cancelled, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// On the preset whose quota notice is known, a refusal that carries no notice stays a refusal, and records no quota stop.
#[tokio::test]
async fn a_refusal_without_the_quota_notice_stays_a_refusal() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "stopreason_n 2 refusal", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Completed(result) = outcome else { panic!("expected Completed outcome, got {outcome:?}") };
    assert_eq!(result.termination, Some(mixdog_agent::response::Termination::Refusal));
    assert!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").is_none());
}

/// A normal answer (`end_turn` with usage, in its answer or streamed as an update before it) that ends on the words of
/// the quota notice, streamed in pieces or as one chunk, is the reply: the turn completes with them in it, and no quota
/// stop is recorded, as web search and image generation decide it.
#[tokio::test]
async fn a_quota_notice_quoted_at_the_end_of_a_normal_answer_stays_the_reply_and_records_no_stop() {
    use mixdog_core_session::session::RunOutcome;

    for prompt in ["quotanoticequoted", "quotanoticequotedwhole", "quotanoticequotedstreamed"] {
        let world = World::official(&[]);
        assert_eq!(world.checked().await["state"], "ready");
        let (outcome, surface, _, defer_final) = drive_quota_turn(&world, prompt, "gemini-4-neon", 1_700_000_000_000).await;
        assert!(matches!(outcome, RunOutcome::Completed(_)), "{prompt}: {outcome:?}");
        // The run defers the reply's final row to its caller, which commits it.
        let reply = defer_final.lock().unwrap().as_ref().map(|row| row.body.to_string()).unwrap_or_default();
        assert!(
            reply.contains("Your limit will reset in 2 days, 19 hours.") || shown(&surface, "Your limit will reset in 2 days, 19 hours."),
            "{prompt}: the quoted words are the reply's: {reply} {:?}",
            surface.events()
        );
        assert!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").is_none(), "{prompt}: no stop is recorded");
    }
}

/// A call of the agent's own still running when its quota stops the turn gets a result that says it was interrupted
/// and that its outcome is unknown, so a model that goes on from the turn checks it instead of taking it as done.
#[tokio::test]
async fn a_call_open_when_the_quota_stops_the_turn_is_left_as_interrupted() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticeopen", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    let results: Vec<String> = surface.rows().iter().filter(|row| row["role"] == "tool").map(|row| row.to_string()).collect();
    assert!(
        results.len() == 1 && results[0].contains("Interrupted:") && results[0].contains("whether it took effect is unknown"),
        "the open call is closed as interrupted: {results:?}"
    );
}

/// A chunk held as the possible start of the quota notice is the reply's when the agent cancels the prompt itself.
#[tokio::test]
async fn a_held_chunk_is_kept_when_the_agent_cancels_its_prompt() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "heldagentcancel", Turns::default()).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(shown(&surface, "Usage Limit"), "the held chunk is kept: {:?}", surface.rows());
}

/// A turn whose agent no longer holds its session (it answers the prompt that the session is not found, or tells of it
/// in a notice) leaves that session behind: its process ends, the conversation stops naming it, and the next turn
/// starts a new one with the conversation handed over, as after a compaction.
#[tokio::test]
async fn a_lost_session_is_left_behind_and_the_next_turn_starts_a_new_one_on_the_summary() {
    for (word, said) in [("lost", "Session not found: sess-9"), ("notice Failed to rebuild agent", "Failed to rebuild agent")] {
        let world = World::new(&[]);
        let surface = Surface::default();
        let input = json!({ "role": "user", "content": word });
        let end =
            within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default()))
                .await;
        assert!(matches!(&end, TurnEnd::Failed { message, .. } if message == said), "{word}: {end:?}");
        let changes: Vec<_> = surface.events().into_iter().filter_map(|event| if let Event::Header(change) = event { Some(change) } else { None }).collect();
        assert_eq!(changes.last().map(|change| change.unset.clone()), Some(vec![mixdog_acp::runs::SESSION_KEY.to_owned()]), "{word}");
        assert!(world.agents.running(&thread()).is_none(), "{word}: the process that held the lost session ended");

        let surface = Surface::default();
        let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
        let answered = completed_text(&end);
        assert!(answered.contains(" resumed=false") && answered.contains("## User\nearlier talk"), "{word}: {answered}");
    }
}

/// A reply that ends on a "⚠" warning and is answered with usage is a reply: only the agent's own notice closes a
/// prompt with no usage.
#[tokio::test]
async fn a_reply_ending_on_a_warning_sign_with_usage_is_a_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnlast", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.starts_with("Done.") && said.contains("⚠ Warning: the tests were skipped."), "{said:?}");
    assert!(shown(&surface, "⚠ Warning: the tests were skipped."), "{:?}", surface.rows());
}

/// The agent's word that the account may not use it, told as its notice of a failure, refuses the turn in those words
/// and is the agent's state, as the same words in a whole reply are.
#[tokio::test]
async fn an_account_refusal_told_as_a_notice_refuses_the_turn_and_is_the_agents_state() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let said = "This service has been disabled in this account for violation of Terms of Service.";
    let end = world.ask(&surface, &format!("notice {said}"), Turns::default()).await;
    assert_eq!(end, TurnEnd::Refused { message: said.into() });
    no_notice_shown(&surface);
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["message"]), (&json!("failed"), &json!(said)), "{agent}");
}

/// A session with nobody to approve (a routine, an unattended run) refuses what the agent asks to do, as it refuses
/// Mixdog's own calls there, and says so: a command the session's gate would ask about, and work of a kind the gate
/// never judges, alike.
#[tokio::test]
async fn a_session_with_nobody_to_approve_refuses_the_agents_own_calls() {
    let (world, tools) = handing(&[]);
    for (word, judged) in [("askrun ls", true), ("permission delete_file", false)] {
        let surface = Surface::default();
        let calls = judged.then(|| tools.calls(&surface));
        let end = within("the turn", world.prompt_with(&thread(), &surface, word, None, CancellationToken::new(), calls)).await;
        assert_eq!(completed_text(&end), "option:no", "{word}");
        let notices = surface.notices();
        assert!(notices.len() == 1 && notices[0].ends_with("was not allowed: this session has nobody to approve it."), "{word}: {notices:?}");
    }
}

#[tokio::test]
async fn a_sign_in_that_succeeds_ends_a_standing_refusal_of_the_account() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    world.ask(&Surface::default(), "suspended", Turns::default()).await;
    assert_eq!(world.checked().await["state"], "failed");
    // What the account flows run once the agent's sign-in program ended signed in: the CLI opens a session, so the
    // sign-in is held, and the account the user signed in with is not held to the refusal.
    let settled = within("the sign-in's settle", (world.agents.settle_login(&world.preset))(true)).await;
    assert_eq!(settled, Ok(true));
    assert_eq!(world.agents.status()["agents"][0]["state"], "ready");
}
