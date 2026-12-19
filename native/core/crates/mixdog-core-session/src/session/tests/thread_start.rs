//! Starting threads: the route and tools a thread begins with, and the session a turn creates.

use super::*;

/// A turn is announced with the route it is admitted with: of two picks held before it starts, the later one, with its
/// applied effort and Fast, whatever the session ran before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_is_announced_with_the_pick_it_is_admitted_with() {
    use crate::session::thread_state::SessionThreads;
    use mixdog_agent::agent_tool::flow::seams::TurnListener;
    use mixdog_agent::agent_tool::flow::seams::TurnOutcome;
    use mixdog_agent::agent_tool::flow::seams::TurnSource;
    use mixdog_agent::agent_tool::flow::seams::TurnStart;
    use mixdog_core_ports::ports::threads::ThreadState;

    #[derive(Default)]
    struct Heard(Mutex<Vec<serde_json::Map<String, Value>>>);
    impl TurnListener for Heard {
        fn turn_started(&self, start: TurnStart) {
            self.0.lock().unwrap().push(start.route);
        }
        fn turn_settled(&self, _: TurnOutcome) {}
    }
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = SessionThreads::new(directory.clone());
    for model in ["held-b", "held-c"] {
        let pick = json!({ "provider": "p", "model": model, "effort": "high", "effectiveEffort": "medium", "fast": true });
        threads.patch_header(&handle.id, serde_json::Map::from_iter([("pendingRoute".to_owned(), pick)]), Vec::new()).await.expect("held");
    }
    let heard = Arc::new(Heard::default());
    let _watching = TurnSource::observe_session_turns(&*directory, handle.id.as_str(), heard.clone()).expect("a hosted session");
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!heard.0.lock().unwrap().is_empty()).then_some(())).await;
    let route = heard.0.lock().unwrap()[0].clone();
    assert_eq!(Value::Object(route), json!({ "provider": "p", "model": "held-c", "effort": "medium", "fast": true }));
}

/// The ports' header seam: `thread/header/patch` is one durable `meta` record and
/// `thread/header/read` answers the acked header; a connection may do neither.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_header_is_patched_and_read_through_the_ports_seam_only() {
    use crate::session::thread_state::SessionThreads;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = SessionThreads::new(directory.clone());
    let mut set = serde_json::Map::new();
    set.insert("pendingRoute".into(), json!({ "provider": "p", "model": "m" }));
    set.insert("title".into(), json!("held"));
    threads.patch_header(&handle.id, set, Vec::new()).await.expect("patch");
    let header = threads.header(&handle.id).await.expect("read");
    assert_eq!(header["pendingRoute"], json!({ "provider": "p", "model": "m" }));
    assert!(rig.store.records(&handle.id).into_iter().any(|(_, record)| matches!(
        record,
        mixdog_store::schema::record::Record::Meta(meta)
            if matches!(&meta.change, mixdog_store::schema::blob::Slot::Inline(c) if c.set.contains_key("pendingRoute"))
    )));
    threads.patch_header(&handle.id, serde_json::Map::new(), vec!["pendingRoute".into()]).await.expect("unset");
    let header = threads.header(&handle.id).await.expect("read");
    assert!(!header.contains_key("pendingRoute"));
    assert_eq!(header["title"], "held");

    for method in ["thread/header/patch", "thread/header/read"] {
        let refused = handle.request(request(method, json!({ "threadId": handle.id, "set": { "x": 1 } }), "op-x")).await;
        assert!(matches!(refused, Err(CoreError::InvalidParams { .. })), "{method}: {refused:?}");
    }
}

/// A header change no note carries (the compaction count of a compaction that shows nothing live: the `session` tool's
/// scheduled one, an agent session's) is in what `thread/read` answers once it is durable, as Node's rows read the live session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_change_no_note_carries_reaches_the_thread_read() {
    let rig = Rig::new();
    // The product's transcript: the summary reads the header's compaction count.
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(super::super::transcript::RecordTranscript::new());
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let read = || CoreRequest { method: Method("thread/read"), params: json!({ "threadId": handle.id }), op: None, ctx: CallContext::internal("test") };
    let Reply::Value(before) = handle.request(read()).await.expect("thread/read") else { panic!("thread/read answers a value") };
    assert_eq!(before["thread"]["compactCount"], json!(0));
    let params = json!({ "threadId": handle.id, "set": { "compaction": { "compactCount": 1, "lastStage": "manual" } }, "unset": [] });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("patched");
    let Reply::Value(after) = handle.request(read()).await.expect("thread/read") else { panic!("thread/read answers a value") };
    assert_eq!(after["thread"]["compactCount"], json!(1));
}

