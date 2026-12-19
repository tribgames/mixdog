//! Routes and models on an agent, and the files it reads and writes.

use super::*;

#[tokio::test]
async fn a_route_on_an_agent_is_saved_as_a_providers_and_picked_only_while_the_agent_can_run() {
    let world = World::new(&[("FAKE_AGENT_SIGNED_OUT", "1")]);
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let config = serde_json::Map::new();
    // Signed out: a route saved on the agent is still the agent's, and picking it now is refused with its state.
    assert_eq!(world.checked().await["state"], "signedOut");
    assert!(facts.is_known("acp-antigravity-cli", &config));
    let refused = facts.ensure_ready(&config, "acp-antigravity-cli").await.expect_err("a signed-out agent was picked");
    assert!(refused.contains("Antigravity"), "{refused}");

    let world = World::new(&[]);
    world.checked().await;
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    assert!(facts.is_known("acp-antigravity-cli", &config));
    assert_eq!(facts.ensure_ready(&config, "acp-antigravity-cli").await, Ok(()));
    assert!(!facts.fast_capable("acp-antigravity-cli", &Value::Null, None, &Value::Null) && facts.fast_capable("openai", &Value::Null, None, &Value::Null));
    // No row of the agent is marked for a session alone: it is saved wherever a provider's model is.
    assert!(world.agents.picker_rows().iter().all(|row| row.get("sessionOnly").is_none()));
}

#[tokio::test]
async fn route_facts_refuses_an_out_of_scope_agent_model_during_readiness() {
    let world = World::build(&[], |preset, _| {
        preset.quirks.model_scope = mixdog_acp::preset::ModelScope::OnlyPrefixes(vec!["gem-".into()]);
        preset.quirks.runs_default = false;
    });
    world.checked().await;
    let facts = AgentRouteFacts { inner: Arc::new(AnyCatalog), agents: world.agents.clone() };
    let config = serde_json::Map::new();
    let refused =
        facts.ensure_route_ready(&config, "acp-antigravity-cli", "claude-opus-5-5").await.expect_err("out-of-scope model must be refused during readiness");
    assert!(refused.contains("claude-opus-5-5"), "{refused}");
    assert!(facts.ensure_route_ready(&config, "acp-antigravity-cli", "").await.is_err());
    assert_eq!(facts.ensure_route_ready(&config, "acp-antigravity-cli", "gem-pro").await, Ok(()));
}

/// The settings value names the plan the agent reports for the signed-in account, and the agent is signed out with
/// the protocol's `logout`: its running session ends and it reads signed out until a sign-in.
#[tokio::test]
async fn an_agent_tells_its_accounts_plan_and_is_signed_out_with_the_protocols_logout() {
    let world = World::new(&[("FAKE_AGENT_PLAN", "Google AI Ultra")]);
    let agent = world.checked().await;
    assert_eq!((&agent["state"], &agent["plan"], &agent["canSignOut"]), (&json!("ready"), &json!("Google AI Ultra"), &json!(true)));
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(matches!(end, TurnEnd::Completed { .. }));
    assert!(world.agents.running(&thread()).is_some());

    assert_eq!(within("the sign-out", world.agents.sign_out(&world.preset)).await, Ok(()));
    assert_eq!(world.logged("logout"), 1);
    assert!(world.agents.running(&thread()).is_none(), "a session that ran under the account outlived its sign-out");
    let agent = world.agents.status()["agents"][0].clone();
    assert_eq!((&agent["state"], &agent["plan"], &agent["canSignOut"]), (&json!("signedOut"), &Value::Null, &json!(false)));
    // Signed out, there is nothing to sign out of.
    assert!(within("the second sign-out", world.agents.sign_out(&world.preset)).await.is_err());

    // An agent that does not advertise the method is not asked for it.
    let fixed = World::new(&[("FAKE_AGENT_NO_LOGOUT", "1")]);
    assert_eq!(fixed.checked().await["canSignOut"], false);
    assert_eq!(within("the refused sign-out", fixed.agents.sign_out(&fixed.preset)).await, Err("Antigravity offers no sign-out.".to_owned()));
    assert_eq!(fixed.logged("logout"), 0);
}

