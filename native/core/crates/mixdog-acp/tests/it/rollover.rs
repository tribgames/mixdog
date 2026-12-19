//! Rollover hand-over prompts, the compaction guard and call ids across segments.

use super::*;

const RETAINED_OFFLOAD_ASSERTION: &str =
    "assert!(out.starts_with(\"[tool output offloaded: grep → /art/x.txt (59 KB, 2 lines)]\\n\\n\"));\npub fn answer() -> i32 { 42 }  ";

/// Realistic structured compacted handoff matching `History::handoff_of` over
/// `fresh_context_compact_messages`: `SUMMARY_PREFIX`, summary body, execution-archive recovery
/// reminder, path-pointing archive stubs, retained user request, and a retained `read` tool outcome
/// containing a literal offload header (as in `mixdog-agent/src/offload.rs:296`) and trailing whitespace.
fn realistic_compacted_handoff() -> mixdog_agent::compact::fresh::Handoff {
    use mixdog_agent::compact::fresh::Handoff;
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::message::AgentMessage;
    use mixdog_agent::message::CompactStub;
    use mixdog_agent::message::Source;
    use mixdog_agent::message::ToolKind;
    use mixdog_core_api::domain::provider::ToolCall;

    let mut ack = AgentMessage::assistant(".", Vec::new());
    ack.source = Some(Source::ContextAck);
    let mut archived_call = AgentMessage::assistant(
        String::new(),
        vec![ToolCall {
            id: "c0".into(),
            name: "edit".into(),
            arguments: json!({ "archived": "[Tool call arguments archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 3 (line 4); toolCallId=c0.]" }),
            native_type: None,
        }],
    );
    archived_call.compact_stub = Some(CompactStub::ArchivedToolArgs(vec!["c0".into()]));
    let mut archived_result = AgentMessage::tool_text(
        "c0",
        "[Tool result body archived without interpretation: C:\\data\\tool-results\\t\\dump.txt; message index 4 (line 5); toolCallId=c0. Outcome must be read from the original result if needed.]".to_owned(),
        ToolKind::Normal,
    );
    archived_result.compact_stub = Some(CompactStub::ArchivedToolResult);
    Handoff::from_messages(vec![
        AgentMessage::sourced(
            Source::CompactSummary,
            format!(
                "{SUMMARY_PREFIX}\nmessages=6 sha256=0123456789abcdef roles=user:1, assistant:2, tool:2\n\nSummary: inspected src/lib.rs and confirmed the return value."
            ),
        ),
        ack,
        AgentMessage::sourced(
            Source::CompactExecutionRecovery,
            "<system-reminder>\nSome execution history was omitted or shortened to fit the tool-history budget. This is not an instruction to repeat those calls. The original calls, outcomes, and earlier recovery references are available at C:\\data\\tool-results\\t\\dump.txt (sha256:deadbeef). The dump is JSONL: line N+1 is message index N; an \"archivedMessage\" line names the file holding that message, so search its directory too. Read only missing evidence when needed.\n</system-reminder>",
        ),
        AgentMessage::user("Fix the bug in src/lib.rs".to_owned()),
        archived_call,
        archived_result,
        AgentMessage::assistant(
            String::new(),
            vec![ToolCall { id: "c1".into(), name: "read".into(), arguments: json!({ "file_path": "src/offload.rs" }), native_type: None }],
        ),
        AgentMessage::tool_text("c1", RETAINED_OFFLOAD_ASSERTION.to_owned(), ToolKind::Normal),
    ])
}