/// `HeaderUpdates`: an update runs on the thread's actor, on the header as it stands, so
/// concurrent updates and patches neither lose a write nor retry: twenty updates that each add one
/// to a counter they read leave twenty more, beside a patch made in between.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_header_update_is_computed_where_the_header_has_one_writer() {
    use crate::session::thread_state::SessionThreads;
    use mixdog_core_ports::ports::threads::HeaderUpdates;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let threads = Arc::new(SessionThreads::new(directory.clone()));
    let mut set = serde_json::Map::new();
    set.insert("skillCount".into(), json!(1));
    threads.patch_header(&handle.id, set, Vec::new()).await.expect("seed");
    let mut updates = tokio::task::JoinSet::new();
    for _ in 0..20 {
        let (threads, id) = (threads.clone(), handle.id.clone());
        updates.spawn(async move {
            threads
                .update_header(
                    &id,
                    Box::new(|header| {
                        let mut set = serde_json::Map::new();
                        set.insert("skillCount".into(), json!(header["skillCount"].as_u64().expect("count") + 1));
                        mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }
                    }),
                )
                .await
        });
    }
    let mut other = serde_json::Map::new();
    other.insert("title".into(), json!("held"));
    threads.patch_header(&handle.id, other, Vec::new()).await.expect("patch");
    while let Some(done) = updates.join_next().await {
        done.expect("joined").expect("updated");
    }
    let header = threads.header(&handle.id).await.expect("read");
    assert_eq!(header["skillCount"], json!(21));
    assert_eq!(header["title"], json!("held"));
    // A change that sets and unsets nothing writes nothing.
    let records = rig.store.records(&handle.id).len();
    threads
        .update_header(
            &handle.id,
            Box::new(|_| mixdog_store::schema::record::HeaderChange { set: serde_json::Map::new(), unset: Vec::new(), patch: Default::default() }),
        )
        .await
        .expect("empty");
    assert_eq!(rig.store.records(&handle.id).len(), records);
}

/// A new thread begins with the tool fields its seed gives the header, seeded under the id the
/// thread then has.
#[tokio::test(start_paused = true)]
async fn a_started_thread_begins_with_the_tools_its_seed_wrote() {
    use mixdog_store::schema::record::Header;
    struct Seeds(Mutex<Vec<ThreadId>>);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Seeds {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(thread.clone());
            let mut seeded = header.clone();
            seeded.insert("tools".into(), json!([{ "name": "read" }]));
            Ok(seeded)
        }
    }
    let rig = Rig::new();
    let seeds = Arc::new(Seeds(Mutex::default()));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_tools = seeds.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_with_session(&directory, json!({ "toolMode": "readonly" })).await;
    assert_eq!(lock(&seeds.0).as_slice(), [handle.id.clone()]);
    let header = handle.cell.header.load_full();
    assert_eq!(header["tools"], json!([{ "name": "read" }]));
    assert_eq!(header["toolSpec"], json!(["tools:readonly"]));
}

/// A session the service creates itself (`create_session`: a bot's task session, Mixy's heartbeat run) is seeded as a
/// started thread is, under the id it then has; a refused seed creates nothing and abandons the id it was given.
#[tokio::test(start_paused = true)]
async fn an_internal_session_begins_with_the_tools_its_seed_wrote() {
    use mixdog_store::schema::record::Header;
    #[derive(Default)]
    struct Seeds {
        refuse: std::sync::atomic::AtomicBool,
        seeded: Mutex<Vec<ThreadId>>,
        abandoned: Mutex<Vec<ThreadId>>,
    }
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Seeds {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.seeded).push(thread.clone());
            if self.refuse.load(std::sync::atomic::Ordering::SeqCst) {
                return Err("refused".to_owned());
            }
            let mut seeded = header.clone();
            seeded.insert("tools".into(), json!([{ "name": "read" }]));
            Ok(seeded)
        }
        fn abandon(&self, thread: &ThreadId) {
            lock(&self.abandoned).push(thread.clone());
        }
    }
    let rig = Rig::new();
    let seeds = Arc::new(Seeds::default());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_tools = seeds.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let id = directory.create_session(Header::new(), json!({})).await.expect("created");
    assert_eq!(lock(&seeds.seeded).as_slice(), [id.clone()]);
    assert_eq!(directory.handle(&id).expect("loaded").cell.header.load_full()["tools"], json!([{ "name": "read" }]));
    assert!(lock(&seeds.abandoned).is_empty(), "a created thread keeps what its seed opened");
    seeds.refuse.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(directory.create_session(Header::new(), json!({})).await.is_err());
    let refused = lock(&seeds.seeded).last().cloned().expect("seeded");
    assert_eq!(lock(&seeds.abandoned).as_slice(), [refused.clone()]);
    assert!(directory.stored_header(&refused).await.is_none(), "a refused seed creates nothing");
}

