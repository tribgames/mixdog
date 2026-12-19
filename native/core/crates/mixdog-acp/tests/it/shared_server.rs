//! The official server shared by sessions: its sessions, opens and closes.

use super::*;

/// The official server's own tools, which every session of it has off.
const OFFICIAL_TOOLS: [&str; 15] = [
    "list_directory",
    "search_directory",
    "find_file",
    "view_file",
    "create_file",
    "edit_file",
    "run_command",
    "ask_question",
    "invoke_subagent",
    "run_workflow",
    "generate_image",
    "search_web",
    "read_url_content",
    "schedule",
    "finish",
];

/// The `_meta` the fake's session was opened with, as its `meta` answer `text` says it.
fn meta_of(text: &str) -> Value {
    serde_json::from_str(text.strip_prefix("meta=").unwrap_or_else(|| panic!("not the session's meta: {text}"))).expect("JSON")
}

/// The official server is the build Mixdog installed, started with the build's own arguments in a home of Mixdog's own and
/// its sign-in kept in a file there; it is never run for a version. Its state comes from its build, its home and what it
/// told of itself when it last ran: a check starts nothing, and a build below the preset's minimum is never started. With
/// no build installed nothing is started and nothing is downloaded.
#[tokio::test]
async fn the_official_server_runs_from_its_installed_build_in_its_own_home_and_a_check_starts_nothing() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "gemini-b", "name": "Gemini B" }]).to_string();
    let world = World::official(&[("FAKE_AGENT_MODELS", &models)]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["version"], &agent["minimumVersion"]), (&json!("ready"), &json!("1.5.2"), &json!("1.5.2")), "{agent}");
    assert_eq!(
        agent["models"],
        json!([{ "id": "gemini-a", "name": "Gemini A" }, { "id": "gemini-b", "name": "Gemini B" }]),
        "the models it told when it last ran"
    );
    assert!(world.processes.list().is_empty(), "{:?}", world.log());
    let home = home_of(world.dir.path(), "antigravity");
    let started = format!("official args=acp --from-manifest GEMINI_HOME={} AGY_ACP_FORCE_FILE_STORAGE=1", home.display());
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).starts_with("session=sess-1 resumed=false"), "{end:?}");
    assert_eq!(world.logged(&started), 1, "{:?}", world.log());
    assert_eq!(world.logged("version"), 0, "the server has no version flag");

    let old = World::official(&[("FAKE_AGENT_VERSION", "1.5.1")]);
    let agent = old.checked().await;
    assert_eq!((&agent["state"], &agent["version"]), (&json!("versionTooOld"), &json!("1.5.1")));
    let refused = within("the refusal", old.agents.session(&thread(), &old.preset, old.cwd(), None, None)).await.err();
    assert_eq!(refused, Some(Refusal::NotReady(Readiness::VersionTooOld { version: "1.5.1".into() })));
    assert!(old.processes.list().is_empty() && old.log().is_empty(), "{:?}", old.log());

    let missing = World::official(&[]);
    missing.registry.offer("1.5.2", ARCHIVE);
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(missing.dir.path().join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    let agent = missing.checked().await;
    assert_eq!((&agent["state"], &agent["canInstall"], &agent["canSignIn"]), (&json!("notInstalled"), &json!(true), &json!(true)));
    assert!(missing.processes.list().is_empty() && missing.log().is_empty(), "{:?}", missing.log());
    assert!(missing.registry.downloads().is_empty(), "a check downloads nothing");
}

/// The official server's session is opened and reopened with its settings deep-merged beside Mixdog's prompt under one
/// `_meta.antigravity`: its own tools off, Mixdog's offered by name, their results whole, and no word on calling them.
/// A question handed no tools has the server's own off alone. The CLI's session carries Mixdog's prompt and that word.
#[tokio::test]
async fn the_official_servers_sessions_carry_its_settings_and_the_clis_its_prompt_alone() {
    let (world, _tools) = handing_in(World::official(&[]));
    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "meta", None, CancellationToken::new())).await;
    assert_eq!(meta_of(completed_text(&end)), handed);
    let stored = world.agents.running(&thread()).expect("the session's agent").session_id.clone();
    world.agents.release(&thread());
    let end = within("the reopened turn", world.prompt(&thread(), &Surface::default(), "meta", Some(&stored), CancellationToken::new())).await;
    assert_eq!(meta_of(completed_text(&end)), handed);
    assert_eq!(world.logged("session/resume"), 1);

    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    let answered =
        within("the answer", mixdog_acp::runs::ask_once(&world.agents, &world.preset, "default", "SUMMARIZE", "meta", now)).await.expect("an answer");
    assert_eq!(meta_of(&answered.text), json!({ "antigravity": { "systemPrompt": { "append": "SUMMARIZE" }, "disabledTools": OFFICIAL_TOOLS } }));

    let (cli, _tools) = handing(&[]);
    let end = within("the CLI's turn", cli.prompt(&thread(), &Surface::default(), "meta", None, CancellationToken::new())).await;
    let prompt = format!("RULES\n\n{}", mixdog_acp::mcp::preference());
    assert_eq!(meta_of(completed_text(&end)), json!({ "antigravity": { "systemPrompt": { "append": prompt } } }));
}

/// The official server names Mixdog's server and tool of a call under `_meta.mcp` alone: such a call is Mixdog's, shown
/// once as that tool's call, and the server's question about it is answered without the user.
#[tokio::test]
async fn the_official_servers_calls_of_mixdog_tools_are_known_by_their_meta() {
    let (world, tools) = handing_in(World::official(&[]));
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool read {"path":"a.txt"}"#).await;
    assert_eq!(completed_text(&end), r#"result:read ran with {"path":"a.txt"}"#);
    assert_eq!(cards(&surface), ["read"], "{:?}", surface.rows());
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "read".to_owned(), json!({ "path": "a.txt" }))]);

    let surface = Surface::default();
    let end = within("the turn", world.prompt_with(&thread(), &surface, "asktool read", None, CancellationToken::new(), Some(tools.calls(&surface)))).await;
    assert_eq!(completed_text(&end), "option:once");
    assert!(surface.0.asks.lock().unwrap().is_empty() && cards(&surface).is_empty(), "{:?}", surface.rows());
}

