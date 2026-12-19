//! Account refusals, sign-outs, failure notices and spent quotas.

use super::*;

/// An account the agent refused is still the one signed in: it can be signed out, to sign in with another.
#[tokio::test]
async fn an_account_the_agent_refused_can_still_be_signed_out() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["canSignOut"], true);
    world.ask(&Surface::default(), "suspended", Turns::default()).await;
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["canSignOut"]), (&json!("failed"), &json!(true)), "{agent}");
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(world.checked().await["state"], "signedOut");
}

/// Where the CLI's own login opens its page in the system's browser (a system with a display it keeps), the window that
/// asked for the sign-in is told so, and opens no second tab.
#[tokio::test]
async fn a_cli_login_that_opens_the_browser_itself_tells_the_window_so() {
    let world = World::new(&[]);
    assert_eq!(world.checked().await["loginOpensBrowser"], json!(cfg!(windows) || cfg!(target_os = "macos")));
}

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

/// The official server's quota notice streamed in pieces after a call of its own, followed by that call's late update
/// and a blank chunk, in a prompt closed as a `refusal`: the turn is a spent quota with the notice's reset, never a
/// refusal; the work before it stays, the notice is no reply, and the stop stays the route's for every session.
#[tokio::test]
async fn a_streamed_quota_notice_closed_as_a_refusal_after_tool_work_fails_as_a_spent_quota() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let now_ms = 1_700_000_000_000_i64;
    let reset_at = (now_ms + (2 * 86_400 + 19 * 3_600) * 1_000) as u64;
    let (outcome, surface, _, _) = drive_quota_turn(&world, "quotanoticesplit", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.message, "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 2 days, 19 hours.");
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(err.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(reset_at));
    assert!(shown(&surface, "Working on it."), "earlier work stays committed: {:?}", surface.rows());
    assert!(!shown(&surface, "Usage Limit"), "quota notice must not be committed: {:?}", surface.rows());
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    assert_eq!(facts.agent_quota_stop(&world.preset.provider, "gemini-4-neon").and_then(|stop| stop.info.reset_at), Some(reset_at));
}

/// The official server's quota notice streamed in pieces during an agent web search, after the search and followed by
/// its late update and a blank chunk, in a prompt closed as a `refusal`: the search fails on the spent quota, as chat
/// does, never with the notice as its answer.
#[tokio::test]
async fn a_quota_notice_streamed_in_pieces_during_an_agent_web_search_fails_it_on_the_spent_quota() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchErrorKind;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let request = mixdog_tools::web::AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: "quotanoticesplit".into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    };
    let err = within("the search", search.search(request, &CancellationToken::new())).await.expect_err("the search fails on the spent quota");
    assert_eq!(err.kind, AcpSearchErrorKind::Capacity, "{err:?}");
    assert!(err.message.starts_with("Usage Limit Reached") && err.message.ends_with("Your limit will reset in 2 days, 19 hours."), "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is recorded");
}

/// The official server's quota notice streamed in pieces during an agent image generation, followed by a blank thought,
/// in a prompt closed with no usage: the generation fails on the spent quota, as chat does, never as a missing image.
#[tokio::test]
async fn a_quota_notice_streamed_in_pieces_during_an_agent_image_generation_fails_it_on_the_spent_quota() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_SPLIT".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("the image fails on the spent quota");
    assert_eq!(err.kind, mixdog_acp::image::AcpImageErrorKind::Capacity, "{err:?}");
    assert!(err.message.ends_with("Your limit will reset in 2 days, 19 hours."), "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is recorded");
}

fn notice_search(query: &str) -> mixdog_tools::web::AcpSearchRequest {
    mixdog_tools::web::AcpSearchRequest {
        provider: "acp-antigravity".into(),
        model: "default".into(),
        effort: None,
        query: query.into(),
        site: None,
        locale: None,
        max_results: 5,
        context_size: "low".into(),
    }
}