/// An imported conversation (`create_imported_session`) begins with the tools of the import's seed, which opens no MCP
/// scope, under the id it then has; it is never given the seed that opens one.
#[tokio::test(start_paused = true)]
async fn an_imported_session_begins_with_the_tools_of_the_imports_seed() {
    use mixdog_store::schema::record::Header;
    struct Seeds(Mutex<Vec<ThreadId>>);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Seeds {
        async fn seed(&self, _: &ThreadId, _: &Header) -> Result<Header, String> {
            Err("the seed that opens a scope".to_owned())
        }
        async fn seed_imported(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(thread.clone());
            let mut seeded = header.clone();
            seeded.insert("tools".into(), json!([{ "name": "read" }]));
            Ok(seeded)
        }
    }
    let rig = Rig::new();
    let seeds = Arc::new(Seeds(Mutex::default()));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_tools = seeds.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let id = directory.create_imported_session(Header::new(), json!({})).await.expect("created");
    assert_eq!(lock(&seeds.0).as_slice(), [id.clone()]);
    assert_eq!(directory.handle(&id).expect("loaded").cell.header.load_full()["tools"], json!([{ "name": "read" }]));
}

/// A thread's runtime boots on the route its header names (Node's `createRuntime({ provider, model })`, a resume's
/// `setRoute(resumedRoute)`): a session created on its creator's route (a task session, a delegated worker) before its
/// tools and prompt are composed, and a stored thread when it is opened for use.
#[tokio::test(start_paused = true)]
async fn a_thread_boots_on_its_headers_route_before_it_is_composed_and_when_it_is_opened() {
    use mixdog_store::schema::record::Header;
    type Steps = Arc<Mutex<Vec<Value>>>;
    struct Route(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Route {
        async fn adopt(&self, _: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            panic!("no thread is started")
        }
        async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            panic!("no thread is started")
        }
        async fn seat(&self, _: &ThreadId) -> Result<(), String> {
            panic!("no thread is started")
        }
        fn boot(&self, thread: &ThreadId, header: &Header) {
            lock(&self.0).push(json!(["boot", thread, header.get("model")]));
        }
    }
    struct Tools(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(json!(["seed", thread]));
            Ok(header.clone())
        }
        async fn seed_agent(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(json!(["seedAgent", thread]));
            Ok(header.clone())
        }
    }
    let rig = Rig::new();
    let steps: Steps = Arc::default();
    let directory_over = || {
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.new_route = Arc::new(Route(steps.clone()));
        deps.new_tools = Arc::new(Tools(steps.clone()));
        SessionDirectory::new(Arc::new(deps))
    };
    let directory = directory_over();
    let routed = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    let task = directory.create_session(routed.clone(), json!({})).await.expect("created");
    let worker = directory.create_agent_session(routed, json!({})).await.expect("created");
    assert_eq!(
        *lock(&steps),
        [json!(["boot", task, "harness-model"]), json!(["seed", task]), json!(["boot", worker, "harness-model"]), json!(["seedAgent", worker])]
    );
    // A restart opens the stored task session for use: its runtime boots on the route its record holds.
    lock(&steps).clear();
    let reopened = directory_over();
    reopened.open_handle(&task, &CallContext::internal("test")).await.expect("open");
    assert_eq!(*lock(&steps), [json!(["boot", task, "harness-model"])]);
}