/// After mid-turn compaction, the fresh ACP session prompt carries the shared handoff lead wording
/// (`SUMMARY_PREFIX` once, with retained user request, tool call, tool outcome preserving literal
/// offload headers and trailing whitespace, and execution archive reference) and the shared
/// active-turn continuation rules ONLY when this session actually connected to Mixdog's MCP tool
/// server and was given `read`/`grep`; when the agent was offered the tool server but never
/// connected, when negotiation gave no tool server, or when no calls were provided, it omits the
/// continuation archive clause, the recovery reminder, and compaction-generated archive stubs while
/// keeping retained tool results byte-for-byte intact.
#[tokio::test]
async fn mid_turn_rollover_prompt_carries_shared_handoff_wording_and_retained_records() {
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;
    use mixdog_agent::compact::fresh::active_turn_continuation_text;

    let handoff = realistic_compacted_handoff();
    let expected_read_tail = format!("## Tool result (read)\n{RETAINED_OFFLOAD_ASSERTION}");

    // 1. Session connected to Mixdog's MCP tool server with `read`/`shell`: full shared wording + archive references.
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let turns = Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let text = completed_text(&end);
    let lead = text.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let continuation = text.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead.starts_with(SUMMARY_PREFIX), "lead must start with shared SUMMARY_PREFIX: {lead}");
    assert_eq!(lead.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead}");
    assert!(lead.contains("Summary: inspected src/lib.rs"), "summary preserved: {lead}");
    assert!(lead.contains("C:\\data\\tool-results\\t\\dump.txt"), "execution archive path preserved: {lead}");
    assert!(lead.contains("Some execution history was omitted"), "recovery reminder preserved: {lead}");
    assert!(lead.contains("## User\nFix the bug in src/lib.rs"), "retained user request preserved: {lead}");
    assert!(lead.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead}");
    assert!(lead.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead:?}");
    assert_eq!(continuation, active_turn_continuation_text(true), "continuation must match shared ordinary active-turn rules");

    // 2. Agent was offered Mixdog's MCP tool server with `read`, but NEVER connected (`FAKE_AGENT_NO_MCP`):
    //    archive is unreachable for this session, so omit the clause, the recovery reminder, and archive stubs,
    //    while keeping the retained tool result (including its literal offload header) byte-for-byte unchanged.
    let (unconnected_world, unconnected_tools) = handing_in(World::official(&[("FAKE_AGENT_NO_MCP", "1")]));
    let surface_unconnected = Surface::default();
    surface_unconnected.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_unconnected =
        Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(unconnected_tools.calls(&surface_unconnected)), auto_compact: true, ..Turns::default() };
    let end_unconnected = unconnected_world.ask(&surface_unconnected, "pendingpermcompact pending 260687 1048576", turns_unconnected).await;
    let text_unconnected = completed_text(&end_unconnected);
    let lead_unconnected = text_unconnected.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_unconnected = text_unconnected.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_unconnected.starts_with(SUMMARY_PREFIX), "{lead_unconnected}");
    assert_eq!(lead_unconnected.matches(SUMMARY_PREFIX).count(), 1, "{lead_unconnected}");
    assert!(lead_unconnected.ends_with(&expected_read_tail), "retained read with literal offload header must survive verbatim: {lead_unconnected:?}");
    assert!(!lead_unconnected.contains("Some execution history was omitted"), "recovery reminder omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("dump.txt"), "archive dump path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("Outcome must be read from"), "read-inviting stub omitted when agent never connected: {lead_unconnected}");
    assert!(
        lead_unconnected.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_unconnected}"
    );
    assert_eq!(cont_unconnected, active_turn_continuation_text(false), "continuation must omit archive clause when agent never connected");
    assert!(!cont_unconnected.contains("execution archive"), "{cont_unconnected}");

    // 3. Host `calls` has `read`, but ACP negotiation gives the session NO tool server (stdio-only agent without bridge):
    //    archive is unreachable for this session, so omit the clause, the recovery reminder, and all path-pointing stubs.
    let mut no_server_world = World::official(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    no_server_world.without_mcp_bridge();
    let (no_server_world, no_server_tools) = handing_in(no_server_world);
    let surface_no_server = Surface::default();
    surface_no_server.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_no_server =
        Turns { mid_turn_handoff: Some(handoff.clone()), calls: Some(no_server_tools.calls(&surface_no_server)), auto_compact: true, ..Turns::default() };
    let end_no_server = no_server_world.ask(&surface_no_server, "pendingpermcompact pending 260687 1048576", turns_no_server).await;
    let text_no_server = completed_text(&end_no_server);
    let lead_no_server = text_no_server.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_no_server = text_no_server.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_no_server.starts_with(SUMMARY_PREFIX), "{lead_no_server}");
    assert_eq!(lead_no_server.matches(SUMMARY_PREFIX).count(), 1, "{lead_no_server}");
    assert!(lead_no_server.contains("Summary: inspected src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.contains("## User\nFix the bug in src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "{lead_no_server}");
    assert!(
        lead_no_server.ends_with(&expected_read_tail),
        "retained read with literal offload header and trailing whitespace preserved verbatim: {lead_no_server:?}"
    );
    assert!(!lead_no_server.contains("Some execution history was omitted"), "recovery reminder omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("tool-results"), "archive path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("dump.txt"), "dump path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("Outcome must be read from"), "read-inviting stub omitted when session has no tool server: {lead_no_server}");
    assert!(
        lead_no_server.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_no_server}"
    );
    assert_eq!(cont_no_server, active_turn_continuation_text(false), "continuation must omit archive clause when session negotiated no tool server");
    assert!(!cont_no_server.contains("execution archive"), "{cont_no_server}");

    // 4. Without Mixdog `read`/`grep` tools handed (`calls: None`): also omit archive clause, reminder, and stubs.
    let world_no_tools = World::official(&[]);
    let surface_no_tools = Surface::default();
    surface_no_tools.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
    let turns_no_tools = Turns { mid_turn_handoff: Some(handoff), auto_compact: true, ..Turns::default() };
    let end_no_tools = world_no_tools.ask(&surface_no_tools, "pendingpermcompact pending 260687 1048576", turns_no_tools).await;
    let text_no_tools = completed_text(&end_no_tools);
    let lead_no_tools = text_no_tools.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    let cont_no_tools = text_no_tools.split_once(" continuation=").expect("continuation").1.rsplit_once(" files=").expect("files").0;

    assert!(lead_no_tools.starts_with(SUMMARY_PREFIX), "{lead_no_tools}");
    assert!(lead_no_tools.ends_with(&expected_read_tail), "{lead_no_tools:?}");
    assert!(!lead_no_tools.contains("Some execution history was omitted"), "{lead_no_tools}");
    assert!(!lead_no_tools.contains("dump.txt"), "{lead_no_tools}");
    assert_eq!(cont_no_tools, active_turn_continuation_text(false), "continuation must omit archive clause when no read/grep tools are handed");
    assert!(!cont_no_tools.contains("execution archive"), "{cont_no_tools}");
}

/// Between turns (both pre-turn automatic compaction and fresh-session hand-over), the fresh ACP
/// session prompt carries the shared handoff lead (`SUMMARY_PREFIX` once, with retained requests and
/// execution records verbatim) ahead of the new request, without an active-turn continuation reminder:
/// archive reminder and path-pointing stubs are kept ONLY when this session connected to Mixdog's
/// MCP tool server with `read`/`grep`, and omitted when the agent never connected or received no tool server.
#[tokio::test]
async fn between_turn_fresh_session_prompt_carries_shared_handoff_wording_and_retained_records() {
    use mixdog_agent::compact::fresh::SUMMARY_PREFIX;

    let handoff = realistic_compacted_handoff();
    let expected_read_tail = format!("## Tool result (read)\n{RETAINED_OFFLOAD_ASSERTION}");

    // 1. Pre-turn automatic compaction rollover WITH connected MCP tools: archive references preserved.
    let (world, tools) = handing_in(World::new(&[]));
    let surface = Surface::default();
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });
    let input = json!({ "role": "user", "content": "whoami" });
    let end = within(
        "pre-turn compaction with tools",
        world.serve_with(
            &surface,
            input,
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { handoff: Some(handoff.clone()), calls: Some(tools.calls(&surface)), due, ..Turns::default() },
        ),
    )
    .await;
    let said = completed_text(&end);
    let lead = said.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead.starts_with(SUMMARY_PREFIX), "pre-turn lead must start with shared SUMMARY_PREFIX: {lead}");
    assert_eq!(lead.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead}");
    assert!(lead.contains("C:\\data\\tool-results\\t\\dump.txt"), "archive path preserved when session connected with read tool: {lead}");
    assert!(lead.contains("Some execution history was omitted"), "recovery reminder preserved when session connected with read tool: {lead}");
    assert!(lead.contains("## User\nFix the bug in src/lib.rs"), "retained request preserved: {lead}");
    assert!(lead.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead}");
    assert!(lead.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead:?}");
    assert!(!lead.contains("<active-turn-continuation>"), "between-turn prompt must not emit active-turn continuation: {lead}");

    // 2. Fresh-session hand-over between turns WITH connected MCP tools: archive references preserved.
    let (world_handover, tools_handover) = handing_in(World::new(&[]));
    let surface_handover = Surface::default();
    let end_handover = world_handover
        .ask(&surface_handover, "whoami", Turns { handoff: Some(handoff.clone()), calls: Some(tools_handover.calls(&surface_handover)), ..Turns::default() })
        .await;
    let said_handover = completed_text(&end_handover);
    let lead_handover = said_handover.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_handover.starts_with(SUMMARY_PREFIX), "handover lead must start with shared SUMMARY_PREFIX: {lead_handover}");
    assert_eq!(lead_handover.matches(SUMMARY_PREFIX).count(), 1, "SUMMARY_PREFIX must appear once: {lead_handover}");
    assert!(lead_handover.contains("C:\\data\\tool-results\\t\\dump.txt"), "archive path preserved: {lead_handover}");
    assert!(lead_handover.contains("## User\nFix the bug in src/lib.rs"), "retained request preserved: {lead_handover}");
    assert!(lead_handover.contains("[tool call] read({\"file_path\":\"src/offload.rs\"})"), "retained tool call preserved: {lead_handover}");
    assert!(lead_handover.ends_with(&expected_read_tail), "retained tool outcome preserved verbatim: {lead_handover:?}");
    assert!(!lead_handover.contains("<active-turn-continuation>"), "between-turn handover must not emit active-turn continuation: {lead_handover}");

    // 3. Between-turn handover when agent was offered Mixdog's MCP tool server with `read` but NEVER connected (`FAKE_AGENT_NO_MCP`):
    //    recovery reminder and path-pointing stubs must be omitted, while retained tool results survive verbatim.
    let (unconnected_world, unconnected_tools) = handing_in(World::new(&[("FAKE_AGENT_NO_MCP", "1")]));
    let surface_unconnected = Surface::default();
    let end_unconnected = unconnected_world
        .ask(
            &surface_unconnected,
            "whoami",
            Turns { handoff: Some(handoff.clone()), calls: Some(unconnected_tools.calls(&surface_unconnected)), ..Turns::default() },
        )
        .await;
    let said_unconnected = completed_text(&end_unconnected);
    let lead_unconnected = said_unconnected.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_unconnected.starts_with(SUMMARY_PREFIX), "{lead_unconnected}");
    assert_eq!(lead_unconnected.matches(SUMMARY_PREFIX).count(), 1, "{lead_unconnected}");
    assert!(lead_unconnected.contains("## User\nFix the bug in src/lib.rs"), "{lead_unconnected}");
    assert!(lead_unconnected.ends_with(&expected_read_tail), "retained read with literal offload header must survive verbatim: {lead_unconnected:?}");
    assert!(!lead_unconnected.contains("Some execution history was omitted"), "recovery reminder omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("tool-results"), "archive path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("dump.txt"), "dump path omitted when agent never connected: {lead_unconnected}");
    assert!(!lead_unconnected.contains("Outcome must be read from"), "read-inviting stub omitted when agent never connected: {lead_unconnected}");
    assert!(
        lead_unconnected.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_unconnected}"
    );
    assert!(!lead_unconnected.contains("<active-turn-continuation>"), "{lead_unconnected}");

    // 4. Between-turn handover when ACP negotiation gives the session NO tool server (even with host `calls` having `read`):
    //    recovery reminder and path-pointing stubs must be omitted.
    let mut no_server_world = World::new(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    no_server_world.without_mcp_bridge();
    let (no_server_world, no_server_tools) = handing_in(no_server_world);
    let surface_no_server = Surface::default();
    let end_no_server = no_server_world
        .ask(&surface_no_server, "whoami", Turns { handoff: Some(handoff), calls: Some(no_server_tools.calls(&surface_no_server)), ..Turns::default() })
        .await;
    let said_no_server = completed_text(&end_no_server);
    let lead_no_server = said_no_server.split_once(" lead=").expect("lead").1.split_once(" images=").expect("images").0;
    assert!(lead_no_server.starts_with(SUMMARY_PREFIX), "{lead_no_server}");
    assert_eq!(lead_no_server.matches(SUMMARY_PREFIX).count(), 1, "{lead_no_server}");
    assert!(lead_no_server.contains("## User\nFix the bug in src/lib.rs"), "{lead_no_server}");
    assert!(lead_no_server.ends_with(&expected_read_tail), "{lead_no_server:?}");
    assert!(!lead_no_server.contains("Some execution history was omitted"), "recovery reminder omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("tool-results"), "archive path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("dump.txt"), "dump path omitted when session has no tool server: {lead_no_server}");
    assert!(!lead_no_server.contains("Outcome must be read from"), "read-inviting stub omitted: {lead_no_server}");
    assert!(
        lead_no_server.contains("[Tool result body omitted to fit context budget. This call already ran; run it again only if its exact content is needed.]"),
        "{lead_no_server}"
    );
    assert!(!lead_no_server.contains("<active-turn-continuation>"), "{lead_no_server}");
}