/// A prompt the official server answers with -32002, the protocol's code for a resource it does not hold, lost its session
/// whatever the message says: the conversation stops naming the session.
#[tokio::test]
async fn a_prompt_the_official_server_answers_with_the_lost_session_code_leaves_its_session_behind() {
    let world = World::official(&[]);
    let surface = Surface::default();
    let input = json!({ "role": "user", "content": "lost" });
    let end =
        within("the turn", world.serve_with(&surface, input, Some(held("sess-9")), Some("RULES"), "default", CancellationToken::new(), Turns::default())).await;
    assert_eq!(end, TurnEnd::Failed { message: "Resource not found: sess-9".into(), code: Some(-32002), reported: true, notice: None });
    let changes: Vec<_> = surface.events().into_iter().filter_map(|event| if let Event::Header(change) = event { Some(change) } else { None }).collect();
    assert_eq!(changes.last().map(|change| change.unset.clone()), Some(vec![mixdog_acp::runs::SESSION_KEY.to_owned()]));
    assert!(world.agents.running(&thread()).is_none());
}

/// Antigravity's two presets split its models: each lists and runs only its own, the official server alone runs its
/// default model (which neither lists), and a route on a model of the other preset is refused naming that preset,
/// before any agent is asked.
#[tokio::test]
async fn each_preset_offers_and_runs_only_its_own_models() {
    let models = json!([
        { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon (High)" },
        { "modelId": "gemini-4-neon-low", "name": "Gemini 4 Neon (Low)" },
        { "modelId": "claude-opus-5-5-high", "name": "Claude Opus 5.5 (High)" },
        { "modelId": "claude-opus-5-5-low", "name": "Claude Opus 5.5 (Low)" },
    ])
    .to_string();
    let world = World::of(&["antigravity", "antigravity-cli"], &[("FAKE_AGENT_MODELS", &models)], |_, _| {});
    let cli = world.presets[1].clone();
    world.checked().await;
    within("the CLI's check", world.agents.look(&cli)).await;
    let rows = world.agents.picker_rows();
    let listed: Vec<(&str, &str)> = rows.iter().map(|row| (row["provider"].as_str().unwrap(), row["id"].as_str().unwrap())).collect();
    assert_eq!(listed, [("acp-antigravity", "gemini-4-neon"), ("acp-antigravity-cli", "claude-opus-5-5")]);
    let status = world.agents.status();
    assert_eq!(status["agents"][0]["models"], json!([{ "id": "gemini-4-neon", "name": "Gemini 4 Neon" }]));
    assert_eq!(status["agents"][1]["models"], json!([{ "id": "claude-opus-5-5", "name": "Claude Opus 5.5" }]));

    let now: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(|| 0_i64);
    for (preset, model, said) in [
        (
            &world.preset,
            "claude-opus-5-5",
            "Antigravity (acp-antigravity) does not run the model \"claude-opus-5-5\". Choose it under Antigravity (acp-antigravity-cli).",
        ),
        (
            &cli,
            "gemini-4-neon-high",
            "Antigravity (acp-antigravity-cli) does not run the model \"gemini-4-neon-high\". Choose it under Antigravity (acp-antigravity).",
        ),
        (&cli, "default", "Antigravity (acp-antigravity-cli) does not run its agent's default model. Choose it under Antigravity (acp-antigravity)."),
    ] {
        let end = within("the refused turn", world.serve_on(preset, model)).await;
        assert!(
            matches!(
                &end,
                TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                    if message == said && n.code == "acp-model-unsupported"
            ),
            "{model}: {end:?}"
        );
        let asked = within("the refused question", mixdog_acp::runs::ask_once(&world.agents, preset, model, "SUMMARIZE", "whoami", now.clone())).await;
        assert_eq!(asked, Err(said.to_owned()), "{model}");
    }
    assert!(world.agents.running(&thread()).is_none());
    assert_eq!((world.logged("session/set_model"), world.logged("session/prompt")), (0, 0), "{:?}", world.log());
}

/// A route on a model of the other preset is refused by that model first, whatever this preset's state: an official
/// server that is not installed is not what the user is told, and nothing is started.
#[tokio::test]
async fn a_route_on_the_other_presets_model_is_refused_by_the_model_before_the_presets_state() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |_, _| {});
    #[allow(clippy::disallowed_methods, reason = "a test removes the build it installed")]
    std::fs::remove_file(world.dir.path().join("acp-agents").join("bin").join("antigravity").join("installed.json")).expect("the install");
    let end = within("the refused turn", world.serve_on(&world.preset, "claude-opus-5-5")).await;
    let said = "Antigravity (acp-antigravity) does not run the model \"claude-opus-5-5\". Choose it under Antigravity (acp-antigravity-cli).";
    assert!(
        matches!(
            &end,
            TurnEnd::Failed { message, code: None, reported: false, notice: Some(n) }
                if message == said && n.code == "acp-model-unsupported"
        ),
        "{end:?}"
    );
    let gemini = within("the turn on its own model", world.serve_on(&world.preset, "gemini-4-neon")).await;
    assert!(matches!(&gemini, TurnEnd::Failed { message, .. } if message.contains("is not installed")), "{gemini:?}");
    assert!(world.processes.list().is_empty(), "{:?}", world.log());
}