/// A new thread's route is settled under its future id before its tools are composed, and seated on
/// it once it exists; a draft's route reaches the adoption as `configureDraft` sends it, a start with
/// no draft adopts the default.
#[tokio::test(start_paused = true)]
async fn a_started_thread_adopts_its_route_before_its_tools_and_seats_it_once_created() {
    use mixdog_store::schema::record::Header;
    type Steps = Arc<Mutex<Vec<Value>>>;
    struct Route(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Route {
        async fn adopt(&self, thread: &ThreadId, draft: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            lock(&self.0).push(json!(["adopt", thread, draft]));
            Ok(json!({ "provider": "custom-harness", "model": "harness-model", "preset": { "name": "Lead" } }).as_object().cloned().expect("route"))
        }
        async fn adopt_control(&self, thread: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            lock(&self.0).push(json!(["adoptControl", thread]));
            Ok(serde_json::Map::new())
        }
        async fn seat(&self, thread: &ThreadId) -> Result<(), String> {
            lock(&self.0).push(json!(["seat", thread]));
            Ok(())
        }
    }
    struct Tools(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(json!(["seed", thread]));
            // The seat writes `contextTokens: null` for a route with none; a created record omits it.
            let mut seeded = header.clone();
            seeded.insert("contextTokens".into(), Value::Null);
            Ok(seeded)
        }
    }
    let rig = Rig::new();
    let steps: Steps = Arc::default();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Route(steps.clone()));
    deps.new_tools = Arc::new(Tools(steps.clone()));
    let directory = SessionDirectory::new(Arc::new(deps));
    let started = |reply: Reply| match reply {
        Reply::Subscribe(started) => ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id")),
        Reply::Value(_) => panic!("thread/start subscribes"),
    };
    let draft = json!({ "route": { "provider": "custom-harness", "model": "harness-model", "fast": false } });
    let first = started(
        directory.request(request("thread/start", json!({ "opId": "op-draft", "kind": "task", "draft": draft }), "op-draft")).await.expect("thread/start"),
    );
    let pick = json!({ "provider": "custom-harness", "model": "harness-model", "fast": false });
    assert_eq!(*lock(&steps), [json!(["adopt", first, pick]), json!(["seed", first]), json!(["seat", first])]);
    let header = directory.handle(&first).expect("loaded").cell.header.load_full();
    assert_eq!(
        (header["presetName"].clone(), header["codexWireSessionId"].clone(), header["contextPercent"].clone()),
        (json!("Lead"), Value::Null, Value::Null)
    );
    assert!(!header.contains_key("contextTokens"), "a record without a window omits contextTokens");
    lock(&steps).clear();
    let second = started(directory.request(request("thread/start", json!({ "opId": "op-plain", "kind": "task" }), "op-plain")).await.expect("thread/start"));
    assert_eq!(*lock(&steps), [json!(["adopt", second, Value::Null]), json!(["seed", second]), json!(["seat", second])]);
}

/// A new conversation is created on the route its creation moved it to (a route out of quota left for the one its first
/// turn would take) before `thread/start` answers; the control session, created before any model is chosen, is not moved.
#[tokio::test(start_paused = true)]
async fn a_new_conversation_starts_on_the_route_its_creation_moved_it_to() {
    let rig = Rig::new();
    let (directory, runs) = starting_directory(&rig);
    let started = |reply: Reply| match reply {
        Reply::Subscribe(started) => ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id")),
        Reply::Value(_) => panic!("thread/start subscribes"),
    };
    let task = started(directory.request(request("thread/start", json!({ "opId": "op-task", "kind": "task" }), "op-task")).await.expect("thread/start"));
    assert_eq!(route_of(&directory, &task), (json!("fallback-provider"), json!("fallback-model")));
    let control =
        started(directory.request(request("thread/start", json!({ "opId": "op-control", "kind": "control" }), "op-control")).await.expect("thread/start"));
    assert_ne!(route_of(&directory, &control).1, json!("fallback-model"), "the control session keeps the route it was created on");
    assert_eq!(*lock(&runs.created), [task]);
}

/// An agent session an internal run creates stays on the route it was created on; it moves only once its creator starts
/// it on a ready route, as a spawned child is.
#[tokio::test(start_paused = true)]
async fn an_agent_session_moves_only_when_its_creator_starts_it_on_a_ready_route() {
    let rig = Rig::new();
    let (directory, runs) = starting_directory(&rig);
    let header = json!({ "cwd": "/ws", "agent": "worker", "owner": "agent", "provider": "primary-provider", "model": "primary-model" });
    let worker = directory.create_agent_session(header.as_object().cloned().expect("header"), json!({})).await.expect("created");
    assert_eq!(route_of(&directory, &worker), (json!("primary-provider"), json!("primary-model")), "an internal run's session stays");
    directory.start_on_ready_route(&worker).await;
    assert_eq!(route_of(&directory, &worker), (json!("fallback-provider"), json!("fallback-model")));
    assert_eq!(*lock(&runs.created), [worker]);
}