/// A model the agent lists at several tiers is one row whose tiers are its efforts, as a provider's row states its
/// own, and a route's effort selects the agent's model id that is run.
#[tokio::test]
async fn a_model_the_agent_lists_at_several_tiers_is_one_row_and_the_routes_effort_picks_what_is_run() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    let agent = world.checked().await;
    assert_eq!(agent["models"], json!([{ "id": "gem", "name": "Gem" }, { "id": "solo", "name": "Solo" }]));
    let rows = world.agents.picker_rows();
    let row = |id: &str| rows.iter().find(|row| row["id"] == id).cloned().expect("the model's row");
    assert_eq!(rows.iter().map(|row| row["id"].as_str().unwrap()).collect::<Vec<_>>(), ["gem", "solo"]);
    let gem = row("gem");
    assert_eq!((&gem["display"], &gem["modelName"], gem.get("defaultEffort")), (&json!("Antigravity · Gem"), &json!("Gem"), None));
    assert_eq!(gem["effortOptions"].as_array().expect("efforts").iter().map(|item| item["value"].as_str().unwrap()).collect::<Vec<_>>(), ["low", "high"]);
    assert!(!gem["notApplicable"].as_array().unwrap().contains(&json!("effort")));
    // A model the agent lists once has no effort to choose.
    assert!(row("solo").get("effortOptions").is_none() && row("solo")["notApplicable"].as_array().unwrap().contains(&json!("effort")));
    // The row a route on the model resolves to is the picker's.
    assert_eq!(world.agents.model_row(&world.preset, "gem"), gem);

    let run = |effort: Option<&'static str>| {
        let turns = Arc::new(Turns::default());
        let input = json!({ "role": "user", "content": "whoami" });
        let request = TurnRequest {
            thread: thread(),
            cwd: world.cwd(),
            stored: None,
            rules: Some("RULES".to_owned()),
            input,
            conversation: turns.clone(),
            attachments: turns,
            last_context_tokens: None,
            context_window: None,
        };
        let context = TurnContext { model: "gem".to_owned(), effort: effort.map(str::to_owned), ..world.context(CancellationToken::new()) };
        mixdog_acp::runs::serve(&world.agents, &world.preset, request, Arc::new(Surface::default()), context)
    };
    let end = within("the turn at low", run(Some("low"))).await;
    assert!(completed_text(&end).contains(" model=gem-low "), "{end:?}");
    let end = within("the turn with no effort", run(None)).await;
    assert!(completed_text(&end).contains(" model=gem-high "), "{end:?}");
}

/// The model list's catalog half: no rows of its own.
struct NoCatalogRows;

#[async_trait]
impl mixdog_core_api::DomainService for NoCatalogRows {
    fn methods(&self) -> &'static [&'static str] {
        &["model/list"]
    }
    async fn call(&self, _: mixdog_core_api::CoreRequest) -> Result<mixdog_core_api::Reply, mixdog_core_api::CoreError> {
        Ok(mixdog_core_api::Reply::Value(json!({ "models": [] })))
    }
    fn notify(&self, _: mixdog_core_api::ids::Method, _: Value, _: mixdog_core_api::ids::ConnectionId) -> mixdog_core_api::service::Admit {
        mixdog_core_api::service::Admit::Accepted
    }
}