/// The official server starts once, when the first session needs it, however many sessions start at once, and serves
/// every later one; each session keeps its own folder, tool server with its own token, and settings.
#[tokio::test]
async fn one_official_server_serves_every_session_each_with_its_own_folder_tool_server_and_settings() {
    let (world, _tools) = handing_in(World::official_shared(&[]));
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    let rules = || Some("RULES".to_owned());
    let (first, second) = within("the first two sessions", async {
        tokio::join!(world.agents.session(&a, &world.preset, in_a.clone(), None, rules()), world.agents.session(&b, &world.preset, in_b.clone(), None, rules()))
    })
    .await;
    let (first, second) = (first.expect("a's agent"), second.expect("b's agent"));
    assert_eq!(world.server_temps().len(), 1, "the concurrent first opens started one server: {:?}", world.log());
    assert_eq!(first.connection.handle(), second.connection.handle());
    assert_ne!(first.session_id, second.session_id);

    assert_eq!(world.answer_in(&a, &in_a, "cwd").await, format!("cwd={}", in_a.as_path().display()));
    assert_eq!(world.answer_in(&b, &in_b, "cwd").await, format!("cwd={}", in_b.as_path().display()));
    let (url_a, token_a) = tool_server(&world.answer_in(&a, &in_a, "servers").await);
    let (url_b, token_b) = tool_server(&world.answer_in(&b, &in_b, "servers").await);
    assert!(url_a != url_b && token_a != token_b, "each session is handed a tool server of its own: {url_a} {url_b}");
    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    assert_eq!(meta_of(&world.answer_in(&a, &in_a, "meta").await), handed);
    assert_eq!(meta_of(&world.answer_in(&b, &in_b, "meta").await), handed);

    // A later session is the same server's.
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-3 resumed=false"));
    assert_eq!(world.agents.running(&c).expect("c's agent").connection.handle(), first.connection.handle());
    assert_eq!((world.server_temps().len(), world.logged("start acp")), (1, 1), "the one server, and no process for the check: {:?}", world.log());
}

/// What the server sends of a session reaches that session alone, while the others' turns run: its updates, its questions,
/// its reads, which are answered from its own folder only, and its prompt's answer; a read or a question that names no
/// session it holds open is refused. A cancel stops that session's prompt alone.
#[tokio::test]
async fn what_the_shared_server_sends_of_a_session_reaches_that_session_alone() {
    // Official Neon disables fs_read_text_file; opt in here to exercise shared-server read isolation.
    let world = World::of(&["antigravity"], &[], |preset, _| {
        preset.scope = mixdog_acp::preset::ProcessScope::Shared;
        preset.quirks.fs_read_text_file = true;
    });
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    #[allow(clippy::disallowed_methods, reason = "a test writes the files its sessions read")]
    {
        std::fs::write(in_a.as_path().join("a.txt"), "alpha").expect("a's file");
        std::fs::write(in_b.as_path().join("b.txt"), "beta").expect("b's file");
    }
    let (of_a, of_b) = (in_a.as_path().join("a.txt").display().to_string(), in_b.as_path().join("b.txt").display().to_string());
    // A's session opens first: it is the server's first.
    let whoami = world.answer_in(&a, &in_a, "whoami").await;
    assert!(whoami.starts_with("session=sess-1") && whoami.contains(" read=true "), "{whoami}");

    let (working, stop) = (Surface::default(), CancellationToken::new());
    let hanging = world.prompt_in(&a, &in_a, &working, "hang", None, stop.clone());
    let others = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        let read = Surface::default();
        let end = world.prompt_in(&b, &in_b, &read, &format!("read {of_b}"), None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "read:beta");
        assert_eq!(read.streamed(), "read:beta", "only B's own reply");
        let end = world.prompt_in(&b, &in_b, &Surface::default(), &format!("read {of_a}"), None, CancellationToken::new()).await;
        assert!(completed_text(&end).starts_with("error:") && completed_text(&end).contains("outside the session's folder"), "{end:?}");
        for named in ["-", "sess-9"] {
            let end = world.prompt_in(&b, &in_b, &Surface::default(), &format!("readas {named} {of_b}"), None, CancellationToken::new()).await;
            assert_eq!(completed_text(&end), "error:the read names no session this client holds open", "{named}");
        }
        let end = world.prompt_in(&b, &in_b, &Surface::default(), "askas sess-9", None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "cancelled", "a question about no open session is cancelled");
        let asked = Surface::default();
        let end = world.prompt_in(&b, &in_b, &asked, "permission", None, CancellationToken::new()).await;
        assert_eq!(completed_text(&end), "option:no");
        assert_eq!(asked.0.asks.lock().unwrap().len(), 1);
        // Only A's prompt is cancelled.
        stop.cancel();
    };
    let (end, ()) = within("the sessions' turns", async { tokio::join!(hanging, others) }).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert_eq!(working.streamed(), "working", "nothing of B's reached A's turn");
    assert!(working.0.asks.lock().unwrap().is_empty());
    world.logs("session/cancel sess-1").await;
    assert_eq!(world.logged("session/cancel sess-2"), 0, "{:?}", world.log());
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-2"));
}