/// `inheritFrom` into a thread that has no session yet (the control session, started before any model was chosen) creates
/// that session first - the route the config now resolves to is readied and seated - and only then looks the source up
/// (Node: `createCurrentSession('inherit')`, then "session ... was not found"); a thread that has its session is left as it is.
#[tokio::test(start_paused = true)]
async fn an_inherit_creates_the_heirs_session_before_the_source_is_looked_up() {
    type Steps = Arc<Mutex<Vec<Value>>>;
    struct Route(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Route {
        async fn adopt(&self, thread: &ThreadId, draft: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            lock(&self.0).push(json!(["adopt", thread, draft]));
            Ok(serde_json::Map::new())
        }
        async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            panic!("an inherit starts no thread")
        }
        async fn seat(&self, thread: &ThreadId) -> Result<(), String> {
            lock(&self.0).push(json!(["seat", thread]));
            Ok(())
        }
    }
    let rig = Rig::new();
    let steps: Steps = Arc::default();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Route(steps.clone()));
    let directory = SessionDirectory::new(Arc::new(deps));
    let header = |value: Value| value.as_object().cloned().expect("header");
    directory.create_with_id(ThreadId::from("sess_control"), header(json!({ "cwd": "/ws" })), json!({})).await.expect("create");
    directory
        .create_with_id(ThreadId::from("sess_seated"), header(json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" })), json!({}))
        .await
        .expect("create");
    // A restart reads the same records: what has no session is still without one, and what has one still has it (a 1.4.5
    // record names its model, so it is a session).
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Route(steps.clone()));
    let reopened = SessionDirectory::new(Arc::new(deps));
    for (when, directory) in [("before a restart", &directory), ("after a restart", &reopened)] {
        for (heir, expected) in
            [("sess_control", vec![json!(["adopt", "sess_control", Value::Null]), json!(["seat", "sess_control"])]), ("sess_seated", Vec::new())]
        {
            // A request naming no source (empty or whitespace) is refused before the reservation is touched (`inheritFrom`
            // checks the source id first), the same way every time.
            lock(&steps).clear();
            for source in ["", " \t "] {
                let params = json!({ "threadId": source, "intoThreadId": heir, "opId": "op-inherit" });
                let refused = directory.request(request("thread/fork", params, "op-inherit")).await;
                assert!(matches!(refused, Err(CoreError::InvalidParams { .. })), "{when} {heir} source {source:?}: {refused:?}");
                assert!(lock(&steps).is_empty(), "{when} {heir}: a refused request seats nothing");
            }
            lock(&steps).clear();
            let params = json!({ "threadId": "harness-no-such-session", "intoThreadId": heir, "opId": "op-inherit" });
            let refused = directory.request(request("thread/fork", params, "op-inherit")).await;
            assert!(matches!(refused, Err(CoreError::ThreadNotFound { .. })), "{when} {heir}: {refused:?}");
            assert_eq!(*lock(&steps), expected, "{when} {heir}");
        }
    }
}