/// An agent web search whose answer ends on the quoted quota notice, its usage streamed as an update and none in the
/// prompt's answer: the search reported its usage, so it returns its answer and citations, not a quota failure.
#[tokio::test]
async fn a_search_answer_quoting_the_quota_notice_with_its_usage_streamed_returns_its_answer_and_citations() {
    use mixdog_tools::web::AcpSearchBackend;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let reply = within("the search", search.search(notice_search("quotanoticequoted"), &CancellationToken::new())).await.expect("the search's answer");
    assert!(
        reply.answer.starts_with("[Result](https://example.com/result)") && reply.answer.ends_with("Your limit will reset in 2 days, 19 hours."),
        "{reply:?}"
    );
    assert!(reply.citations.iter().any(|source| source.url == "https://example.com/result"), "{reply:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// A search prompt the server cancels on its own, with no usage, while the quota notice is held: a cancellation.
#[tokio::test]
async fn a_search_cancelled_by_the_server_while_the_quota_notice_is_held_is_a_cancellation() {
    use mixdog_tools::web::AcpSearchBackend;
    use mixdog_tools::web::AcpSearchErrorKind;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let search = mixdog_acp::search::AgentWebSearch::new(world.agents.clone());
    let err = within("the search", search.search(notice_search("quotanoticecancelled"), &CancellationToken::new())).await.expect_err("the search is cancelled");
    assert_eq!(err.kind, AcpSearchErrorKind::Cancelled, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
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

/// An image prompt answered with a reply that quotes the quota notice at its end, its usage streamed as an update and
/// none in the prompt's answer: the reply is no quota stop, as chat and web search decide it.
#[tokio::test]
async fn an_image_reply_quoting_the_quota_notice_with_its_usage_streamed_is_no_quota_stop() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let image_gen = mixdog_acp::image::AgentImageGen::new(world.agents.clone());
    let request = mixdog_acp::image::AcpImageRequest {
        provider: "acp-antigravity".into(),
        prompt: "FAKE_IMG_QUOTA_QUOTED".into(),
        aspect_ratio: None,
        references: Vec::new(),
    };
    let err = within("the image", image_gen.generate(request, &CancellationToken::new())).await.expect_err("no image was made");
    assert_ne!(err.kind, mixdog_acp::image::AcpImageErrorKind::Capacity, "{err:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_none(), "no stop is recorded");
}

/// A refusal with no notice is retried once; a quota notice answering that retry is the turn's spent quota, not a
/// second refusal.
#[tokio::test]
async fn a_quota_notice_answering_the_refusal_recovery_prompt_fails_as_a_spent_quota() {
    use mixdog_core_session::session::RunOutcome;

    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "refusalthenquota", "gemini-4-neon", 1_700_000_000_000).await;
    let RunOutcome::Failed(err) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(err.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert!(err.message.starts_with("Usage Limit Reached"), "{}", err.message);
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

/// After a restart the agent keeps no stop, and a session's quota stop from before it stands for the account it was met
/// by: the route's eligibility is unknown, so the session waits for the reset it recorded, or with none recorded for
/// other evidence. Leaving that account makes the route eligible, which the hop takes over any recorded reset.
#[tokio::test]
async fn after_a_restart_leaving_the_account_makes_its_stopped_routes_eligible() {
    use mixdog_core_run::run_host::hop_host::RegisteredEligibility;
    use mixdog_core_run::run_host::hop_host::RouteEligibilitySource;
    use mixdog_core_run::run_host::route_fallback::RouteEligibility;

    let world = World::new(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let eligibility = RegisteredEligibility(Arc::new(AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() }));
    let provider = world.preset.provider.clone();
    for model in ["claude-opus-5-5", "default"] {
        assert_eq!(eligibility.eligibility(&provider, model, None).await, RouteEligibility::Unknown, "{model}: the stop stands for its account");
    }
    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    for model in ["claude-opus-5-5", "default"] {
        assert_eq!(eligibility.eligibility(&provider, model, None).await, RouteEligibility::Eligible, "{model}: the account it was met by is left");
    }
}

/// A quota stop the agent reported is of the account it was signed in with: signing out forgets it.
#[tokio::test]
async fn signing_the_agent_out_forgets_its_quota_stop() {
    use mixdog_core_session::session::RunOutcome;

    let prefix = "Usage Limit Reached\n\nYou have reached your current quota for this period.";
    let world = World::build(&[("FAKE_AGENT_USAGE_FAILS", "no quota read")], |preset, _| preset.quirks.quota_notice_prefix = Some(prefix.into()));
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "quotanoticesplit", "default", 1_700_000_000_000).await;
    assert!(matches!(&outcome, RunOutcome::Failed(err) if err.provider_error.as_ref().is_some_and(|d| d.kind == "quota_exhausted")), "{outcome:?}");
    assert!(world.agents.quota_stop(&world.preset.provider, "default").is_some(), "the stop is kept for the account");

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(
        world.agents.quota_stop(&world.preset.provider, "default").and_then(|stop| stop.info.reset_at),
        Some(0),
        "the stop is over for the next account: its routes read as eligible again"
    );
}

/// A quota reading that shows the model exhausted without a reset time keeps the reset the agent's notice states.
#[tokio::test]
async fn a_quota_reading_without_a_reset_keeps_the_reset_the_notice_states() {
    use mixdog_core_session::session::RunOutcome;

    let now_ms = 1_700_000_000_000_i64;
    let exhausted = "### Quota Limits\n- **Gemini Models**\n  - **Five Hour Limit Remaining:** 0% remaining";
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_USAGE_TEXT", exhausted)], |_, _| {});
    assert_eq!(world.checked().await["state"], "ready");
    let (outcome, _, _, _) = drive_quota_turn(&world, "quotanotice", "gemini-4-neon", now_ms).await;
    let RunOutcome::Failed(spent) = outcome else { panic!("expected Failed outcome, got {outcome:?}") };
    assert_eq!(world.logged("usage prompt"), 1, "the server's own reading was taken");
    let reset_at = (now_ms + (3 * 86_400 + 8 * 3_600) * 1_000) as u64;
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(reset_at));
    assert_eq!(world.agents.quota_stop(&world.preset.provider, "gemini-4-neon").and_then(|stop| stop.info.reset_at), Some(reset_at));
}

/// A chunk matching the official quota notice that is followed by more reply text is flushed and stays ordinary reply
/// text.
#[tokio::test]
async fn a_quota_notice_followed_by_more_text_stays_in_the_reply() {
    let world = World::official(&[]);
    assert_eq!(world.checked().await["state"], "ready");
    let surface = Surface::default();
    let end = world.ask(&surface, "quotanoticefirst", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.contains("Usage Limit Reached") && said.ends_with("Actually continuing."), "{said:?}");
    assert!(shown(&surface, "Usage Limit Reached"), "{:?}", surface.rows());
    assert_eq!(world.logged("usage"), 0);
}

/// A reply ending on a "⚠" warning whose prompt answer carries `"usage": null` stays a reply, matching the CLI
/// warning-sign rule that only a missing `usage` field turns a trailing warning line into a failure.
#[tokio::test]
async fn a_reply_ending_on_a_warning_sign_with_null_usage_stays_a_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnlastnull", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.starts_with("Done.") && said.contains("⚠ Warning: the tests were skipped."), "{said:?}");
    assert!(shown(&surface, "⚠ Warning: the tests were skipped."), "{:?}", surface.rows());
}

/// A failure is a spent quota only when the agent reported it for the prompt and the account's quota, read now, shows the
/// window of the model the agent is on exhausted: every other failure starts no CLI and stays as it is.
#[tokio::test]
async fn only_a_failure_the_agent_reported_is_checked_against_the_quota() {
    use mixdog_acp::agents::QuotaCheck;

    let full = r#"{"groups":[{"buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.0,"reset_time":"2030-01-01T05:00:00Z"}]}]}"#;
    let world = World::new(&[("FAKE_AGENT_USAGE", full)]);
    assert_eq!(world.checked().await["state"], "ready");
    let (now_ms, stop) = (1_700_000_000_000, CancellationToken::new());

    let spent = world
        .agents
        .failure(
            &world.preset,
            "limit".into(),
            None,
            json!({ "reason": "acpAgent" }),
            Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stop }),
        )
        .await;
    assert_eq!(spent.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(spent.data["providerFacts"]["quotaExhausted"]["resetAt"], json!(1_893_474_000_000_u64));
    assert_eq!(spent.data["reason"], "acpAgent");
    assert_eq!(world.logged("usage"), 1);

    // The default route is the model the agent is on.
    let default = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "default", current: Some("gemini-3-pro"), now_ms, stop: &stop }))
        .await;
    assert_eq!(default.provider_error.as_ref().map(|detail| detail.kind.as_str()), Some("quota_exhausted"));
    assert_eq!(default.data["providerFacts"]["quotaExhausted"]["model"], "default", "the stop names the route the session is on");
    let reads = world.logged("usage");
    let unknown =
        world.agents.failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "default", current: None, now_ms, stop: &stop })).await;
    assert!(unknown.provider_error.is_none(), "an agent not running is on no known model");
    assert_eq!(world.logged("usage"), reads, "and nothing is read for it");
    // Another model's window is not the route's.
    let other = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "claude-sonnet-4", current: None, now_ms, stop: &stop }))
        .await;
    assert!(other.provider_error.is_none());
    let reads = world.logged("usage");

    // A failure that was not the agent's answer starts no read.
    let plain = world.agents.failure(&world.preset, "the process ended".into(), None, json!({}), None).await;
    assert!(plain.provider_error.is_none());
    assert_eq!(world.logged("usage"), reads);

    // A stopped turn ends the read and leaves the failure as it is.
    let stopped = CancellationToken::new();
    stopped.cancel();
    let ended = world
        .agents
        .failure(&world.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stopped }))
        .await;
    assert!(ended.provider_error.is_none());

    // A read that fails leaves it as it is too.
    let failing = World::new(&[("FAKE_AGENT_USAGE_FAILS", "quota service unavailable")]);
    assert_eq!(failing.checked().await["state"], "ready");
    let unread = failing
        .agents
        .failure(&failing.preset, "limit".into(), None, json!({}), Some(QuotaCheck { model: "gemini-3-pro", current: None, now_ms, stop: &stop }))
        .await;
    assert!(unread.provider_error.is_none());
}