struct TempArtifacts {
    dir: tempfile::TempDir,
    next: AtomicUsize,
}

impl TempArtifacts {
    fn new() -> Arc<Self> {
        Arc::new(Self { dir: tempfile::tempdir().expect("artifact tempdir"), next: AtomicUsize::new(1) })
    }
}

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for TempArtifacts {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let n = self.next.fetch_add(1, Ordering::SeqCst);
        let path = self.dir.path().join(format!("artifact-{n}.txt"));
        #[allow(clippy::disallowed_methods, reason = "test artifact store writes to its own tempdir")]
        std::fs::write(&path, content).ok()?;
        let path_str = path.to_string_lossy().into_owned();
        Some(mixdog_agent::offload::Artifact {
            display_path: path_str.clone(),
            path: path_str,
            lines: content.lines().count().max(1),
            sha256: format!("sha-{n}"),
        })
    }

    async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        let n = self.next.load(Ordering::SeqCst);
        let path_str = self.dir.path().join(format!("preview-{n}.txt")).to_string_lossy().into_owned();
        Some(mixdog_agent::offload::Artifact {
            display_path: path_str.clone(),
            path: path_str,
            lines: content.lines().count().max(1),
            sha256: format!("sha-{n}"),
        })
    }
}

/// Regression: when the external ACP agent self-compacts during an armed rollover (reporting the next round's tool call
/// first and the post-compaction low usage second, as in the live Antigravity trace), Mixdog does not cancel the tool
/// call on stale information and does not perform a second compaction or session rollover.
#[tokio::test]
async fn self_compaction_during_armed_rollover_does_not_cancel_or_recompact() {
    // 1. Live trace order: armed while quiet -> round-2 tool call starts first -> low usage arrives while tool runs.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let release = async {
            surface.until_context(29_890).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "selfcompactarmed 264000 29890 1048576 inflight", turns), release);

        let text = completed_text(&end);
        assert!(text.contains("session=sess-1") && text.contains("self-compacted-inflight"), "expected same-session completion: {text}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "external self-compaction is authoritative; Mixdog must not compact");
        assert_eq!(world.logged("session/cancel"), 0, "armed rollover must not cancel tool call on stale usage: {:?}", world.log());
        assert_eq!(world.logged("start acp"), 1, "must stay on the original ACP session: {:?}", world.log());
        let log = world.log();
        assert!(log.iter().any(|line| line == "round2-ok"), "round-2 tool must run without refusal: {log:?}");
        assert!(!log.iter().any(|line| line == "round2-refused"), "round-2 tool must never be refused: {log:?}");
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), SLOW.to_owned(), "read".to_owned()]);
    }

    // 2. Fast-tool variant: round-2 tool finishes before the low usage_update arrives, then round-3 runs.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };

        let end = world.ask(&surface, "selfcompactarmed 264000 29890 1048576 fast", turns).await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1") && text.contains("self-compacted-fast"), "expected same-session completion: {text}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "external self-compaction must suppress Mixdog compaction");
        assert_eq!(world.logged("session/cancel"), 0, "fast observed tool must not be cancelled on stale usage: {:?}", world.log());
        assert_eq!(world.logged("start acp"), 1, "must stay on the original ACP session: {:?}", world.log());
        let log = world.log();
        assert!(log.iter().any(|line| line == "round2-ok") && log.iter().any(|line| line == "round3-ok"), "{log:?}");
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), "read".to_owned(), "read".to_owned()]);
    }
}