#[tokio::test(start_paused = true)]
async fn a_refused_carry_keeps_the_heirs_reference_set_and_takes_the_copy_mark_off() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let header = |value: Value| value.as_object().cloned().expect("header");
    for id in ["sess_source", "sess_heir"] {
        directory
            .create_with_id(ThreadId::from(id), header(json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" })), json!({}))
            .await
            .expect("create");
    }
    let params = json!({ "threadId": "sess_source", "intoThreadId": "sess_heir", "opId": "op-inherit" });
    let refused = directory.request(request("thread/fork", params, "op-inherit")).await;
    assert!(matches!(&refused, Err(CoreError::DomainError { message: Some(message), .. }) if message.contains("no conversation to carry")), "{refused:?}");
    let held = directory.stored_header(&ThreadId::from("sess_heir")).await.expect("heir header");
    assert!(held.get(mixdog_store::offload_sources::INHERITING).is_none() && held.get(mixdog_store::offload_sources::INHERITING_BOOT).is_none(), "{held:?}");
    assert!(mixdog_store::offload_sources::sources(&held).contains(&"sess_source".to_owned()), "the set stays: {held:?}");
}

/// A thread that has no session yet (the control session, started before any model was chosen) gets it from a turn
/// (`createCurrentSession('turn')`), and a route with no model refuses that turn as `prepareRoute` does; a thread that has
/// its session is not seated again.
#[tokio::test(start_paused = true)]
async fn a_turn_creates_the_session_of_a_thread_that_has_none() {
    type Steps = Arc<Mutex<Vec<Value>>>;
    struct Route(Steps, Result<(), String>);
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Route {
        async fn adopt(&self, thread: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            lock(&self.0).push(json!(["adopt", thread]));
            self.1.clone().map(|()| serde_json::Map::new())
        }
        async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            panic!("a turn starts no thread")
        }
        async fn seat(&self, thread: &ThreadId) -> Result<(), String> {
            lock(&self.0).push(json!(["seat", thread]));
            Ok(())
        }
    }
    let rig = Rig::new();
    let header = |value: Value| value.as_object().cloned().expect("header");
    async fn turn(directory: &SessionDirectory, id: &str) -> Result<Reply, CoreError> {
        let handle = directory.open_handle(&ThreadId::from(id), &CallContext::internal("test")).await.expect("open");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-turn", "input": { "prompt": "hi" } }), "op-turn")).await
    }
    let steps: Steps = Arc::default();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Route(steps.clone(), Err("No model selected. Choose a model with /model first.".to_owned())));
    let directory = SessionDirectory::new(Arc::new(deps));
    directory.create_with_id(ThreadId::from("sess_control"), header(json!({ "cwd": "/ws" })), json!({})).await.expect("create");
    directory
        .create_with_id(ThreadId::from("sess_seated"), header(json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" })), json!({}))
        .await
        .expect("create");
    let refused = turn(&directory, "sess_control").await.err().expect("no model, no turn");
    assert!(format!("{refused:?}").contains("No model selected. Choose a model with /model first."), "{refused:?}");
    assert_eq!(*lock(&steps), [json!(["adopt", "sess_control"])], "a refused route is not seated");
    lock(&steps).clear();
    turn(&directory, "sess_seated").await.expect("a thread with its session starts its turn");
    assert!(lock(&steps).is_empty(), "{:?}", lock(&steps));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Route(steps.clone(), Ok(())));
    let directory = SessionDirectory::new(Arc::new(deps));
    turn(&directory, "sess_control").await.expect("the turn starts");
    assert_eq!(*lock(&steps), [json!(["adopt", "sess_control"]), json!(["seat", "sess_control"])]);
}

/// `inheritToNewSession` carries before it persists the heir: a fork asked to compact whose compaction cannot run is
/// refused and leaves no copy of the conversation behind.
#[tokio::test(start_paused = true)]
async fn a_refused_compacting_fork_leaves_no_heir() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    let source = ThreadId::from("sess_source");
    directory.create_with_id(source.clone(), header, json!({})).await.expect("create the source");
    let handle = directory.open_handle(&source, &CallContext::internal("test")).await.expect("open");
    let rows = vec![json!({ "role": "user", "content": "work" }), json!({ "role": "assistant", "content": "done" })];
    let append = CoreRequest {
        method: mixdog_core_api::ids::Method("thread/inheritedRows/append"),
        params: json!({ "messages": rows }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    handle.request(append).await.expect("append");
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    *lock(&rig.inherit.budget) = Some(10_000);
    rig.compaction.heir_fails.store(true, std::sync::atomic::Ordering::SeqCst);
    let refused = directory.request(request("thread/fork", json!({ "threadId": "sess_source", "compact": true, "opId": "op-fork" }), "op-fork")).await;
    assert!(refused.is_err(), "{refused:?}");
    for id in directory.loaded_ids().into_iter().filter(|id| *id != source) {
        assert!(directory.stored_header(&id).await.is_none(), "the refused fork left {id:?}");
    }
}

/// `runtime.clear` answers false for a runtime with no session, which the host's reset turns into a refusal when it
/// rebuilds the prompt (`session-reset.mjs`: "The conversation could not be cleared."); a session clears.
#[tokio::test(start_paused = true)]
async fn a_rebuilding_clear_of_a_thread_with_no_session_is_refused() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let header = |value: Value| value.as_object().cloned().expect("header");
    directory.create_with_id(ThreadId::from("sess_control"), header(json!({ "cwd": "/ws" })), json!({})).await.expect("create");
    directory
        .create_with_id(ThreadId::from("sess_seated"), header(json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" })), json!({}))
        .await
        .expect("create");
    async fn clear(directory: &SessionDirectory, id: &str) -> Result<Reply, CoreError> {
        let handle = directory.open_handle(&ThreadId::from(id), &CallContext::internal("test")).await.expect("open");
        handle.request(request("thread/clear", json!({ "threadId": id, "opId": "op-clear", "rebuildPrompt": true }), "op-clear")).await
    }
    let refused = clear(&directory, "sess_control").await.err().expect("no session, no clear");
    assert!(format!("{refused:?}").contains("The conversation could not be cleared."), "{refused:?}");
    assert!(clear(&directory, "sess_seated").await.is_ok());
}

/// A route the adoption refuses (a default with no model, as Node's `prepareRoute` throws) fails
/// `thread/start` with that text and no code before anything else runs: no tools are composed and
/// no thread exists.
#[tokio::test(start_paused = true)]
async fn a_start_whose_route_is_refused_creates_no_thread() {
    use mixdog_store::schema::record::Header;
    struct Refuses;
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Refuses {
        async fn adopt(&self, _: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            Err("No model selected. Choose a model with /model first.".to_owned())
        }
        async fn adopt_control(&self, _: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            panic!("a task start never adopts the control route")
        }
        async fn seat(&self, _: &ThreadId) -> Result<(), String> {
            panic!("a refused route is never seated")
        }
    }
    struct Tools(Arc<Mutex<u32>>);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, _: &ThreadId, header: &Header) -> Result<Header, String> {
            *lock(&self.0) += 1;
            Ok(header.clone())
        }
    }
    let rig = Rig::new();
    let seeds = Arc::new(Mutex::new(0));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Refuses);
    deps.new_tools = Arc::new(Tools(seeds.clone()));
    let directory = SessionDirectory::new(Arc::new(deps));
    let refused = directory.request(request("thread/start", json!({ "opId": "op-none", "kind": "task" }), "op-none")).await.err().expect("refused");
    assert!(matches!(&refused, CoreError::DomainError { code: None, .. }), "Node throws a plain Error: {refused:?}");
    assert!(format!("{refused:?}").contains("No model selected. Choose a model with /model first."), "{refused:?}");
    assert_eq!(*lock(&seeds), 0);
    assert!(directory.loaded_ids().is_empty());
}

