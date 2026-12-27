//! The agent's context window, pre-turn compaction and attachments.

use super::*;

/// What the agent says its context holds is the turn's reading, and the window it names is the session's, in every
/// field the session keeps a window in. A turn in which the agent reports nothing keeps the report it made last.
#[tokio::test]
async fn the_agents_report_of_its_context_is_the_turns_reading_and_the_sessions_window() {
    let world = World::new(&[]);
    let surface = Surface::default();
    within("the turn", world.prompt(&thread(), &surface, "stream", None, CancellationToken::new())).await;
    let events = surface.events();
    let windows: Vec<&HeaderChange> = events
        .iter()
        .filter_map(|event| match event {
            Event::Header(change) if change.set.contains_key("contextWindow") => Some(change),
            _ => None,
        })
        .collect();
    assert_eq!(windows.len(), 1, "{events:?}");
    for key in ["contextWindow", "rawContextWindow", "compactBoundaryTokens"] {
        assert_eq!(windows[0].set.get(key), Some(&json!(1000)), "{key}");
    }
    let reported = Some(mixdog_acp::session::ContextUse { used: 100, size: 1000 });
    let usage = |surface: &Surface| {
        surface.events().into_iter().find_map(|event| match event {
            Event::Usage(usage) => Some(usage),
            _ => None,
        })
    };
    assert_eq!(usage(&surface).expect("the turn's usage").context, reported);

    // The reading follows the report while the turn runs: it was told before the prompt's answer closed the turn, and
    // carries no tokens of the turn.
    let kinds: Vec<&str> = events
        .iter()
        .filter_map(|event| match event {
            Event::Context(usage) => {
                assert_eq!((usage.context, usage.input_tokens, usage.output_tokens), (reported, 0, 0));
                Some("context")
            }
            Event::Usage(_) => Some("usage"),
            _ => None,
        })
        .collect();
    assert_eq!(kinds, ["context", "usage"], "{events:?}");

    let next = Surface::default();
    within("the next turn", world.prompt(&thread(), &next, "whoami", None, CancellationToken::new())).await;
    assert_eq!(usage(&next).and_then(|u| u.context), None);
    assert!(!next.events().iter().any(|event| matches!(event, Event::Header(_))), "{:?}", next.events());
}

#[tokio::test]
async fn a_large_agent_window_keeps_its_maximum_but_compacts_at_the_selected_window() {
    for (selected_window, effective) in [(None, 500_000), (Some(700_000), 700_000), (Some(1_048_576), 1_048_576)] {
        let world = World::new(&[]);
        let surface = Surface::default();
        let end = world.ask(&surface, "cliff 510000 1048576", Turns { selected_window, ..Turns::default() }).await;
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        let header = surface
            .events()
            .into_iter()
            .find_map(|event| match event {
                Event::Header(change) if change.set.contains_key("rawContextWindow") => Some(change.set),
                _ => None,
            })
            .expect("a report");
        assert_eq!(header["contextWindow"], effective);
        assert_eq!(header["compactBoundaryTokens"], effective);
        assert_eq!(header["rawContextWindow"], 1_048_576);
        assert_eq!(header["acpContextWindow"], 1_048_576);
        let row = world.agents.model_row(&world.preset, "default");
        assert_eq!((&row["contextWindow"], &row["maxContextWindow"]), (&json!(500_000), &json!(1_048_576)));
        let turns = Turns {
            summary: Some(Ok("WINDOW_SUMMARY")),
            auto_compact: true,
            last_context_tokens: Some(510_000),
            context_window: Some(1_048_576),
            selected_window,
            ..Turns::default()
        };
        let end = world
            .serve_with(
                &Surface::default(),
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns,
            )
            .await;
        assert_eq!(completed_text(&end).contains("WINDOW_SUMMARY"), selected_window.is_none());
    }
}

/// A context that reached the session's trigger is compacted where a provider's is, before the prompt is sent: the
/// conversation is summarized, the agent's session is left behind and the turn opens a new one on the summary. Below
/// the trigger the agent's session goes on, and so it does when the summary cannot be made. The pass shows as a
/// provider's: the spinner's `compacting` while it runs, then `requesting`; the divider of the stored summary and no
/// notice of the agent's own; the loop's marker of the pass, done or failed.
#[tokio::test]
async fn a_context_at_the_sessions_trigger_is_compacted_before_the_prompt_and_the_agent_starts_anew_on_the_summary() {
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    /// A turn of a conversation that holds the agent's session `sess-9`.
    async fn serve(world: &World, surface: &Surface, turns: Turns) -> TurnEnd {
        let input = json!({ "role": "user", "content": "whoami" });
        within("the turn", world.serve_with(surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), turns)).await
    }
    /// The stages the spinner was told of and the compaction markers, in order.
    fn shown(surface: &Surface) -> Vec<String> {
        surface
            .events()
            .into_iter()
            .filter_map(|event| match event {
                Event::Stage(stage) => Some(stage),
                Event::Compact(status) => Some(format!("{status:?}")),
                _ => None,
            })
            .collect()
    }

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Ok("## User\nearlier talk")), due, ..Turns::default() }).await;
    let said = completed_text(&end);
    assert!(said.starts_with("session=sess-1 resumed=false"), "{said}");
    let lead = said.split_once(" lead=").expect("the lead").1;
    assert!(lead.starts_with(mixdog_agent::compact::fresh::SUMMARY_PREFIX) && lead.contains("## User\nearlier talk"), "{said}");
    assert!(surface.notices().is_empty(), "{:?}", surface.notices());
    assert_eq!(shown(&surface), ["compacting", "requesting", "Compacted"]);
    assert_eq!(world.logged("session/resume"), 0, "the session that held the context is not reopened");
    let recorded = surface.events().into_iter().find_map(|event| match event {
        Event::Header(change) => change.set.get(mixdog_acp::runs::SESSION_KEY).cloned(),
        _ => None,
    });
    assert_eq!(recorded.expect("the new session's record")["sessionId"], "sess-1");

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true") && completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(surface.notices().is_empty());
    assert!(shown(&surface).is_empty(), "no pass below the trigger");

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = serve(&world, &surface, Turns { summary: Some(Err("the summary route answered nothing")), due, ..Turns::default() }).await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true") && completed_text(&end).contains(" lead= images="), "{end:?}");
    assert!(
        surface
            .coded_notices()
            .iter()
            .any(|(_, payload)| payload.code == "acp-pre-turn-summary-failed" && payload.detail.as_deref() == Some("the summary route answered nothing")),
        "expected coded pre-turn summary failure notice, got {:?}",
        surface.coded_notices()
    );
    assert_eq!(shown(&surface), ["compacting", "requesting", "Failed"]);

    // The summary a new session of the agent's is handed is made by the same compaction, and shows as one while it is made.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    assert!(completed_text(&end).contains("## User\nearlier talk"), "{end:?}");
    assert_eq!(shown(&surface), ["compacting", "requesting"]);
}