/// Regression: if a below-trigger `usage_update` arrives after Mixdog sent `session/cancel` (`Cancelling`) but before
/// Mixdog's rollover actually begins, Mixdog withdraws the rollover and continues in the same already-compacted session
/// with any withheld tool result.
#[tokio::test]
async fn below_trigger_usage_during_cancel_withdraws_rollover_and_continues_in_same_session() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("SHOULD_NOT_ROLL_OVER")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let release = async {
        surface.until_context(264_000).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "withdrawcancel 264000 28000 1048576", turns), release);

    let text = completed_text(&end);
    assert!(text.contains("session=sess-1"), "withdrawn rollover must continue in the same session: {text}");
    assert!(text.contains("withheld-slow"), "withheld tool result must be carried into same-session continuation: {text}");
    assert!(text.contains("already below the compaction trigger"), "continuation note must reflect withdrawn rollover: {text}");
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "withdrawn rollover must not run Mixdog compaction");
    assert_eq!(world.logged("start acp"), 1, "withdrawn rollover must not open a fresh session: {:?}", world.log());
    assert!(!surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Compacted))), "no Compacted event emitted");
}

/// An agent that reaches the 100% trigger and never self-compacts still rolls over once via Mixdog without cancelling
/// the first observed tool call on stale information.
#[tokio::test]
async fn non_self_compacting_agent_rolls_over_once_at_trigger() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("NON_SELF_COMPACT_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let release = async {
        surface.until_context(265_000).await;
        tools.release.add_permits(1);
    };
    let (end, ()) = tokio::join!(world.ask(&surface, "nonselfcompact 260000 1048576", turns), release);

    let text = completed_text(&end);
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "non-self-compacting agent must roll over once at trigger");
    assert_eq!(world.logged("start acp"), 2, "rollover opens one fresh session: {:?}", world.log());
    assert!(text.contains("resumed=false") && text.contains("NON_SELF_COMPACT_SUMMARY"), "fresh session continues from summary: {text}");
    let log = world.log();
    assert!(log.iter().any(|line| line == "round2-started"), "observed round-2 tool must start without stale cancel: {log:?}");
    assert!(log.iter().any(|line| line == "round2-withheld-on-trigger"), "confirmed over-trigger round-2 must roll over at quiet point: {log:?}");
    let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
    assert_eq!(ran_tools, vec!["read".to_owned(), SLOW.to_owned(), "read".to_owned()]);
}

/// ACP runtime tool delivery follows native `mixdog-agent`'s offload budget policy (per-tool thresholds and the
/// 200,000-char aggregate batch ceiling for non-excluded tools) rather than compaction's `tool_history_budget`:
/// 1. Three parallel ~14 KB calls on a 256k window all stay inline without `in_flight` splitting offload.
/// 2. Five parallel ~44 KB non-excluded (`slow`) calls (~220k chars > `MESSAGE_MAX = 200_000`) offload cleanly to
///    `ArtifactStore` so their full content remains reachable on disk.
/// 3. A single >50,000-char non-excluded (`slow`) result on a preset without a transport byte cap offloads cleanly.
#[tokio::test]
async fn parallel_tool_batch_follows_native_offload_budget_and_keeps_normal_parallel_calls_inline() {
    // 1. Three parallel ~14 KB calls on a 256k window all stay inline without `remaining / in_flight` splitting.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(3);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 3 14336", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 3, "all 3 parallel calls answered");
        for (index, reply) in replies.iter().enumerate() {
            assert!(!reply.contains("[tool output offloaded:"), "14 KB parallel call {index} must stay inline: {reply}");
            assert!(
                reply.contains(&format!("PARALLEL_MARKER_{index}")) && reply.len() >= 14_336,
                "14 KB parallel call {index} must return full inline payload"
            );
        }
    }

    // 2. Five parallel ~44 KB non-excluded (`slow`) calls (~220k chars > 200k `MESSAGE_MAX`) offload cleanly on
    //    both 256k and 64k windows, preserving full content in `ArtifactStore`.
    for (selected_window, expected_window) in [(None, 256_000_u64), (Some(64_000_u64), 64_000_u64)] {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), selected_window, ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(5);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 5 44000", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("window={expected_window}: expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 5, "window={expected_window}: all 5 parallel calls answered");

        let total_chars: usize = replies.iter().map(|reply| mixdog_agent::offload::u16_len(reply)).sum();
        assert!(
            total_chars <= mixdog_agent::offload::MESSAGE_MAX,
            "window={expected_window}: parallel non-excluded batch chars {total_chars} exceeded MESSAGE_MAX {}",
            mixdog_agent::offload::MESSAGE_MAX
        );

        let mut offloaded_count = 0usize;
        for (index, reply) in replies.iter().enumerate() {
            if reply.contains("[tool output offloaded:") {
                offloaded_count += 1;
                let path = reply
                    .split_once("→ ")
                    .and_then(|(_, rest)| rest.split_once(" ("))
                    .map(|(path, _)| path)
                    .unwrap_or_else(|| panic!("window={expected_window}: missing artifact path in pointer: {reply}"));
                #[allow(clippy::disallowed_methods, reason = "test verifies persisted artifact content")]
                let saved = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("artifact {path} must be readable: {err}"));
                assert!(
                    saved.contains(&format!("PARALLEL_MARKER_{index}")) && saved.len() >= 44_000,
                    "window={expected_window}: artifact {path} must hold full original payload"
                );
            }
        }
        assert!(offloaded_count >= 1, "window={expected_window}: 5 x 44 KB non-excluded batch (>200k chars) must offload at least one reply");
    }

    // 3. Single >50,000-char non-excluded (`slow`) call on the CLI preset (no transport byte cap) offloads cleanly.
    {
        let (world, tools) = handing_in(World::new(&[]));
        let surface = Surface::default();
        let artifacts = TempArtifacts::new();
        let turns = Turns { calls: Some(tools.calls_with_artifacts(&surface, artifacts.clone())), ..Turns::default() };

        let release = async {
            world.logs("parallel-all-inflight").await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "parallelread 1 55000", turns), release);

        let text = completed_text(&end);
        let replies: Vec<String> = serde_json::from_str(&text).unwrap_or_else(|err| panic!("expected JSON replies ({err}): {text}"));
        assert_eq!(replies.len(), 1);
        let reply = &replies[0];
        assert!(reply.contains("[tool output offloaded:"), "single >50k non-excluded call must offload: {reply}");
        let path = reply
            .split_once("→ ")
            .and_then(|(_, rest)| rest.split_once(" ("))
            .map(|(path, _)| path)
            .unwrap_or_else(|| panic!("missing artifact path in pointer: {reply}"));
        #[allow(clippy::disallowed_methods, reason = "test verifies persisted artifact content")]
        let saved = std::fs::read_to_string(path).unwrap_or_else(|err| panic!("artifact {path} must be readable: {err}"));
        assert!(saved.contains("PARALLEL_MARKER_0") && saved.len() >= 55_000, "artifact must hold full >50k payload");
    }
}