/// The desktop's control session is created before any model is chosen (Node's `ensureControlSession`; a turn is what
/// needs one): a `kind: "control"` start takes its route as it is, while a task start on the same route is refused.
#[tokio::test(start_paused = true)]
async fn a_control_start_needs_no_model_where_a_task_start_does() {
    use mixdog_store::schema::record::Header;
    type Steps = Arc<Mutex<Vec<Value>>>;
    struct Modelless(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadRoute for Modelless {
        async fn adopt(&self, _: &ThreadId, _: Option<&serde_json::Map<String, Value>>) -> Result<serde_json::Map<String, Value>, String> {
            Err("No provider models available. Open /providers to sign in, then /model to choose a model.".to_owned())
        }
        async fn adopt_control(&self, thread: &ThreadId) -> Result<serde_json::Map<String, Value>, String> {
            lock(&self.0).push(json!(["adoptControl", thread]));
            Ok(serde_json::Map::new())
        }
        async fn seat(&self, thread: &ThreadId) -> Result<(), String> {
            lock(&self.0).push(json!(["seat", thread]));
            Ok(())
        }
    }
    struct Tools(Steps);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.0).push(json!(["seed", thread]));
            Ok(header.clone())
        }
    }
    let rig = Rig::new();
    let steps: Steps = Arc::default();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_route = Arc::new(Modelless(steps.clone()));
    deps.new_tools = Arc::new(Tools(steps.clone()));
    let directory = SessionDirectory::new(Arc::new(deps));
    let refused =
        directory.request(request("thread/start", json!({ "opId": "op-task", "kind": "task" }), "op-task")).await.err().expect("a task needs a model");
    assert!(format!("{refused:?}").contains("No provider models available"), "{refused:?}");
    assert!(lock(&steps).is_empty());
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-control", "kind": "control" }), "op-control"))
        .await
        .expect("a control start needs no model");
    let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
    let control = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
    assert_eq!(*lock(&steps), [json!(["adoptControl", control]), json!(["seed", control]), json!(["seat", control])]);
}