/// A turn stopped after its compaction, before the prompt that carries the summary reached the agent, leaves the
/// conversation naming no session of the agent's: the new session never had the summary, so the next turn does not
/// resume it but hands the summary over again.
#[tokio::test]
async fn a_session_the_summary_never_reached_is_not_recorded_with_the_conversation() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let stop = CancellationToken::new();
    let input = json!({ "role": "user", "content": [
        { "type": "text", "attachmentRef": "stop", "filename": "stop.txt" },
        { "type": "text", "text": "whoami" },
    ] });
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), due, stops_sending: Some(stop.clone()), ..Turns::default() };
    let end = within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", stop, turns)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(world.logged("session/prompt"), 0, "the prompt was never sent");
    let recorded = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.set.contains_key(mixdog_acp::runs::SESSION_KEY)));
    assert!(!recorded, "{:?}", surface.events());

    // The compaction stopped naming the agent's earlier session, and no other was named since.
    let surface = Surface::default();
    let end = world.ask(&surface, "whoami", Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() }).await;
    let said = completed_text(&end);
    assert!(said.contains(" resumed=false") && said.contains("## User\nearlier talk"), "{said}");
}

/// A turn stopped while its compaction is made ends the agent's process with it: the session the compaction was
/// leaving behind is not kept idle until the next turn.
#[tokio::test]
async fn a_turn_stopped_during_its_compaction_ends_the_agents_process() {
    let world = World::new(&[]);
    let input = || json!({ "role": "user", "content": "whoami" });
    let end = within(
        "the turn",
        world.serve_with(&Surface::default(), input(), Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default()),
    )
    .await;
    assert!(completed_text(&end).starts_with("session=sess-9 resumed=true"), "{end:?}");
    assert!(world.agents.running(&thread()).is_some());

    let stop = CancellationToken::new();
    let turns = Turns { due: Some(mixdog_acp::runs::Due { used: 900, trigger: 800 }), stops_summary: Some(stop.clone()), ..Turns::default() };
    let end = within("the turn", world.serve_with(&Surface::default(), input(), Some(held("sess-9")), Some("RULES"), "default", stop, turns)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(world.agents.running(&thread()).is_none(), "the agent's process ended with the stop");
    world.all_exited().await;
}

/// An attached file reaches the agent: a text file as its text (an embedded resource where the agent takes one, else a
/// text block under its name), any other file as a link to where the session keeps it, which the agent reads with a
/// tool of its own. A file that can be neither read nor linked is said to the user.
#[tokio::test]
async fn an_attached_file_reaches_the_agent_as_its_text_or_a_link_to_where_it_is_stored() {
    let input = || {
        json!({ "role": "user", "content": [
            { "type": "text", "attachmentRef": "note", "filename": "note.md" },
            { "type": "file", "mimeType": "application/pdf", "attachmentRef": "paper", "filename": "paper.pdf" },
            { "type": "file", "mimeType": "application/pdf", "attachmentRef": "gone", "filename": "lost.pdf" },
            { "type": "file", "mimeType": "text/plain", "attachmentRef": "gone", "filename": "old notes.txt" },
            { "type": "text", "text": "files" },
        ] })
    };
    // Each file left out is named.
    let told = ["Not sent to Antigravity (not readable where the session keeps its attachments): \"lost.pdf\", \"old notes.txt\"."];
    let link = json!({ "type": "resource_link", "uri": "file:///C:/data%20dir/blobs/paper", "name": "paper.pdf", "mimeType": "application/pdf" });
    let sent = |end: &TurnEnd| {
        let (files, lead) = completed_text(end).strip_prefix("files=").expect("the files").rsplit_once(" lead=").expect("the lead");
        (serde_json::from_str::<Value>(files).expect("the blocks"), lead.to_owned())
    };

    let world = World::new(&[("FAKE_AGENT_EMBEDDED", "1")]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    let note = json!({ "type": "resource", "resource": { "uri": "file:///C:/data%20dir/blobs/note", "mimeType": "text/plain", "text": "# Notes\nplover" } });
    assert_eq!(sent(&end), (json!([note, link]), String::new()));
    assert_eq!(surface.notices(), told);

    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.serve(&surface, input(), None, "default", CancellationToken::new())).await;
    assert_eq!(sent(&end), (json!([link]), "[Attached file: note.md]\n# Notes\nplover".to_owned()));
    assert_eq!(surface.notices(), told);
}