#[tokio::test]
async fn acp_timeout_failure_is_classified_as_transient_timeout() {
    let world = World::new(&[]);
    let timed_out = world.agents.failure(&world.preset, "The operation was aborted due to timeout".into(), None, json!({ "reason": "acpAgent" }), None).await;
    let detail = timed_out.provider_error.expect("timeout failure must carry provider_error");
    assert_eq!(detail.provider, world.preset.provider);
    assert_eq!(detail.kind, "transient");
    assert_eq!(timed_out.data["providerFacts"]["code"], json!("ETIMEDOUT"));

    let rate_limited = world.agents.failure(&world.preset, "HTTP 429 rate_limit_exceeded".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(rate_limited.provider_error.as_ref().map(|d| d.kind.as_str()), Some("rate_limited"));

    let expired = world.agents.failure(&world.preset, "HTTP 401 unauthorized: access token expired".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(expired.provider_error.as_ref().map(|d| d.kind.as_str()), Some("auth"));

    let network = world.agents.failure(&world.preset, "connect ECONNREFUSED 127.0.0.1:443".into(), None, json!({ "reason": "acpAgent" }), None).await;
    assert_eq!(network.provider_error.as_ref().map(|d| d.kind.as_str()), Some("transient"));
    assert_eq!(network.data["providerFacts"]["code"], json!("ECONNREFUSED"));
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

/// A chunk in the form of the agent's notice of a failure that the agent goes on after is the reply's, and shown.
#[tokio::test]
async fn a_warning_sign_followed_by_more_text_stays_in_the_reply() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "warnfirst", Turns::default()).await;
    let said = completed_text(&end);
    assert!(said.contains("⚠ Model produced invalid output.") && said.ends_with("four"), "{said:?}");
    assert!(shown(&surface, "⚠ Model produced invalid output."), "{:?}", surface.rows());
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

/// The quota of the signed-in account is the CLI's own report, asked only of a CLI found ready and never of one that
/// is off or signed out; a report the CLI fails is told in its words.
#[tokio::test]
async fn a_ready_clis_quota_report_is_read_and_one_that_is_off_or_signed_out_is_not_asked() {
    let world = World::new(&[]);
    assert!(!world.agents.reports_usage(&world.preset), "nothing was checked yet");
    assert_eq!(within("the report", world.agents.usage(&world.preset)).await, None);
    assert_eq!(world.checked().await["state"], "ready");
    assert!(world.agents.reports_usage(&world.preset));
    let report = within("the report", world.agents.usage(&world.preset)).await.expect("a ready CLI is asked").expect("the report");
    let buckets: Vec<(&str, f64)> = report["groups"][0]["buckets"]
        .as_array()
        .expect("buckets")
        .iter()
        .map(|b| (b["id"].as_str().unwrap(), b["remaining_fraction"].as_f64().unwrap()))
        .collect();
    assert_eq!(buckets, [("gemini-weekly", 0.75), ("gemini-5h", 0.5)]);
    assert_eq!(world.logged("usage"), 1);

    let signed_out = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    assert_eq!(signed_out.checked().await["state"], "signedOut");
    assert!(!signed_out.agents.reports_usage(&signed_out.preset));
    assert_eq!(within("the report", signed_out.agents.usage(&signed_out.preset)).await, None);
    assert_eq!(signed_out.logged("usage"), 0);

    let failing = World::new(&[("FAKE_AGENT_USAGE_FAILS", "quota service unavailable")]);
    assert_eq!(failing.checked().await["state"], "ready");
    assert_eq!(within("the report", failing.agents.usage(&failing.preset)).await, Some(Err("quota service unavailable".into())));
}