/// Mixdog compaction follows the configured effective context trigger (256,000) without an extra reserve buffer:
/// 1. Quiet live usage below 256,000 (245,000) does not compact early; the next tool round runs normally.
/// 2. Turn ending below 256,000 (245,000) does not compact mid-turn or pre-turn on the next turn, while a turn
///    starting at 256,000 compacts cleanly pre-turn before the next user prompt.
/// 3. Predictive `next_request_due`: an in-flight tool whose result pushes `used + handing >= 256,000`
///    (252,000 + ~5,334 >= 256,000) finishes and commits its row, then rolls over before handing the answer back,
///    while a lower reading (245,000 + ~5,334 < 256,000) hands the answer back without compacting.
#[tokio::test]
async fn proactive_mixdog_rollover_precedes_external_checkpoint() {
    // 1. Quiet reading below configured 256,000 trigger (245,000) must NOT compact early.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        surface.0.answers.lock().unwrap().push_back(decided(json!({ "approved": true })));
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_COMPACT_BELOW_TRIGGER")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let end = world.ask(&surface, "proactivequiet 245000 1048576", turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "below-trigger 245k must not compact early");
        assert!(!text.contains("SHOULD_NOT_COMPACT_BELOW_TRIGGER"), "no rollover expected: {text}");
        assert_eq!(world.logged("start acp"), 1, "stayed on the same session: {:?}", world.log());
        let ran_tools: Vec<String> = tools.ran.lock().unwrap().iter().map(|(_, name, _)| name.clone()).collect();
        assert_eq!(ran_tools, vec!["read".to_owned(), "shell".to_owned()], "round-2 shell runs normally below trigger");
    }

    // 2. Turn ending at 245k compacts neither mid-turn nor pre-turn; a turn starting at 256k compacts pre-turn.
    {
        let world = World::official(&[]);
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let surface1 = Surface::default();
        let turns1 =
            Turns { summary: Some(Ok("SHOULD_NOT_RUN_MID_TURN")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end1 = world.ask(&surface1, "cliff 245000 1048576", turns1).await;
        assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 0, "turn ending at 245k must not cancel mid-turn");

        let surface_below = Surface::default();
        let turns_below = Turns {
            summary: Some(Ok("SHOULD_NOT_PRE_TURN_AT_245K")),
            auto_compact: true,
            last_context_tokens: Some(245_000),
            context_window: Some(1_048_576),
            ..Turns::default()
        };
        let end_below = within(
            "below-trigger pre-turn skips compaction",
            world.serve_with(
                &surface_below,
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns_below,
            ),
        )
        .await;
        let text_below = completed_text(&end_below);
        assert!(!text_below.contains("SHOULD_NOT_PRE_TURN_AT_245K"), "245k pre-turn must not compact early: {text_below}");

        let surface2 = Surface::default();
        let turns2 = Turns {
            summary: Some(Ok("EXACT_PRE_TURN_SUMMARY")),
            auto_compact: true,
            last_context_tokens: Some(256_000),
            context_window: Some(1_048_576),
            ..Turns::default()
        };
        let end2 = within(
            "exact-trigger pre-turn compaction",
            world.serve_with(
                &surface2,
                json!({ "role": "user", "content": "whoami" }),
                Some(held("sess-1")),
                Some("RULES"),
                "default",
                CancellationToken::new(),
                turns2,
            ),
        )
        .await;
        let text2 = completed_text(&end2);
        assert!(text2.contains("resumed=false") && text2.contains("EXACT_PRE_TURN_SUMMARY"), "pre-turn compacted at 256k: {text2}");
    }

    // 3. Predictive next_request_due without buffer: 252k + ~5.3k tool answer rolls over; 245k + ~5.3k does not.
    for (used, compacts) in [(252_000_u64, 1), (245_000_u64, 0)] {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("PROACTIVE_PREDICTIVE_SUMMARY")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let release = async {
            surface.until_context(used).await;
            tools.release.add_permits(1);
        };
        let prompt = format!("inflightcompact {used} 1048576 slow 16000");
        let (end, ()) = tokio::join!(world.ask(&surface, &prompt, turns), release);
        let text = completed_text(&end);
        let log = world.log();
        assert_eq!(mid_compacts.load(Ordering::SeqCst), compacts, "used={used}: {log:?}");
        assert_eq!(log.iter().any(|line| line == "inflight-refused"), compacts == 1, "used={used}: {log:?}");
        assert_eq!(text.contains("PROACTIVE_PREDICTIVE_SUMMARY"), compacts == 1, "used={used}: {text}");
    }
}