/// A model switch and a close act on their session alone: the other session keeps its model, and a session that closes
/// leaves the server (its tool server closed) while the server serves the others on.
#[tokio::test]
async fn a_model_switch_and_a_close_act_on_one_session_of_the_shared_server() {
    let models = json!([{ "modelId": "gemini-a", "name": "Gemini A" }, { "modelId": "gemini-b", "name": "Gemini B" }]).to_string();
    let (world, _tools) = handing_in(World::official_shared(&[("FAKE_AGENT_MODELS", &models)]));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let in_b = world.folder("b");
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: a.clone(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".into()),
        input: json!({ "role": "user", "content": "whoami" }),
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let context = TurnContext { model: "gemini-b".into(), ..world.context(CancellationToken::new()) };
    let end = within("A's turn", mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(Surface::default()), context)).await;
    assert!(completed_text(&end).contains(" model=gemini-b "), "{end:?}");
    assert!(world.answer_in(&b, &in_b, "whoami").await.contains(" model=m1 "), "B's session keeps its own model");
    assert_eq!((world.logged("session/set_model sess-1"), world.logged("session/set_model sess-2")), (1, 0), "{:?}", world.log());

    let (url, _) = tool_server(&world.answer_in(&a, &world.cwd(), "servers").await);
    let port: u16 = url.trim_end_matches("/mcp").rsplit(':').next().and_then(|port| port.parse().ok()).expect("the port");
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    world.agents.release(&a);
    within("A's tool server to close", async {
        while tokio::net::TcpStream::connect(("127.0.0.1", port)).await.is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(world.agents.running(&a).is_none());
    // The official server advertises no close: it keeps what it held for A until it exits, and serves B on meanwhile.
    let on_b = within("B's next turn", world.prompt_in(&b, &in_b, &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    assert!(completed_text(&on_b).starts_with("session=sess-2 "), "{on_b:?}");
    assert_eq!(world.agents.running(&b).expect("b's agent").connection.handle(), server.handle());
    assert!(!server.exited().is_cancelled());
    assert_eq!(world.logged("session/resume sess-2"), 0, "{:?}", world.log());
}

/// A server that exits fails the turns running on it cleanly, and the next turn of each of its sessions starts one new
/// server, in which each session is resumed with its id, a tool server of its own again and all its settings.
#[tokio::test]
async fn an_exited_shared_server_fails_its_turns_and_the_next_ones_resume_their_sessions_in_one_new_server() {
    let (world, _tools) = handing_in(World::official_shared(&[]));
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    let (in_a, in_b) = (world.folder("a"), world.folder("b"));
    assert!(world.answer_in(&a, &in_a, "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&b, &in_b, "whoami").await.starts_with("session=sess-2"));
    let (_, token) = tool_server(&world.answer_in(&a, &in_a, "servers").await);

    let working = Surface::default();
    let hanging = world.prompt_in(&a, &in_a, &working, "hang", None, CancellationToken::new());
    let dying = async {
        working.until(|events| events.iter().any(|event| matches!(event, Event::Commit(_)))).await;
        world.prompt_in(&b, &in_b, &Surface::default(), "die", None, CancellationToken::new()).await
    };
    let (hung, died) = within("the server's exit", async { tokio::join!(hanging, dying) }).await;
    assert!(matches!(died, TurnEnd::Failed { code: None, .. }), "{died:?}");
    assert!(matches!(&hung, TurnEnd::Failed { code: None, message, .. } if message.starts_with("the agent process ended")), "{hung:?}");
    let rows = working.rows();
    assert_eq!(rows.last().map(|row| row["content"].clone()), Some(json!("The agent's process ended before this call did.")), "{rows:?}");

    let handed = json!({ "antigravity": {
        "systemPrompt": { "append": "RULES" },
        "mcpMaxOutputBytes": mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE,
        "eagerMcpServers": ["mixdog"],
        "disabledTools": OFFICIAL_TOOLS,
    } });
    let (of_a, of_b) = (Surface::default(), Surface::default());
    let (again_a, again_b) = within("the next turns", async {
        tokio::join!(
            world.prompt_in(&a, &in_a, &of_a, "meta", Some("sess-1"), CancellationToken::new()),
            world.prompt_in(&b, &in_b, &of_b, "meta", Some("sess-2"), CancellationToken::new()),
        )
    })
    .await;
    assert_eq!((meta_of(completed_text(&again_a)), meta_of(completed_text(&again_b))), (handed.clone(), handed));
    assert_eq!(world.server_temps().len(), 2, "one new server for both: {:?}", world.log());
    assert_eq!((world.logged("session/resume sess-1"), world.logged("session/resume sess-2")), (1, 1), "{:?}", world.log());
    let (_, resumed) = tool_server(&world.answer_in(&a, &in_a, "servers").await);
    assert_ne!(resumed, token, "the resumed session is handed a new tool server");
}

/// How long the agent stays silent while it holds an answer back: longer than any bound an open's wait was ever given
/// (ten seconds of silence, before the open waited for its answer however long it took).
const SILENCE: Duration = Duration::from_secs(15);

/// [`SILENCE`] passes at once on the clock of the code under test, as the user who waits on the agent lives it. The clock
/// is paused and a sleep of the whole silence is awaited: a paused clock moves only to the next deadline, once all that
/// runs is idle, so every timer armed before with an earlier deadline fires, and what it wakes runs, before the sleep
/// ends. The test's own budget ([`within`]) is real time, which this moves not.
async fn beyond_any_bound() {
    tokio::time::pause();
    tokio::time::sleep(SILENCE).await;
    tokio::time::resume();
}

/// A session opened by `opener` on the shared server while another session's turn works, its open answered only after the
/// agent was silent past [`SILENCE`] (and, with `traffic`, served a third session's turn meanwhile), is opened once its
/// answer comes: the working turn ends once, on the server it began on, and nothing is opened, started or asked twice.
async fn an_open_held_back_beside_a_working_turn(opener: Opener, traffic: bool) {
    let held = if traffic { "3" } else { "2" };
    let world = World::official_shared(&[("FAKE_AGENT_HOLD_NEW", held)]);
    let (a, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_c"));
    let (in_a, in_c) = (world.folder("a"), world.folder("c"));
    let working = Surface::default();
    // The test's body lives on its thread's stack: the turns it runs at once are held on the heap, or in a debug build
    // they outgrow that stack together.
    let turn = Box::pin(world.prompt_in(&a, &in_a, &working, "hold a", None, CancellationToken::new()));
    let beside = async {
        let model = world.events.told("hold a").await;
        let server = world.agents.running(&a).expect("a's agent").connection.clone();
        if traffic {
            assert!(Box::pin(world.answer_in(&c, &in_c, "whoami")).await.starts_with("session=sess-2 "));
        }
        let wait = async {
            let (_, open) = world.events.after("held session/new ").await;
            beyond_any_bound().await;
            if traffic {
                let served = within("c's turn", Box::pin(world.prompt_in(&c, &in_c, &Surface::default(), "whoami", None, CancellationToken::new()))).await;
                assert!(completed_text(&served).starts_with("session=sess-2 "), "{served:?}");
                beyond_any_bound().await;
            }
            let kept = world.agents.running(&a).is_some_and(|session| !session.gone().is_cancelled() && session.connection.handle() == server.handle());
            let still = (kept, server.exited().is_cancelled(), world.logged("start acp"));
            // The agent answers the open.
            drop(open);
            still
        };
        let (opened, still) = tokio::join!(Box::pin(world.opened_beside(opener)), wait);
        // The working turn's model answers.
        drop(model);
        (opened, still)
    };
    let (ended, (opened, still)) = within("the turn and the open beside it", async { tokio::join!(turn, beside) }).await;
    assert_eq!(still, (true, false, 1), "{opener:?}: the silence ended the working turn's session or its server: {:?}", world.log());
    assert_eq!(completed_text(&ended), "working done", "{opener:?}");
    assert!(!opened.is_empty(), "{opener:?}");
    if let Opener::Chat = opener {
        assert!(opened.starts_with(&format!("session=sess-{held} resumed=false")), "{opened}");
    }
    let asked = |line: &str| world.log().iter().filter(|logged| *logged == line).count();
    assert_eq!(asked("session/new"), held.parse::<usize>().expect("a number"), "{opener:?}: {:?}", world.log());
    assert_eq!(asked("session/prompt sess-1"), 1, "{opener:?}: {:?}", world.log());
}

#[tokio::test]
async fn a_chat_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Chat, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Chat, true).await;
}

#[tokio::test]
async fn a_search_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Search, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Search, true).await;
}

#[tokio::test]
async fn an_image_open_held_back_past_any_silence_beside_a_working_turn_is_opened_once_and_ends_nothing() {
    an_open_held_back_beside_a_working_turn(Opener::Image, false).await;
    an_open_held_back_beside_a_working_turn(Opener::Image, true).await;
}

/// The tasks that run on the test's runtime, where the agents spawn theirs.
fn alive_tasks() -> usize {
    tokio::runtime::Handle::current().metrics().num_alive_tasks()
}

/// A turn stopped while the shared server holds back the answer to its session's open ends at once and keeps nothing of
/// it: the agent is told the open was given up, by its request's id, no task, waiter or lease is left for the open, the
/// server stays for a sibling's turn that goes on, and a session the agent opens all the same (`answers`) or never
/// (`!answers`) is no thread's.
#[tokio::test]
async fn a_turn_stopped_while_its_first_open_is_held_back_ends_at_once_and_keeps_nothing_of_it() {
    for answers in [true, false] {
        let world = World::official_shared(&[("FAKE_AGENT_HOLD_NEW", "2")]);
        let (b, in_b) = (ThreadId::from("sess_b"), world.folder("b"));
        let working = Surface::default();
        let sibling = world.prompt_in(&b, &in_b, &working, "hold b", None, CancellationToken::new());
        tokio::pin!(sibling);
        let model = within("the sibling's work", async {
            tokio::select! {
                end = &mut sibling => panic!("the sibling's turn ended early: {end:?}"),
                model = world.events.told("hold b") => model,
            }
        })
        .await;
        let server = world.agents.running(&b).expect("b's agent").connection.clone();
        let tasks = alive_tasks();

        let (surface, stop) = (Surface::default(), CancellationToken::new());
        let stopped =
            world.serve_with(&surface, json!({ "role": "user", "content": "whoami" }), None, Some("RULES"), "default", stop.clone(), Turns::default());
        tokio::pin!(stopped);
        let (id, open) = within("the held open", async {
            tokio::select! {
                end = &mut stopped => panic!("the turn ended before its open was answered: {end:?}"),
                held = world.events.after("held session/new ") => held,
            }
        })
        .await;
        stop.cancel();
        assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted, "answers={answers}");
        assert!(world.agents.running(&thread()).is_none(), "answers={answers}: the stopped open left the thread a session");
        drop(world.events.told(&format!("$/cancel_request {id}")).await);
        let left = (alive_tasks(), server.waiting_len(), world.agents.shared_leases(&world.preset.id));
        assert_eq!(left, (tasks, 0, Some(0)), "answers={answers}: what the stopped open left (tasks, waiters, leases)");
        assert!(!server.exited().is_cancelled(), "answers={answers}: the server stays for the sibling's turn");
        if answers {
            // The agent answers the open it was told was given up.
            drop(open);
            drop(world.events.told(&format!("answered session/new {id}")).await);
        }
        // The sibling's model answers: once its turn ended, what the agent wrote before its reply, a late answer among
        // it, has been read.
        drop(model);
        assert_eq!(completed_text(&within("the sibling's turn", &mut sibling).await), "working done", "answers={answers}");
        // The thread's next turn opens a session of its own. The one the agent opened late is nobody's, and a server that
        // cannot close it takes no session after it: that turn opens on the next server.
        let next = world.ask(&Surface::default(), "whoami", Turns::default()).await;
        let (first, servers) = if answers { ("session=sess-1 resumed=false", 2) } else { ("session=sess-3 resumed=false", 1) };
        assert!(completed_text(&next).starts_with(first), "answers={answers}: {next:?}");
        assert_eq!(world.logged("start acp"), servers, "answers={answers}: {:?}", world.log());
    }
}

/// A turn stopped while the shared server holds back its session's open ends that open alone: the agent is told the open
/// was given up, and a session it opens all the same (`answers`) is closed, while the server goes on with the idle
/// sessions of other threads on it as they were (no reopen) and takes the next open.
#[tokio::test]
async fn a_stopped_open_ends_that_open_alone_and_the_server_serves_its_idle_sessions_on() {
    for answers in [false, true] {
        // The server holds its third open back until the test lets it go on.
        let world = World::build(&[("FAKE_AGENT_HOLD_NEW", "3")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
        let threads = [ThreadId::from("sess_t"), ThreadId::from("sess_u")];
        let folders = [world.folder("t"), world.folder("u")];
        for (n, (thread, folder)) in threads.iter().zip(&folders).enumerate() {
            let said = world.answer_in(thread, folder, "whoami").await;
            assert!(said.starts_with(&format!("session=sess-{} ", n + 1)), "{said}");
        }
        let idle: Vec<_> = threads.iter().map(|thread| world.agents.running(thread).expect("the thread's idle session")).collect();
        let server = idle[0].connection.clone();

        let (surface, stop) = (Surface::default(), CancellationToken::new());
        let whoami = json!({ "role": "user", "content": "whoami" });
        let stopped = world.serve_with(&surface, whoami, None, Some("RULES"), "default", stop.clone(), Turns::default());
        tokio::pin!(stopped);
        let (id, open) = within("the held open", async {
            tokio::select! {
                end = &mut stopped => panic!("the turn ended before its open was answered: {end:?}"),
                held = world.events.after("held session/new ") => held,
            }
        })
        .await;
        stop.cancel();
        assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted, "answers={answers}");
        drop(world.events.told(&format!("$/cancel_request {id}")).await);
        let open = if answers {
            drop(open);
            drop(world.events.told("session/close sess-3").await);
            None
        } else {
            Some(open)
        };

        assert!(!server.exited().is_cancelled(), "answers={answers}: the server stays");
        for (thread, session) in threads.iter().zip(&idle) {
            let running = world.agents.running(thread).expect("the thread keeps its session");
            assert!(Arc::ptr_eq(&running, session) && !session.gone().is_cancelled(), "answers={answers}: the idle session stays on the server");
        }
        for (n, (thread, folder)) in threads.iter().zip(&folders).enumerate() {
            let said = world.answer_in(thread, folder, "whoami").await;
            assert!(said.starts_with(&format!("session=sess-{} resumed=false", n + 1)), "answers={answers}: {said}");
        }
        let next = world.ask(&Surface::default(), "whoami", Turns::default()).await;
        assert!(completed_text(&next).starts_with("session=sess-4 resumed=false"), "answers={answers}: {next:?}");
        let on = world.agents.running(&thread()).expect("the next turn's session").connection.clone();
        assert_eq!(on.handle(), server.handle(), "answers={answers}: the next open is the same server's");
        assert_eq!((world.logged("session/resume"), world.logged("session/load")), (0, 0), "answers={answers}: nothing is reopened: {:?}", world.log());
        drop(open);
    }
}

/// A shared server whose `initialize` is never answered while it reads its input is stopped once no open waits for its
/// start any more: the stopped turn ends at once, the start's process ends as the end of its input ends it, and the next
/// open is not joined to that start but starts the next server, which serves it.
#[tokio::test]
async fn replacement_shared_server_stalled_initialize_is_stopped_once_no_open_waits_and_unblocks_later_opens() {
    // Every server holds its `initialize` back until the test lets it go on.
    let world = World::official_shared(&[("FAKE_AGENT_HOLD_INIT", "1")]);
    let whoami = || json!({ "role": "user", "content": "whoami" });
    let (surface, stop) = (Surface::default(), CancellationToken::new());
    let stopped = world.serve_with(&surface, whoami(), None, Some("RULES"), "default", stop.clone(), Turns::default());
    tokio::pin!(stopped);
    let _never = within("the held start", async {
        tokio::select! {
            end = &mut stopped => panic!("the turn ended before the server started: {end:?}"),
            held = world.events.told("held initialize") => held,
        }
    })
    .await;
    let stalled = world.live();
    assert_eq!(stalled.len(), 1, "the one start runs: {:?}", world.log());
    stop.cancel();
    assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted);
    assert_eq!(world.exited(&stalled[0]).await, CLOSED, "a start no open waits for is stopped");

    let surface = Surface::default();
    let next = world.serve_with(&surface, whoami(), None, Some("RULES"), "default", CancellationToken::new(), Turns::default());
    tokio::pin!(next);
    let started = within("the next start", async {
        tokio::select! {
            end = &mut next => panic!("the turn ended before its server started: {end:?}"),
            held = world.events.told("held initialize") => held,
        }
    })
    .await;
    drop(started);
    let next = within("the next turn", &mut next).await;
    assert!(completed_text(&next).starts_with("session=sess-1 resumed=false"), "{next:?}");
    assert_eq!(world.logged("start acp"), 2, "{:?}", world.log());
}

/// A turn stopped while the shared server holds back the reopen of its session ends at once: the agent is told the reopen
/// was given up, by its request's id, nothing of it is left on the server, and when the agent reopens the session all the
/// same, the session it reopened is closed as no thread's; a sibling's turn on the server goes on.
#[tokio::test]
async fn a_turn_stopped_while_its_reopen_is_held_back_gives_the_reopen_up_and_closes_what_it_reopened_late() {
    // The server holds its first reopen back until the test lets it go on.
    let world = World::build(&[("FAKE_AGENT_HOLD_REOPEN", "1")], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (b, in_b) = (ThreadId::from("sess_b"), world.folder("b"));
    let working = Surface::default();
    let sibling = world.prompt_in(&b, &in_b, &working, "hold b", None, CancellationToken::new());
    tokio::pin!(sibling);
    let model = within("the sibling's work", async {
        tokio::select! {
            end = &mut sibling => panic!("the sibling's turn ended early: {end:?}"),
            model = world.events.told("hold b") => model,
        }
    })
    .await;
    let server = world.agents.running(&b).expect("b's agent").connection.clone();
    let first = world.ask(&Surface::default(), "whoami", Turns::default()).await;
    assert!(completed_text(&first).starts_with("session=sess-2 "), "{first:?}");
    // The thread's session is let go of while it is idle, closed on the server: the next turn reopens it.
    world.agents.release_idle(&thread());
    drop(world.events.told("session/close sess-2").await);

    let (surface, stop) = (Surface::default(), CancellationToken::new());
    let whoami = json!({ "role": "user", "content": "whoami" });
    let stopped = world.serve_with(&surface, whoami, Some(held("sess-2")), Some("RULES"), "default", stop.clone(), Turns::default());
    tokio::pin!(stopped);
    let (id, reopen) = within("the held reopen", async {
        tokio::select! {
            end = &mut stopped => panic!("the turn ended before its reopen was answered: {end:?}"),
            held = world.events.after("held session/resume sess-2 ") => held,
        }
    })
    .await;
    stop.cancel();
    assert_eq!(within("the stopped turn", &mut stopped).await, TurnEnd::Interrupted);
    assert!(world.agents.running(&thread()).is_none(), "the stopped reopen left the thread a session");
    drop(world.events.told(&format!("$/cancel_request {id}")).await);
    // The idle session's farewell may still await its answer: only the reopen's own request is this turn's.
    let reopen_id: u64 = id.parse().expect("the reopen's request id");
    assert_eq!((server.waits_for(reopen_id), world.agents.shared_leases(&world.preset.id)), (false, Some(0)), "what the reopen left (waiter, leases)");

    // The agent reopens the session all the same: nobody holds it, and it is closed.
    drop(reopen);
    drop(world.events.told("session/close sess-2").await);
    assert!(!server.exited().is_cancelled(), "the server stays for the sibling's turn");
    drop(model);
    assert_eq!(completed_text(&within("the sibling's turn", &mut sibling).await), "working done");
}

/// A session the new server refuses to resume is opened anew, and the conversation is handed over as Mixdog's summary.
#[tokio::test]
async fn a_session_the_new_server_cannot_resume_is_opened_anew_with_the_conversations_summary() {
    let world = World::official(&[("FAKE_AGENT_FORGETS", "1")]);
    let input = || json!({ "role": "user", "content": "whoami" });
    let first = within("the first turn", world.serve(&Surface::default(), input(), None, "default", CancellationToken::new())).await;
    assert!(completed_text(&first).starts_with("session=sess-1 resumed=false"), "{first:?}");
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    server.kill();
    within("the server's exit", server.exited().cancelled()).await;

    let surface = Surface::default();
    let turns = Turns { summary: Some(Ok("## User\nearlier talk")), ..Turns::default() };
    let end =
        within("the next turn", world.serve_with(&surface, input(), Some(held("sess-1")), Some("RULES"), "default", CancellationToken::new(), turns)).await;
    let said = completed_text(&end);
    assert!(said.starts_with("session=sess-2 resumed=false") && said.contains("## User\nearlier talk"), "{end:?}");
    assert_eq!(surface.notices(), ["Antigravity could not reopen its earlier session: the conversation above was summarized for the new one."]);
    assert_eq!((world.logged("session/resume sess-1"), world.server_temps().len()), (1, 2), "{:?}", world.log());
}

/// A shared server that advertises no close keeps what it held for a session that left it until it exits. From the first
/// such leave it takes no session: the session it still serves goes on there, the sessions after go to a new server, and
/// it exits, by the end of its input and with nothing it unpacked left, once its last session leaves. Once no session is
/// held no server runs until the next turn starts one.
#[tokio::test]
async fn a_shared_server_runs_while_a_session_uses_it_and_closes_once_none_does() {
    let world = World::official_shared(&[]);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.cwd(), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(exists(&temp.join("_MEIfake")));

    // B leaves: A goes on on the server it opened on, and the next session opens on a new server.
    world.agents.release(&b);
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    assert_eq!(world.agents.running(&a).expect("a's agent").connection.handle(), server.handle(), "A is neither ended nor moved");
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=false"));
    let server2 = world.agents.running(&c).expect("c's agent").connection.clone();
    assert_ne!(server2.handle(), server.handle(), "the session after the leave is on a new server");
    assert!(!server.exited().is_cancelled(), "the first server serves A on");
    assert_eq!((world.logged("start acp"), world.logged("session/resume")), (2, 0), "{:?}", world.log());

    // A, the last session of the first server, leaves: that server exits as the end of its input ends it.
    world.agents.release(&a);
    within("the first server's exit", server.exited().cancelled()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 1);
    assert!(!exists(&temp), "{temp:?}");
    assert!(!server2.exited().is_cancelled(), "the second server serves C on");

    world.agents.release(&c);
    within("the second server's exit", server2.exited().cancelled()).await;
    assert_eq!(world.exit_of(server2.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 2);
    assert_eq!(world.logged("start acp"), 2, "no server starts while no session is held: {:?}", world.log());
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-1 resumed=false"));
    assert_eq!((world.server_temps().len(), world.logged("start acp")), (3, 3), "{:?}", world.log());
}

/// A shared server that advertises `session/close` stays the one server of its preset when a session leaves it: the
/// session is closed there, and the next one opens on it.
#[tokio::test]
async fn a_shared_server_that_closes_its_sessions_stays_the_one_server_when_a_session_leaves() {
    let world = World::build(&[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b, c) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"), ThreadId::from("sess_c"));
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1 "));
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-2 "));
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let starts = world.logged("start acp");

    world.agents.release(&b);
    drop(world.events.told("session/close sess-2").await);
    assert!(world.answer_in(&c, &world.cwd(), "whoami").await.starts_with("session=sess-3 "));
    assert_eq!(world.agents.running(&c).expect("c's agent").connection.handle(), server.handle(), "the next session opens on the same server");
    assert_eq!(world.logged("start acp"), starts, "no other server starts: {:?}", world.log());
    assert!(!server.exited().is_cancelled());
}

/// Each start of the server has a temporary folder of its own under `temp_dir` (outside `data_dir`), removed once it
/// exits however it ended; the daemon's start removes those that daemons gone since left behind (including pre-upgrade
/// leftovers under legacy `<data_dir>/tmp`), and keeps those of the daemon that runs.
#[tokio::test]
async fn each_server_start_has_its_own_temporary_folder_and_those_of_gone_daemons_are_swept() {
    let world = World::official(&[]);
    let tmp = world.dir.path().join("runtime-tmp");
    let data_dir = world.dir.path().join("acp-agents");
    let legacy_tmp = data_dir.join("tmp");
    let (gone, legacy_gone, own) = (tmp.join("pid-2000000000-3"), legacy_tmp.join("pid-2000000000-4"), tmp.join(format!("pid-{}-999999", std::process::id())));
    #[allow(clippy::disallowed_methods, reason = "a test leaves what daemons left behind")]
    {
        std::fs::create_dir_all(gone.join("_MEI123")).expect("a gone daemon's folder");
        std::fs::write(gone.join("_MEI123").join("python3.dll"), "unpacked").expect("its file");
        std::fs::create_dir_all(legacy_gone.join("_MEI456")).expect("a legacy gone daemon's folder");
        std::fs::write(legacy_gone.join("_MEI456").join("python3.dll"), "unpacked").expect("its legacy file");
        std::fs::create_dir_all(&own).expect("this daemon's folder");
    }
    // As the daemon's start sweeps them.
    within("the sweep", world.agents.sweep_leftovers()).await;
    assert!(!exists(&gone) && !exists(&legacy_gone) && exists(&own));
    world.answer_in(&thread(), &world.cwd(), "whoami").await;
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(temp.starts_with(&tmp), "server temp must live under temp_dir: {temp:?}");
    assert!(!temp.starts_with(&data_dir), "server temp must not live under data_dir: {temp:?}");
    assert!(temp.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with(&format!("pid-{}-", std::process::id()))), "{temp:?}");
    assert!(exists(&temp.join("_MEIfake")));
    // A server ended by force leaves nothing either.
    let server = world.agents.running(&thread()).expect("the session's agent").connection.clone();
    server.kill();
    within("the server's exit", server.exited().cancelled()).await;
    assert!(!exists(&temp), "{temp:?}");
}

/// The app's stop closes every shared server as the end of its input closes it, and nothing it unpacked is left.
#[tokio::test]
async fn the_apps_stop_closes_the_shared_server_and_leaves_nothing_it_unpacked() {
    let world = World::official_shared(&[]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let temp = world.server_temps().pop().expect("the server's temporary folder");
    assert!(exists(&temp.join("_MEIfake")));
    within("the stop", world.agents.shutdown()).await;
    assert_eq!(world.exit_of(server.handle()), Some(CLOSED), "closed by the end of its input");
    assert_eq!(world.logged("eof"), 1);
    assert!(!exists(&temp), "{temp:?}");
}

/// The CLI's preset starts a process of its own for each session, as before.
#[tokio::test]
async fn the_clis_sessions_each_run_in_a_process_of_their_own() {
    let world = World::new(&[]);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    assert!(world.answer_in(&a, &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    assert!(world.answer_in(&b, &world.cwd(), "whoami").await.starts_with("session=sess-1"));
    let (first, second) = (world.agents.running(&a).expect("a's agent"), world.agents.running(&b).expect("b's agent"));
    assert_ne!(first.connection.handle(), second.connection.handle());
    assert_eq!(world.logged("start acp"), 3, "the check's process and one per session");
    world.agents.release(&a);
    within("a's exit", first.connection.exited().cancelled()).await;
    assert!(!second.connection.exited().is_cancelled());
}

/// A route that moves to the other preset of the agent ends the thread's session on the one it leaves: on the shared
/// server only that session leaves it, and the server serves the others on.
#[tokio::test]
async fn a_route_moved_to_the_other_preset_takes_the_threads_session_off_the_shared_server_alone() {
    let world = World::of(&["antigravity", "antigravity-cli"], &[], |preset, _| preset.scope = mixdog_acp::preset::ProcessScope::Shared);
    let (a, b) = (ThreadId::from("sess_a"), ThreadId::from("sess_b"));
    world.answer_in(&a, &world.cwd(), "whoami").await;
    world.answer_in(&b, &world.folder("b"), "whoami").await;
    let server = world.agents.running(&a).expect("a's agent").connection.clone();
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = |provider: &str| json!({ "provider": provider, "model": "default" }).as_object().cloned().expect("a route");
    writer.set_route_state(&a, route("acp-antigravity"));
    assert!(world.agents.running(&a).is_some(), "a route change on the same preset keeps the session");
    writer.set_route_state(&a, route("acp-antigravity-cli"));
    assert!(world.agents.running(&a).is_none());
    let on_b = within("B's next turn", world.prompt_in(&b, &world.folder("b"), &Surface::default(), "whoami", Some("sess-2"), CancellationToken::new())).await;
    assert!(completed_text(&on_b).starts_with("session=sess-2 "), "{on_b:?}");
    assert_eq!(world.agents.running(&b).expect("b's agent").connection.handle(), server.handle(), "the server serves B on");
    assert_eq!((world.logged("eof"), world.logged("session/resume sess-2")), (0, 0), "{:?}", world.log());
}

/// A reply an agent's session began on its own is the route's of that session's preset: a wake served on the other preset
/// (the route moved meanwhile) shows nothing of it and starts no turn in the agent.
#[tokio::test]
async fn a_wake_on_another_presets_route_shows_nothing_of_the_reply() {
    let world = World::of(&["antigravity-cli", "antigravity"], &[], |preset, _| preset.quirks.runs_default = true);
    let official = world.presets[1].clone();
    within("the turn", world.prompt(&thread(), &Surface::default(), "background", None, CancellationToken::new())).await;
    world.wakes(1).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    let wake = json!({ "role": "user", "content": WAKE_TEXT, "meta": { "source": "task-notification" } });
    let turns = Arc::new(Turns::default());
    let request = TurnRequest {
        thread: thread(),
        cwd: world.cwd(),
        stored: None,
        rules: Some("RULES".into()),
        input: wake,
        conversation: turns.clone(),
        attachments: turns,
        last_context_tokens: None,
        context_window: None,
    };
    let surface = Surface::default();
    let end =
        within("the wake", mixdog_acp::runs::serve(&world.agents, &official, request, Arc::new(surface.clone()), world.context(CancellationToken::new())))
            .await;
    assert_eq!(end, TurnEnd::Completed { text: String::new(), stop_reason: None, tool_calls: 0 });
    assert!(surface.rows().is_empty(), "{:?}", surface.rows());
    assert!(session.woken(), "the reply waits for its own route's turn");
    assert_eq!(world.logged("session/prompt"), 1);
}