/// A thread whose tools were seeded and that is then not created is abandoned exactly once, whichever
/// way `thread/start` ends: a failed `create`, a refused seed, a request cancelled mid-seed. A
/// thread that is created is not abandoned (what the seed opened for it lives until it closes).
#[tokio::test(start_paused = true)]
async fn a_seeded_thread_that_is_not_created_is_abandoned_once() {
    use mixdog_store::schema::record::Header;
    enum Mode {
        Seed,
        Refuse,
        Hang(Arc<tokio::sync::Notify>),
    }
    struct Tools {
        mode: Mutex<Mode>,
        seeded: Mutex<Vec<ThreadId>>,
        abandoned: Mutex<Vec<ThreadId>>,
    }
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
            lock(&self.seeded).push(thread.clone());
            let entered = match &*lock(&self.mode) {
                Mode::Seed => None,
                Mode::Refuse => return Err("refused".to_owned()),
                Mode::Hang(entered) => Some(entered.clone()),
            };
            if let Some(entered) = entered {
                entered.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(header.clone())
        }
        fn abandon(&self, thread: &ThreadId) {
            lock(&self.abandoned).push(thread.clone());
        }
    }
    let rig = Rig::new();
    let tools = Arc::new(Tools { mode: Mutex::new(Mode::Seed), seeded: Mutex::default(), abandoned: Mutex::default() });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_tools = tools.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let start = |op: &'static str| {
        let directory = directory.clone();
        async move { directory.request(request("thread/start", json!({ "opId": op, "kind": "task" }), op)).await }
    };
    let abandoned_as_seeded = |count: usize| {
        let (seeded, abandoned) = (lock(&tools.seeded).clone(), lock(&tools.abandoned).clone());
        assert_eq!(abandoned.len(), count, "{abandoned:?}");
        assert_eq!(abandoned, seeded[..count], "each abandoned thread is the one that was seeded");
    };

    // `create` fails (the first commit of the new log is rolled back).
    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    assert!(start("op-create").await.is_err());
    abandoned_as_seeded(1);
    // The seed itself is refused.
    *lock(&tools.mode) = Mode::Refuse;
    assert!(start("op-refused").await.is_err());
    abandoned_as_seeded(2);
    // The request is cancelled while the seed runs.
    let entered = Arc::new(tokio::sync::Notify::new());
    *lock(&tools.mode) = Mode::Hang(entered.clone());
    let task = tokio::spawn(start("op-cancelled"));
    entered.notified().await;
    task.abort();
    assert!(task.await.is_err(), "the request was cancelled");
    abandoned_as_seeded(3);
    // A thread that is created is not abandoned.
    *lock(&tools.mode) = Mode::Seed;
    assert!(start("op-created").await.is_ok());
    assert_eq!(lock(&tools.seeded).len(), 4);
    abandoned_as_seeded(3);
    assert_eq!(directory.loaded_ids().len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_start_cancelled_after_the_thread_is_published_leaves_its_scope_to_the_actor() {
    use mixdog_store::schema::record::Header;
    struct Tools(Mutex<Vec<ThreadId>>, tokio::sync::Notify);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, _: &ThreadId, header: &Header) -> Result<Header, String> {
            Ok(header.clone())
        }
        fn abandon(&self, thread: &ThreadId) {
            lock(&self.0).push(thread.clone());
            self.1.notify_waiters();
        }
    }
    let rig = Rig::new();
    let tools = Arc::new(Tools(Mutex::default(), tokio::sync::Notify::new()));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_tools = tools.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let cancelled_in_the_window = |op: &'static str| {
        let (arrived, go) = (Arc::new(tokio::sync::Notify::new()), std::sync::mpsc::channel());
        *lock(&rig.store.create_gate) = Some((arrived.clone(), go.1));
        let directory = directory.clone();
        let task = tokio::spawn(async move { directory.request(request("thread/start", json!({ "opId": op, "kind": "task" }), op)).await });
        async move {
            // The actor is published and its `session` record is at the store, unacknowledged.
            arrived.notified().await;
            task.abort();
            assert!(task.await.is_err(), "the request was cancelled");
            go.0
        }
    };

    let release = cancelled_in_the_window("op-window").await;
    assert!(lock(&tools.0).is_empty(), "the cancelled caller released nothing");
    let id = directory.loaded_ids().pop().expect("the published thread");
    release.send(()).expect("lane waits");
    eventually_on!(&[&rig.store.committed], || (rig.store.records(&id).len() == 1).then_some(())).await;
    let handle = directory.handle(&id).expect("loaded");
    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({ "threadId": id, "set": {}, "unset": [] }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("the created thread answers");
    assert!(lock(&tools.0).is_empty(), "a thread that was created keeps its scope");

    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    let release = cancelled_in_the_window("op-failed").await;
    let failed = directory.loaded_ids().into_iter().find(|loaded| *loaded != id).expect("the second published thread");
    release.send(()).expect("lane waits");
    let abandoned = eventually_on!(&[&tools.1], || Some(lock(&tools.0).clone()).filter(|abandoned| !abandoned.is_empty())).await;
    assert_eq!(abandoned, [failed], "the actor abandons the seed of a thread whose first record failed");
}