#[tokio::test]
async fn context_overflow_rolls_over_once_and_fails_on_repeat() {
    // 1. A context-length error triggers one Mixdog compaction and rolls over to a fresh session that completes.
    {
        let world = World::official(&[]);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns =
            Turns { summary: Some(Ok("OVERFLOW_RECOVERY_SUMMARY")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = world.ask(&surface, "contextoverflow", turns).await;
        let text = completed_text(&end);
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "context overflow compacts once");
        assert!(text.contains("resumed=false") && text.contains("OVERFLOW_RECOVERY_SUMMARY"), "fresh session continued: {text}");
        assert_eq!(world.logged("session/new"), 2, "rolled over to fresh session: {:?}", world.log());
    }

    // 2. If the rolled-over session also overflows context, Mixdog fails the turn instead of looping.
    {
        let world = World::official(&[]);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns { summary: Some(Ok("ALWAYS_OVERFLOW")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = world.ask(&surface, "contextoverflow", turns).await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "repeat overflow must preserve ContextOverflow instead of looping: {end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "compacts at most once on repeated overflow");
        assert_eq!(world.logged("session/new"), 2, "opens only one fresh session: {:?}", world.log());
    }

    // 3. A session that a threshold rollover just opened and that overflows on the handoff is not summarized again.
    {
        let (world, tools) = handing_in(World::official(&[]));
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        let turns = Turns {
            summary: Some(Ok("ALWAYS_OVERFLOW")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let release = async {
            surface.until_context(252_000).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 252000 1048576 slow 16000", turns), release);
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "an overflow on the handoff preserves ContextOverflow: {end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "no second summary with no work between: {:?}", world.log());
        assert_eq!(world.logged("session/new"), 2, "{:?}", world.log());
    }
}

#[tokio::test]
async fn acp_auth_refusal_preserves_coded_notice_and_raw_cause() {
    let world = World::official(&[]);
    let raw = "invalid OAuth session token (upstream 401)";
    let refusal = mixdog_acp::agents::Refusal::Fault(mixdog_acp::connection::Fault::Rpc(mixdog_acp::connection::RpcError {
        code: -32000,
        message: raw.into(),
        data: Value::Null,
    }));
    let notice = refusal.notice(&world.preset);
    assert_eq!(notice.code, "acp-agent-signed-out");
    assert_eq!(notice.params.get("agent").map(String::as_str), Some(world.preset.label.as_str()));
    assert_eq!(notice.detail.as_deref(), Some(raw));
    assert!(refusal.message(&world.preset).contains("is signed out"), "English fallback preserved");
}

/// Defect caught: cancelling during mid-turn compaction ended the process without setting `left_behind`, leaving
/// `SESSION_KEY` set in the header so a later turn could try to resume the session with withheld tool results.
#[tokio::test]
async fn mid_turn_compaction_cancel_marks_old_session_left_behind_and_unsets_header() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    let turns = Turns { stops_mid_turn_summary: Some(cancel.clone()), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let end = within(
        "cancelled mid-turn compaction unsets session header",
        world.serve_with(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, Some("RULES"), "default", cancel, turns),
    )
    .await;
    assert!(matches!(end, TurnEnd::Interrupted), "expected TurnEnd::Interrupted, got {end:?}");
    let unset = surface.events().into_iter().any(|event| matches!(event, Event::Header(change) if change.unset.iter().any(|k| k == SESSION_KEY)));
    assert!(unset, "cancelling mid-turn compaction must unset SESSION_KEY via left_behind: {:?}", surface.events());
}

/// Defect caught: ACP `max_tokens` (up to 3 resume prompts) and `refusal` (1 retry) stopped immediately instead of
/// matching native `mixdog-agent` recovery bounds and emitting `acp-stopped-early` only when exhausted.
#[tokio::test]
async fn cut_short_max_tokens_and_refusal_recover_within_bounds_and_surface_notice_when_exhausted() {
    let world = World::new(&[]);

    // `max_tokens` recovers within 3 retries (2 cuts -> 3rd prompt completes).
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 2 max_tokens", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
    assert_eq!(completed_text(&end), "part1partialrecovered");
    assert!(
        !surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early"),
        "recovered max_tokens must not emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `max_tokens` exhausting all 3 retries (4 cuts) surfaces `acp-stopped-early` and `max_tokens`.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 4 max_tokens", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "max_tokens"), "{end:?}");
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early" && p.params.get("reason").map(String::as_str) == Some("max_tokens")),
        "exhausted max_tokens must emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `refusal` recovers on its 1 retry.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 1 refusal", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
    assert_eq!(completed_text(&end), "recovered");
    assert!(
        !surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early"),
        "recovered refusal must not emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );

    // `refusal` exhausting its 1 retry (2 refusals) surfaces `acp-stopped-early` and `refusal`.
    let surface = Surface::default();
    let end = world.ask(&surface, "stopreason_n 2 refusal", Turns::default()).await;
    assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "refusal"), "{end:?}");
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-stopped-early" && p.params.get("reason").map(String::as_str) == Some("refusal")),
        "exhausted refusal must emit acp-stopped-early: {:?}",
        surface.coded_notices()
    );
}

/// Defect caught: pre-turn compaction returning `Ok(None)` emitted no `CompactStatus::NoChange` event, and
/// `Err(...)` emitted no coded warning notice matching mid-turn compaction reporting.
#[tokio::test]
async fn pre_turn_compaction_reports_no_change_and_failure_notice() {
    let due = Some(mixdog_acp::runs::Due { used: 900, trigger: 800 });

    // 1. `Ok(None)` emits `CompactStatus::NoChange`.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within(
        "pre-turn no-change",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: None, due, ..Turns::default() },
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::NoChange))),
        "pre-turn Ok(None) must emit CompactStatus::NoChange: {:?}",
        surface.events()
    );

    // 2. `Err(...)` emits `CompactStatus::Failed` AND `acp-pre-turn-summary-failed` coded notice.
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within(
        "pre-turn failed",
        world.serve_with(
            &surface,
            json!({ "role": "user", "content": "whoami" }),
            Some(held("sess-9")),
            Some("RULES"),
            "default",
            CancellationToken::new(),
            Turns { summary: Some(Err("compactor timeout")), due, ..Turns::default() },
        ),
    )
    .await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    assert!(
        surface.events().iter().any(|e| matches!(e, Event::Compact(CompactStatus::Failed))),
        "pre-turn Err must emit CompactStatus::Failed: {:?}",
        surface.events()
    );
    assert!(
        surface.coded_notices().iter().any(|(_, p)| p.code == "acp-pre-turn-summary-failed" && p.detail.as_deref() == Some("compactor timeout")),
        "pre-turn Err must emit acp-pre-turn-summary-failed notice: {:?}",
        surface.coded_notices()
    );
}

/// Defect caught: post-rollover fresh-session prompts omitted the turn's per-model/language tail reminder.
#[tokio::test]
async fn post_rollover_prompt_includes_tail_reminder() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("ROLLOVER_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
    let tail = "Write all user-facing text in Korean.";
    let input = json!({
        "role": "user",
        "content": "midcompact 260687 1048576 read shell",
        "meta": { "tailReminder": tail },
    });
    let end = within("post-rollover tail reminder", world.serve_with(&surface, input, None, Some("RULES"), "default", CancellationToken::new(), turns)).await;
    let said = completed_text(&end);
    assert!(said.contains("ROLLOVER_SUMMARY"), "expected rollover summary: {said}");
    assert!(said.contains(tail), "post-rollover continuation prompt must include tail reminder: {said}");
}