/// An agent's model rows carry the favourite and hidden marks saved for them, under a provider row's keys, and name
/// the model and its agent apart.
#[tokio::test]
async fn an_agents_model_rows_carry_the_marks_saved_for_them_as_a_providers_rows_do() {
    use mixdog_core_api::DomainService as _;
    let world = World::new(&[]);
    world.checked().await;
    let ids: Vec<String> = world.agents.picker_rows().iter().filter_map(|row| row["id"].as_str().map(str::to_owned)).collect();
    let (starred, hidden) = (ids[0].clone(), ids[1].clone());
    let saved = json!({ format!("acp-antigravity-cli/{starred}"): { "favorite": true }, format!("acp-antigravity-cli/{hidden}"): { "hidden": true } });
    let list = mixdog_acp::routes::AgentModelList {
        inner: Arc::new(NoCatalogRows),
        agents: world.agents.clone(),
        settings: Arc::new(move || saved.as_object().cloned().unwrap_or_default()),
    };
    let request = mixdog_core_api::CoreRequest {
        method: mixdog_core_api::ids::Method("model/list"),
        params: json!({}),
        op: None,
        ctx: mixdog_core_api::CallContext::internal("test"),
    };
    let mixdog_core_api::Reply::Value(read) = list.call(request).await.expect("the list") else { panic!("the list is a value") };
    let row = |id: &str| read["models"].as_array().expect("rows").iter().find(|row| row["id"] == id).cloned().expect("the model's row");
    assert_eq!((&row(&starred)["favorite"], &row(&starred)["savedHidden"]), (&json!(true), &Value::Null));
    assert_eq!((&row(&hidden)["favorite"], &row(&hidden)["savedHidden"]), (&Value::Null, &json!(true)));
    assert_eq!(row(&starred)["agentLabel"], "Antigravity");
    assert_eq!(row(&starred)["display"], format!("Antigravity · {}", row(&starred)["modelName"].as_str().expect("the model's own name")));
}

#[tokio::test]
async fn the_agent_reads_files_of_the_sessions_folder_and_no_others() {
    let world = World::new(&[]);
    let inside = world.dir.path().join("note.txt");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", inside.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "read:hello\nsecond line\n");
    // Outside by its name, by a step back out of the folder, and by a link inside the folder that leads out of it.
    let elsewhere = tempfile::tempdir().expect("another folder");
    #[allow(clippy::disallowed_methods, reason = "a test writes the file its agent must not read")]
    std::fs::write(elsewhere.path().join("secret.txt"), "not yours").expect("the outside file");
    let link = world.dir.path().join("link");
    link_folder(&link, elsewhere.path());
    let refused = [
        elsewhere.path().join("secret.txt"),
        world.dir.path().join("..").join(elsewhere.path().file_name().expect("the folder's name")).join("secret.txt"),
        link.join("secret.txt"),
    ];
    for outside in refused {
        let end =
            within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", outside.display()), None, CancellationToken::new())).await;
        assert!(completed_text(&end).starts_with("error:") && completed_text(&end).contains("outside the session's folder"), "{}: {end:?}", outside.display());
    }
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test makes the folder and the file its agent reads")]
async fn the_file_a_read_opens_is_the_resolved_place_that_was_checked() {
    let world = World::new(&[]);
    // A link inside the session's folder to another place inside it: allowed, and read where it leads.
    let real = world.dir.path().join("real");
    std::fs::create_dir(&real).expect("the folder");
    std::fs::write(real.join("inner.txt"), "through the link").expect("the file");
    let alias = world.dir.path().join("alias");
    link_folder(&alias, &real);
    let asked = alias.join("inner.txt");
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), &format!("read {}", asked.display()), None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "read:through the link");
    let resolved = std::fs::canonicalize(real.join("inner.txt")).expect("the resolved place");
    assert_eq!(*world.opened.lock().unwrap(), [resolved], "the read opened the place the check resolved, not the name the agent gave");
}

/// A turn's answer is the last text it committed, whichever row took it: a report the agent wrote ahead of a last call
/// of its own is what the turn ends with, as it is for a reply that ends on text.
#[tokio::test]
async fn a_report_written_ahead_of_the_agents_last_call_is_the_turns_answer() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = within("the turn", world.prompt(&thread(), &surface, "report", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "The report.");
    let rows = surface.rows();
    assert_eq!((&rows[0]["content"], &rows[0]["toolCalls"][0]["id"]), (&json!("The report."), &json!("turn-1.r1")), "{rows:?}");
}

