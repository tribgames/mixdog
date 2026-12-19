//! The pressure state across a compaction.

use super::*;

#[test]
fn a_providers_reading_describes_only_the_prefix_it_was_taken_for_and_the_route_it_was_taken_on() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let books = Books { signer: &signer, native: &[], agent_mode: false, env: &NoVars, model_window: None };
    let sent = [AgentMessage::user("the request")];
    let mut session = header(json!({ "provider": "openai", "model": "m", "contextWindow": 500_000, "compactBoundaryTokens": 500_000 }));
    let call =
        json!({ "source": "provider_send", "deltaInput": 300_000, "deltaOutput": 1_000, "deltaCachedRead": 0, "deltaCacheWrite": 0, "deltaPrompt": 300_000 });
    usage_change(&session, &call, &sent, &[], Some(&books), false, 1.0, 2.0).unwrap().apply(&mut session);
    let grown = [sent[0].clone(), AgentMessage::assistant("answer", Vec::new()), AgentMessage::user("next")];
    let reading = send_pressure(&session, &grown, &[], &books);
    let growth = meter.messages(&grown[1..]);
    let tokens = reading.tokens.expect("the reading prices the grown transcript");
    assert!(tokens >= 300_000 + growth, "the reading plus what was added since: {tokens}");
    assert_eq!(reading.reading, Some(300_000));
    // Another first message is another transcript: the reading no longer describes it.
    let edited = [AgentMessage::user("a different request"), grown[1].clone(), grown[2].clone()];
    assert_eq!(send_pressure(&session, &edited, &[], &books).tokens, None);
    // Another model is another route.
    session.insert("model".into(), json!("other"));
    assert_eq!(send_pressure(&session, &grown, &[], &books).tokens, None);
}

#[test]
fn a_restored_checkpoint_anchors_the_reading_only_to_the_transcript_it_was_saved_with() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let messages = [AgentMessage::user("one"), AgentMessage::assistant("two", Vec::new()), AgentMessage::user("three")];
    let session = header(json!({ "provider": "openai", "model": "m", "lastContextTokens": 1_234 }));
    let checkpoint = signed_checkpoint(&signer, &messages, None);
    let restored = restore_turn_checkpoint_context_state(&session, &messages, &checkpoint, &signer, 9_000.0);
    assert!(restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["contextPressureBaselineTokens"], 80_000);
    assert_eq!(after["contextPressureBaselineMessageCount"], 3);
    assert_eq!(after["lastContextTokens"], 79_000, "the prompt the provider measured");
    assert_eq!(after["contextPressureBaselineSource"], "checkpoint_provider");
    assert_eq!(after["contextPressureBaselineUpdatedAt"], 5_000);

    // A transcript that is not the saved one leaves the retained reading marked unanchored.
    let changed = [messages[0].clone(), messages[1].clone(), AgentMessage::user("something else")];
    let restored = restore_turn_checkpoint_context_state(&session, &changed, &checkpoint, &signer, 9_000.0);
    assert!(!restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["contextPressureUnanchoredAfterRestart"], true);
    // Another model's checkpoint is not this session's.
    let other = header(json!({ "provider": "openai", "model": "another" }));
    assert!(!restore_turn_checkpoint_context_state(&other, &messages, &checkpoint, &signer, 9_000.0).anchored);
}

#[test]
fn a_checkpoint_taken_right_after_a_compaction_restores_no_measured_prompt_and_keeps_its_snapshot() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let messages = [AgentMessage::user("one"), AgentMessage::assistant("two", Vec::new()), AgentMessage::user("three")];
    let mut checkpoint = signed_checkpoint(&signer, &messages, Some("post_compact"));
    checkpoint["contextState"]["usageSnapshot"] = json!({ "version": 1, "usageMetricsTurnId": "4", "usageMetricsEpoch": 2 });
    let session = header(json!({ "provider": "openai", "model": "m" }));
    let restored = restore_turn_checkpoint_context_state(&session, &messages, &checkpoint, &signer, 9_000.0);
    assert!(restored.anchored);
    let mut after = session.clone();
    restored.patch.apply(&mut after);
    assert_eq!(after["lastContextTokens"], 0, "no provider measured this prompt");
    assert_eq!(after["contextPressureBaselineSource"], "checkpoint_post_compact");
    assert_eq!(after["contextUsageSnapshot"]["usedTokens"], 80_000);
    assert_eq!((after["usageMetricsTurnId"].as_str(), after["usageMetricsEpoch"].as_u64()), (Some("4"), Some(2)));
}

#[test]
fn the_exact_signature_sees_every_change_and_the_shape_signature_survives_the_disk_round_trip() {
    let owner = replay_owner();
    let meter = MessageMeter { media: &TextOnly, replay_owner: &owner };
    let signer = TranscriptSigner { meter: &meter, images: &NoImages, rows: &Rows };
    let plain = [AgentMessage::user("a b"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    let spaced = [AgentMessage::user("a   b\n"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    let stored = [AgentMessage::user("a b [Image omitted from stored history: shot.png]"), AgentMessage::tool_text("c1", "out", ToolKind::Normal)];
    assert_ne!(signer.exact(&plain), signer.exact(&spaced));
    assert_eq!(signer.shape(&plain), signer.shape(&spaced), "whitespace does not survive the round trip");
    assert_ne!(signer.exact(&plain), signer.exact(&stored));
    let other_id = [AgentMessage::user("a b"), AgentMessage::tool_text("c2", "out", ToolKind::Normal)];
    assert_ne!(signer.shape(&plain), signer.shape(&other_id), "the call a result answers is part of it");
    assert_ne!(signer.exact(&plain[..1]), signer.exact(&plain), "a prefix is not the whole");
}