#[tokio::test]
async fn acp_compaction_guard_stops_consecutive_no_progress_rollovers_and_emits_one_notice() {
    use mixdog_agent::limits::{CompactionGuard, DEFAULT_MAX_NO_PROGRESS_COMPACTIONS};

    let guard = CompactionGuard::default();
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));

    // Rollover 1 (overflow recovery, no edit and no answer -> streak = 1).
    {
        let world = World::official(&[]);
        let turns = Turns { summary: Some(Ok("ALWAYS_OVERFLOW")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = within(
            "first progress-less rollover",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 1);
        assert_eq!(guard.consecutive_no_progress(), 1);
        assert!(!guard.is_stopped());
    }

    // Rollovers 2 and 3 (mid-turn rollovers with only read/shell and tool-call preamble -> streak reaches 3 and trips guard).
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_RECOMPACT", "50000 260687 1048576")]));
        let turns = Turns {
            summary: Some(Ok("ALWAYS_OVERFLOW")),
            calls: Some(tools.calls(&surface)),
            auto_compact: true,
            mid_turn_compacts: Some(mid_compacts.clone()),
            ..Turns::default()
        };
        let end = within(
            "second and third progress-less rollovers trip guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), DEFAULT_MAX_NO_PROGRESS_COMPACTIONS as usize);
        assert!(guard.is_stopped(), "3 consecutive progress-less rollovers must trip the guard");
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "expected exactly one compaction-limit-reached notice: {notices:?}");
        assert_eq!(notices[0].1.params.get("reason").map(String::as_str), Some("no_progress"));
        assert_eq!(notices[0].1.params.get("count").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
        assert_eq!(notices[0].1.params.get("limit").map(String::as_str), Some(DEFAULT_MAX_NO_PROGRESS_COMPACTIONS.to_string()).as_deref());
    }

    // Once tripped, pre-turn compaction (even over window) is skipped and the session continues without a duplicate notice.
    {
        let world = World::new(&[]);
        let turns = Turns {
            summary: Some(Ok("SHOULD_NOT_COMPACT")),
            auto_compact: true,
            auto_trigger: Some(180_000),
            last_context_tokens: Some(255_000),
            context_window: Some(250_000),
            ..Turns::default()
        };
        let end = within(
            "pre-turn skipped once guard stopped",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "whoami" }), Some(held("sess-9")), turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.starts_with("session=sess-9 resumed=true"), "stopped guard must skip pre-turn rollover: {text}");
        assert!(!text.contains("SHOULD_NOT_COMPACT"), "stopped guard must not inject summary: {text}");
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "must not duplicate compaction-limit-reached notice: {notices:?}");
    }

    // Once tripped, overflow rollover is also off and ContextOverflow surfaces directly.
    {
        let world = World::official(&[]);
        let turns = Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER")), auto_compact: true, mid_turn_compacts: Some(mid_compacts.clone()), ..Turns::default() };
        let end = within(
            "overflow surfaces once guard stopped",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert_eq!(mid_compacts.load(Ordering::SeqCst), DEFAULT_MAX_NO_PROGRESS_COMPACTIONS as usize);
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1);
    }
}

#[tokio::test]
async fn acp_compaction_guard_resets_on_edit_and_answer_allowing_unlimited_rollovers() {
    use mixdog_agent::limits::CompactionGuard;

    // Part 1: Delivered assistant answers reset the default guard (limit = 3), allowing 5 consecutive pre-turn compactions.
    {
        let guard = CompactionGuard::default();
        let surface = Surface::default();
        for round in 1..=5 {
            let world = World::new(&[]);
            let turns = Turns {
                summary: Some(Ok("ANSWER_PROGRESS_SUMMARY")),
                auto_compact: true,
                auto_trigger: Some(180_000),
                last_context_tokens: Some(200_000),
                context_window: Some(250_000),
                ..Turns::default()
            };
            let end = within(
                "pre-turn compaction with delivered answer",
                world.serve_with_guard(&surface, json!({ "role": "user", "content": "whoami" }), Some(held("sess-9")), turns, guard.clone()),
            )
            .await;
            let text = completed_text(&end);
            assert!(text.contains("ANSWER_PROGRESS_SUMMARY"), "round {round} must compact: {text}");
        }
        let compacted_count = surface.events().into_iter().filter(|e| matches!(e, Event::Compact(CompactStatus::Compacted))).count();
        assert_eq!(compacted_count, 5);
        assert!(!guard.is_stopped());
        assert!(!surface.coded_notices().iter().any(|(_, p)| p.code == "compaction-limit-reached"));
    }

    // Part 2: Succeeded Mixdog `edit` tool calls reset the guard even with no assistant answer (4 rollovers on limit = 2).
    {
        let guard = CompactionGuard::new(2);
        let surface = Surface::default();
        let mid_compacts = Arc::new(AtomicUsize::new(0));
        for round in 1..=4 {
            let (world, tools) = handing_in(World::official(&[]));
            let turns = Turns {
                summary: Some(Ok("ALWAYS_OVERFLOW")),
                calls: Some(tools.calls(&surface)),
                auto_compact: true,
                mid_turn_compacts: Some(mid_compacts.clone()),
                ..Turns::default()
            };
            let end = within(
                "mid-turn rollover after succeeded edit",
                world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 edit shell" }), None, turns, guard.clone()),
            )
            .await;
            assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "round {round}: {end:?}");
            assert!(!guard.is_stopped(), "succeeded edit before round {round} rollover must keep guard active");
        }
        assert_eq!(mid_compacts.load(Ordering::SeqCst), 4, "all 4 rollovers must run when an edit precedes each");
        assert!(!surface.coded_notices().iter().any(|(_, p)| p.code == "compaction-limit-reached"));
    }
}

#[tokio::test]
async fn acp_compaction_guard_tells_model_once_in_continuing_session_and_skips_on_overflow_break() {
    use mixdog_agent::limits::{COMPACTION_LIMIT_MODEL_NOTICE, CompactionGuard};

    // Part 1: Mid-turn rollover trips the guard -> the new continuing session receives the runtime instruction
    // once, tools remain enabled, and a follow-up prompt on the same tripped guard does not duplicate it.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read")]));
        let turns = Turns { summary: Some(Ok("HANDOFF_SUMMARY")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let end = within(
            "mid-turn rollover tripping guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1"), "rollover must continue in fresh session on restarted server: {text}");
        assert!(text.contains("resumed=false"), "rollover must open a fresh session, not resume: {text}");
        assert_eq!(world.logged("start acp"), 2, "rollover must retire old server and start a fresh one");
        assert!(text.contains("HANDOFF_SUMMARY"), "fresh session must carry summary: {text}");
        assert_eq!(text.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1, "continuing ACP session must receive the model instruction exactly once: {text}");
        assert_eq!(
            tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == "read").count(),
            2,
            "tools must stay enabled in the continuing session after guard trips"
        );
        let notices: Vec<_> = surface.coded_notices().into_iter().filter(|(_, p)| p.code == "compaction-limit-reached").collect();
        assert_eq!(notices.len(), 1, "expected one user notice: {notices:?}");

        let follow_world = World::new(&[]);
        let end2 = within(
            "follow-up prompt on already-tripped guard",
            follow_world.serve_with_guard(
                &surface,
                json!({ "role": "user", "content": "[mixdog-runtime] follow-up check" }),
                None,
                Turns::default(),
                guard.clone(),
            ),
        )
        .await;
        let text2 = completed_text(&end2);
        assert!(!text2.contains(COMPACTION_LIMIT_MODEL_NOTICE), "must not re-send model instruction on later prompts: {text2}");
    }

    // Part 2: Mid-turn compaction failure trips the guard and continues in the SAME session -> that same
    // session's continuation prompt receives the instruction once.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let (world, tools) = handing_in(World::official(&[]));
        let turns = Turns { mid_turn_summary: Some(Err("summary unavailable")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let end = within(
            "failed mid-turn compaction tripping guard",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "midcompact 260687 1048576 read shell" }), None, turns, guard.clone()),
        )
        .await;
        let text = completed_text(&end);
        assert!(text.contains("session=sess-1"), "failed compaction must continue in the same session: {text}");
        assert!(text.contains("Mixdog could not compact the session context mid-turn"), "expected same-session continuation prompt: {text}");
        assert_eq!(text.matches(COMPACTION_LIMIT_MODEL_NOTICE).count(), 1, "same-session continuation must carry the model instruction once: {text}");
        assert_eq!(guard.take_model_notice(), None, "one-shot model instruction must be consumed once delivered");
    }

    // Part 3: Overflow break where compaction fails and trips the guard with no follow-up prompt ->
    // nothing is injected and the one-shot remains unconsumed on the shared guard.
    {
        let guard = CompactionGuard::new(1);
        let surface = Surface::default();
        let world = World::official(&[]);
        let turns = Turns { mid_turn_summary: Some(Err("cannot summarize overflow")), auto_compact: true, ..Turns::default() };
        let end = within(
            "overflow break tripping guard without next prompt",
            world.serve_with_guard(&surface, json!({ "role": "user", "content": "contextoverflow" }), None, turns, guard.clone()),
        )
        .await;
        assert!(matches!(end, TurnEnd::ContextOverflow { .. }), "{end:?}");
        assert!(guard.is_stopped());
        assert_eq!(
            guard.take_model_notice(),
            Some(COMPACTION_LIMIT_MODEL_NOTICE),
            "overflow break with no follow-up prompt must not consume or inject the model notice"
        );
    }
}