/// What an agent's reply streams is written to the turn's progress record as it arrives, ahead of the row that later
/// holds it, as the loop's run writes its own: a restart restores the reply streamed up to it.
#[tokio::test]
async fn an_agents_streamed_reply_is_written_to_the_turns_progress_record_ahead_of_its_row() {
    let world = World::new(&[]);
    let surface = Surface::default();
    let end = world.hang_until_stopped(&surface).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let events = surface.events();
    let drafted = events.iter().position(|event| matches!(event, Event::Draft(body) if body["text"] == "working")).expect("the reply was recorded");
    let row = events.iter().position(|event| matches!(event, Event::Commit(item) if item.body["content"] == "working")).expect("the reply's row");
    assert!(drafted < row, "the record is written ahead of the row: {events:?}");
}

#[tokio::test]
async fn a_call_whose_row_the_session_did_not_take_is_given_no_result() {
    let world = World::new(&[]);
    let surface = Surface::default();
    surface.0.refuses_calls.store(true, Ordering::SeqCst);
    let end = within("the turn", world.prompt(&thread(), &surface, "hang", None, CancellationToken::new())).await;
    assert!(
        matches!(end, TurnEnd::Failed { notice: Some(ref notice), .. } if notice.code == "acp-save-failed"),
        "a refused mid-stream call commit surfaces acp-save-failed: {end:?}"
    );
    // The call's row was never stored, so the turn's end closes no call: a result would name a call that is not there.
    let rows = surface.rows();
    assert!(rows.iter().all(|row| row["role"] != "tool"), "{rows:?}");
}

#[tokio::test]
async fn a_session_that_leaves_the_agents_route_ends_the_agents_process_without_a_turn() {
    let world = World::new(&[]);
    within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    let writer = AgentRouteWriter { inner: Arc::new(Routes::default()), agents: world.agents.clone() };
    let route = |provider: &str| json!({ "provider": provider, "model": "default" }).as_object().cloned().expect("a route");

    // A route change that stays on the agent keeps its process.
    writer.set_route_state(&thread(), route(&world.preset.provider));
    assert!(world.agents.running(&thread()).is_some());
    // One that leaves it ends the process there and then: no turn of the session runs after it.
    writer.set_route_state(&thread(), route("openai"));
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    assert_eq!(writer.route(&thread())["provider"], "openai", "the route is written as before");
}

#[tokio::test]
async fn an_agents_model_with_efforts_is_filled_from_its_row_without_the_providers_readiness() {
    let world = World::new(&[]);
    let (_dir, writer) = live_writer(&world).await;
    let route = json!({ "provider": world.preset.provider, "model": "gemini-4-neon", "effort": "high" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), route);
    let meta = json!({ "id": "gemini-4-neon", "provider": world.preset.provider, "reasoningLevels": ["low", "medium", "high"] });
    // The catalog behind the facts serves no agent and refuses to ready one: the route is filled from the agent's row.
    let filled = within("the refresh", writer.refresh_route_effort(&thread(), Some(meta), false, None))
        .await
        .expect("no provider is asked")
        .expect("the route is filled");
    assert_eq!(filled["effectiveEffort"], "high");
    assert_eq!(writer.route(&thread())["effectiveEffort"], "high", "the filled route is the session's");
}

/// A route the writer refreshes with no model row of its caller's (a resumed thread's `prepare_route`, a new task's
/// `ready_default` and the control session's `ready_control` refresh it so) takes the agent's own row, as a provider's
/// route takes the catalog's: a model the agent runs at several efforts has its effort fields filled, one it runs at
/// one has them empty, and the route's display is the row's either way.
#[tokio::test]
async fn a_route_refreshed_with_no_row_takes_the_agents_row_with_its_efforts_or_none() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"},{"modelId":"solo","name":"Solo"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;
    let route = |model: &str, effort: Option<&str>| {
        let mut route = json!({ "provider": world.preset.provider, "model": model }).as_object().cloned().expect("a route");
        if let Some(effort) = effort {
            route.insert("effort".to_owned(), json!(effort));
        }
        route
    };

    writer.set_route_state(&thread(), route("gem", Some("high")));
    let gem = within("the refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!((&gem["effectiveEffort"], &gem["modelDisplay"], &gem["fastCapable"]), (&json!("high"), &json!("Antigravity · Gem"), &json!(false)));
    let efforts: Vec<&str> = gem["effortOptions"].as_array().expect("the efforts").iter().filter_map(|item| item["value"].as_str()).collect();
    assert_eq!(efforts, ["low", "high"]);
    assert_eq!(writer.route(&thread()), gem, "the filled route is the session's");

    writer.set_route_state(&thread(), route("gem", None));
    let gem_default = within("the default refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!(gem_default["effectiveEffort"], "high");

    writer.set_route_state(&thread(), route("solo", None));
    let solo = within("the refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!((&solo["effortOptions"], &solo["effectiveEffort"]), (&json!([]), &Value::Null), "{solo:?}");
    assert_eq!((&solo["modelDisplay"], &solo["fastCapable"]), (&json!("Antigravity · Solo"), &json!(false)));
}

#[tokio::test]
async fn legacy_tier_pinned_acp_route_displays_and_runs_saved_tier_not_high() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-high","name":"Gem (High)"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;

    // Legacy saved route with tier embedded in model id and no separate effort.
    let legacy = json!({ "provider": world.preset.provider, "model": "gem-low" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), legacy);
    let refreshed = within("the legacy refresh", writer.refresh_route_effort(&thread(), None, true, None)).await.expect("refreshed").expect("written");
    assert_eq!(refreshed["effectiveEffort"], "low", "display must show the saved tier from the model id, not high");

    // End-to-end send path: whether the session header carries no effort or the refreshed effectiveEffort,
    // `agent_model` keeps the saved tier `gem-low`.
    let available = mixdog_acp::session::Models {
        available: vec![
            mixdog_acp::session::AgentModel { id: "gem-low".into(), name: "Gem (Low)".into() },
            mixdog_acp::session::AgentModel { id: "gem-high".into(), name: "Gem (High)".into() },
        ],
        current: Some("gem-high".into()),
        config_option: None,
    };
    let sent_from_refreshed = mixdog_acp::tiers::agent_model(&available, &world.preset.quirks.effort_tiers, "gem-low", refreshed["effectiveEffort"].as_str());
    assert_eq!(sent_from_refreshed, "gem-low", "refreshed effort passed to send path must keep saved tier");
    let sent_from_raw = mixdog_acp::tiers::agent_model(&available, &world.preset.quirks.effort_tiers, "gem-low", None);
    assert_eq!(sent_from_raw, "gem-low", "raw header without effort must keep saved tier");
}

#[tokio::test]
async fn acp_turn_on_bare_tiered_model_honors_provider_effort_matching_route_state() {
    let models = r#"[{"modelId":"gem-low","name":"Gem (Low)"},{"modelId":"gem-medium","name":"Gem (Medium)"},{"modelId":"gem-high","name":"Gem (High)"}]"#;
    let world = World::new(&[("FAKE_AGENT_MODELS", models)]);
    world.checked().await;
    let provider = world.preset.provider.clone();
    world.agents.bind_provider_effort(Arc::new(move |p| (p == provider).then(|| "low".to_owned())));
    let available = mixdog_acp::session::Models {
        available: vec![
            mixdog_acp::session::AgentModel { id: "gem-low".into(), name: "Gem (Low)".into() },
            mixdog_acp::session::AgentModel { id: "gem-medium".into(), name: "Gem (Medium)".into() },
            mixdog_acp::session::AgentModel { id: "gem-high".into(), name: "Gem (High)".into() },
        ],
        current: Some("gem-high".into()),
        config_option: None,
    };
    let sent = mixdog_acp::tiers::agent_model_for(
        &available,
        &world.preset.quirks.effort_tiers,
        "gem",
        None,
        world.agents.provider_effort(&world.preset.provider).as_deref(),
    );
    assert_eq!(sent, "gem-low", "bare tiered model with provider reasoningEffort=low must run -low");

    let config = json!({
        "providers": { world.preset.provider.clone(): { "reasoningEffort": "low" } }
    })
    .as_object()
    .cloned()
    .unwrap();
    let meta = world.agents.model_row(&world.preset, "gem");
    let target = json!({ "provider": world.preset.provider, "model": "gem" }).as_object().cloned().unwrap();
    let refreshed =
        mixdog_ai::service::admin_route::refresh_route_fields(&config, &target, Some(&meta), &world.preset.provider, None, &|_, _, _, _| false, &|_, _| None);
    assert_eq!(refreshed["effectiveEffort"], json!("low"), "route state and ACP turn must both resolve to low");
}

/// A refresh whose lease names a session generation that has moved on writes nothing over the newer session.
#[tokio::test]
async fn a_refresh_under_a_stale_lease_writes_nothing() {
    let world = World::new(&[]);
    world.checked().await;
    let (_dir, writer) = live_writer(&world).await;
    let route = json!({ "provider": world.preset.provider, "model": "default" }).as_object().cloned().expect("a route");
    writer.set_route_state(&thread(), route.clone());
    let moved = writer.generation(&thread()) + 1;
    writer.session.generation.store(moved, Ordering::SeqCst);
    let refreshed = within("the refresh", writer.refresh_route_effort(&thread(), None, false, Some(moved - 1))).await.expect("refreshed");
    assert_eq!(refreshed, None);
    assert_eq!(writer.route(&thread()), route, "the newer session's route stands");
}

/// An import makes its sessions on the Lead route: one an agent serves is a route as a provider's is, readied as the
/// agent is, though no provider of the catalog's is configured.
#[tokio::test]
async fn an_import_prepares_its_sessions_on_a_lead_route_only_an_agent_serves() {
    let world = World::new(&[]);
    world.checked().await;
    let lead = json!({ "id": "lead", "name": "Lead", "provider": world.preset.provider, "model": "default" });
    let (_dir, config) = config_of(json!({ "default": "lead", "presets": [lead] })).await;
    let routes = mixdog_core_domains::domains::ai_admin::chain::CatalogRouteContext {
        config,
        facts: Arc::new(AgentRouteFacts { inner: Arc::new(Unserved), agents: world.agents.clone() }),
    };
    assert_eq!(within("the preparation", mixdog_core_session::session::import_sessions::prepare_lead_route(&routes)).await, Ok(()));
}

/// The config of a profile whose agent section, in its memory form, is `agent`; the directory holds its file.
async fn config_of(agent: Value) -> (tempfile::TempDir, mixdog_core_config::config::Config) {
    let dir = tempfile::tempdir().expect("temp dir");
    let path = dir.path().join("mixdog-config.json");
    let file = mixdog_core_config::config::agent_routes::stored_file_of(&agent);
    #[allow(clippy::disallowed_methods, reason = "a test writes the config file it opens")]
    std::fs::write(&path, serde_json::to_vec(&file).expect("the file")).expect("the config file");
    let tokens = mixdog_rt::testing::tokens();
    let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) =
        mixdog_core_config::config::Config::open(path, Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.expect("the config");
    (dir, config)
}

/// The writer the composition builds: the live route writer over the facts that know the agents, whose catalog serves
/// no agent (as the PC's catalog serves none).
async fn live_writer(world: &World) -> (tempfile::TempDir, LiveWriter) {
    let (dir, config) = config_of(json!({})).await;
    let cell = Arc::new(Cell::default());
    let session = Arc::new(Generations::default());
    let writer = mixdog_core_ports::ports::route_write::LiveRouteWriter {
        cell: cell.clone(),
        session: session.clone(),
        config,
        facts: Arc::new(AgentRouteFacts { inner: Arc::new(Unserved), agents: world.agents.clone() }),
        usage: Arc::new(NoUsage),
    };
    let writer = AgentRouteWriter { inner: Arc::new(writer), agents: world.agents.clone() };
    (dir, LiveWriter { writer, session })
}

/// The route writer and the session generation its leases are read from.
struct LiveWriter {
    writer: AgentRouteWriter,
    session: Arc<Generations>,
}

impl std::ops::Deref for LiveWriter {
    type Target = AgentRouteWriter;
    fn deref(&self) -> &AgentRouteWriter {
        &self.writer
    }
}

/// The route cell of the one thread, with its route generation.
#[derive(Default)]
struct Cell {
    route: Mutex<Route>,
    generation: std::sync::atomic::AtomicU64,
}

impl mixdog_core_ports::ports::route::LiveRoute for Cell {
    fn route(&self, _: &ThreadId) -> Route {
        self.route.lock().unwrap().clone()
    }
    fn adopt_held(&self, _: &ThreadId, _: &Route) {
        unreachable!("no held route is adopted")
    }
}

impl mixdog_core_ports::ports::route_write::RouteCell for Cell {
    fn set_route_state(&self, _: &ThreadId, route: Route) {
        *self.route.lock().unwrap() = route;
        self.generation.fetch_add(1, Ordering::SeqCst);
    }
    fn route_generation(&self, _: &ThreadId) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
    fn boot(&self, _: &ThreadId, _: &Route) {}
}

/// The session generation of the one thread; nothing else of the session is asked by a refresh.
#[derive(Default)]
struct Generations {
    generation: std::sync::atomic::AtomicU64,
}

#[async_trait]
impl mixdog_core_ports::ports::route::RouteSession for Generations {
    fn generation(&self, _: &ThreadId) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
    async fn live_turn_messages(&self, _: &ThreadId) -> Result<Vec<Value>, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh reads no turn")
    }
    fn has_user_conversation(&self, _: &[Value]) -> bool {
        unreachable!("a refresh reads no conversation")
    }
    async fn update_route(&self, _: &ThreadId, _: Route, _: bool) -> Result<bool, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh updates no session")
    }
    async fn record_boundary(&self, _: &ThreadId, _: &str, _: Value) -> Result<bool, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh records no boundary")
    }
    async fn rebuild_tool_surface(&self, _: &ThreadId, _: &str) -> Result<(), mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh rebuilds no tool surface")
    }
    async fn owner_fallbacks(
        &self,
        _: &ThreadId,
        _: &mixdog_store::schema::record::Header,
        _: &str,
        _: &str,
    ) -> Result<Option<Vec<Value>>, mixdog_tools::orch::util::PortError> {
        unreachable!("a refresh reads no fallbacks")
    }
    fn write_statusline(&self, _: &ThreadId, _: &Route) {}
    fn invalidate_context_status(&self, _: &ThreadId) {}
}