fn assert_unique_multi_segment_call_ids(surface: &Surface, label: &str) {
    let rows = surface.rows();
    let assistant_calls: Vec<(String, String)> = rows
        .iter()
        .filter_map(|row| row["toolCalls"].as_array())
        .flatten()
        .filter_map(|call| Some((call["id"].as_str()?.to_owned(), call["name"].as_str()?.to_owned())))
        .collect();
    let result_ids: Vec<String> = rows.iter().filter_map(|row| row["toolCallId"].as_str().map(str::to_owned)).collect();

    assert_eq!(assistant_calls.len(), 6, "{label}: expected 2 handed + 2 plan + 2 native calls, got {assistant_calls:?}");
    assert_eq!(result_ids.len(), 6, "{label}: expected 6 matching tool results, got {result_ids:?}");

    let call_ids: Vec<&str> = assistant_calls.iter().map(|(id, _)| id.as_str()).collect();
    let unique_calls: HashSet<&str> = call_ids.iter().copied().collect();
    let unique_results: HashSet<&str> = result_ids.iter().map(String::as_str).collect();
    assert_eq!(unique_calls.len(), call_ids.len(), "{label}: assistant tool call ids must be unique across segments: {assistant_calls:?}");
    assert_eq!(unique_results.len(), result_ids.len(), "{label}: tool result ids must be unique across segments: {result_ids:?}");
    assert_eq!(unique_calls, unique_results, "{label}: every tool result must pair 1-to-1 with a unique call card");
    assert!(unique_calls.contains("turn-1.mixdog-1") && unique_calls.contains("turn-1.mixdog-2"), "{label}: handed ids must advance: {assistant_calls:?}");
    assert!(unique_calls.contains("turn-1.plan-1") && unique_calls.contains("turn-1.plan-2"), "{label}: plan ids must advance: {assistant_calls:?}");
    let native_ids: Vec<&str> = call_ids.iter().copied().filter(|id| id.contains("native-1")).collect();
    assert_eq!(native_ids.len(), 2, "{label}: expected two distinct ids for reused native toolCallId: {assistant_calls:?}");
    assert_ne!(native_ids[0], native_ids[1], "{label}: reused native toolCallId must be disambiguated: {native_ids:?}");
}

#[tokio::test]
async fn multi_segment_same_session_continuations_issue_unique_call_ids() {
    // 1. `CompactionWithdrawn` continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { summary: Some(Ok("SHOULD_NOT_ROLL_OVER")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let release = async {
            surface.until_context(264_000).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "withdrawcancel 264000 28000 1048576", turns), release);
        assert!(completed_text(&end).contains("session=sess-1"), "withdrawn rollover must stay on same session: {end:?}");
        assert_eq!(world.logged("start acp"), 1, "withdrawn rollover must not open a fresh session");
        assert_unique_multi_segment_call_ids(&surface, "compaction-withdrawn");
    }

    // 2. Failed mid-turn compaction continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { mid_turn_summary: Some(Err("summary unavailable")), calls: Some(tools.calls(&surface)), auto_compact: true, ..Turns::default() };
        let release = async {
            surface.until_context(255_999).await;
            tools.release.add_permits(1);
        };
        let (end, ()) = tokio::join!(world.ask(&surface, "inflightcompact 255999 1048576 slow", turns), release);
        assert!(completed_text(&end).contains("session=sess-1"), "failed compaction must stay on same session: {end:?}");
        assert_eq!(world.logged("start acp"), 1, "failed compaction must not open a fresh session");
        assert_unique_multi_segment_call_ids(&surface, "failed-mid-turn-compaction");
    }

    // 3. `max_tokens` recovery continuation on the same session.
    {
        let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
        let surface = Surface::default();
        let turns = Turns { calls: Some(tools.calls(&surface)), ..Turns::default() };
        let end = world.ask(&surface, "stopreason_n 1 max_tokens", turns).await;
        assert!(matches!(&end, TurnEnd::Completed { stop_reason: Some(r), .. } if r == "end_turn"), "{end:?}");
        assert_unique_multi_segment_call_ids(&surface, "max-tokens-recovery");
    }
}

#[tokio::test]
async fn multi_segment_mid_turn_rollover_issues_unique_call_ids_across_sessions() {
    let (world, tools) = handing_in(World::official(&[("FAKE_AGENT_CONTINUE_TOOL", "read"), ("FAKE_AGENT_SEGMENT_CALLS", "1")]));
    let surface = Surface::default();
    let mid_compacts = Arc::new(AtomicUsize::new(0));
    let turns = Turns {
        summary: Some(Ok("MIXDOG_MID_TURN_SUMMARY")),
        calls: Some(tools.calls(&surface)),
        auto_compact: true,
        mid_turn_compacts: Some(mid_compacts.clone()),
        ..Turns::default()
    };

    let end = world.ask(&surface, "midcompact 260687 1048576 read shell", turns).await;
    let tool_calls = match &end {
        TurnEnd::Completed { tool_calls, .. } => *tool_calls,
        other => panic!("expected TurnEnd::Completed after mid-turn rollover, got {other:?}"),
    };
    assert_eq!(mid_compacts.load(Ordering::SeqCst), 1, "mid-turn compaction must fire once");
    assert_eq!(world.logged("start acp"), 2, "rollover must open a fresh session");
    assert_eq!(tool_calls, 4, "accumulated tool_calls across old + fresh sessions must count 2 handed + 2 native calls without double-counting");
    assert_unique_multi_segment_call_ids(&surface, "mid-turn-rollover");
}