struct NoUsage;

impl mixdog_core_ports::ports::route_write::StatuslineUsage for NoUsage {
    fn refresh(&self, _: &ThreadId, _: &Route) {}
}

/// The PC's catalog as it answers a provider id no family serves (an agent's): known to nobody, not readied, with a
/// bare placeholder row and nobody to send on it.
struct Unserved;

#[async_trait]
impl RouteFacts for Unserved {
    fn is_known(&self, _: &str, _: &serde_json::Map<String, Value>) -> bool {
        false
    }
    async fn ensure_ready(&self, _: &serde_json::Map<String, Value>, provider: &str) -> Result<(), String> {
        Err(format!("[provider] Failed to init \"{provider}\": unknown enabled provider: {provider}"))
    }
    fn model_meta(&self, provider: &str, model: &str) -> Value {
        json!({ "id": model, "provider": provider })
    }
    fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
        None
    }
    fn catalog_knows(&self, _: &str, _: &str) -> bool {
        false
    }
    fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
        false
    }
    fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
        false
    }
    async fn sender(
        &self,
        _: Option<&serde_json::Map<String, Value>>,
        provider: &str,
    ) -> Result<Option<mixdog_core_ports::ports::route_facts::RouteSender>, String> {
        Err(format!("unknown enabled provider: {provider}"))
    }
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test reads the folder the file is made in")]
async fn a_file_made_through_the_cores_file_service_appears_whole_and_one_already_there_is_kept() {
    let dir = tempfile::tempdir().expect("temp dir");
    let files = mixdog_acp::files::ServiceFiles {
        files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        lane: mixdog_rt::testing::tokens().interactive_io,
    };
    let path = AbsPath::new(dir.path().join("home/.agents/agents/mixdog/agent.md")).expect("an absolute temp dir");
    within("the first", files.create(path.clone(), "first".to_owned())).await.expect("made");
    within("the second", files.create(path.clone(), "second".to_owned())).await.expect("kept");
    assert_eq!(std::fs::read_to_string(path.as_path()).expect("the file"), "first");
    let left: Vec<_> =
        std::fs::read_dir(path.as_path().parent().expect("the folder")).expect("the folder").map(|entry| entry.expect("an entry").file_name()).collect();
    assert_eq!(left, ["agent.md"]);
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test makes the folder and the file its agent reads")]
async fn a_read_through_the_cores_file_service_opens_the_resolved_place() {
    // The resolved place is a verbatim path on Windows: the core's own file service is what is asked to open it.
    let dir = tempfile::tempdir().expect("temp dir");
    let real = dir.path().join("real");
    std::fs::create_dir(&real).expect("the folder");
    std::fs::write(real.join("inner.txt"), "through the link").expect("the file");
    let alias = dir.path().join("alias");
    link_folder(&alias, &real);
    let files = mixdog_acp::files::ServiceFiles {
        files: Arc::new(mixdog_workspace::localfs::LocalFileService::new()),
        lane: mixdog_rt::testing::tokens().interactive_io,
    };
    let cwd = AbsPath::new(dir.path()).expect("an absolute temp dir");

    let asked = json!({ "path": alias.join("inner.txt") });
    let read = within("the read", mixdog_acp::files::read_text_file(&files, &cwd, &asked)).await.unwrap_or_else(|error| panic!("{}", error.message));
    assert_eq!(read["content"], "through the link");
    // A place the links lead out of the folder is still outside it, whatever form the resolved place has.
    let outside = tempfile::tempdir().expect("temp dir");
    std::fs::write(outside.path().join("secret.txt"), "not the session's").expect("the file");
    let leak = dir.path().join("leak");
    link_folder(&leak, outside.path());
    let refused =
        within("the refusal", mixdog_acp::files::read_text_file(&files, &cwd, &json!({ "path": leak.join("secret.txt") }))).await.expect_err("outside");
    assert!(refused.message.contains("outside the session's folder"), "{}", refused.message);
}

#[tokio::test]
async fn a_turn_of_the_loop_ends_the_agents_process_and_forgets_the_agents_session() {
    let world = World::new(&[]);
    within("the agent's turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    let session = world.agents.running(&thread()).expect("the session's agent");
    // The turn's start left the session on a route of Mixdog's own (a pick held for the turn): the loop runs it.
    let header = json!({ "provider": "openai", mixdog_acp::runs::SESSION_KEY: { "agent": "antigravity-cli", "sessionId": "sess-1" } })
        .as_object()
        .cloned()
        .expect("a header");
    let change = mixdog_acp::runs::loop_turn(&world.agents, &thread(), &header).expect("the agent's session leaves the header");
    // (The turn starts once this change is saved: `run_host::factory::drive` fails the start on a write that fails.)
    assert_eq!(change.unset, [mixdog_acp::runs::SESSION_KEY]);
    within("the agent's exit", session.connection.exited().cancelled()).await;
    assert!(world.agents.running(&thread()).is_none());
    // A session that holds no agent session has nothing to forget.
    let plain = json!({ "provider": "openai" }).as_object().cloned().expect("a header");
    assert!(mixdog_acp::runs::loop_turn(&world.agents, &thread(), &plain).is_none());
}
