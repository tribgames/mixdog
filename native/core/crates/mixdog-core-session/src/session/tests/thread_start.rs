//! Starting threads: the route and tools a thread begins with, and the session a turn creates.

use super::*;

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

/// A conversation carried into a thread that was there before comes with its notices and what they told: the thread's next turn
/// tells its own settings, workflow and folder where they are others.
#[tokio::test(start_paused = true)]
async fn a_carry_into_a_standing_thread_brings_what_its_rows_told() {
    use crate::session::reminders::{workflow_notice, workspace_notice};
    use mixdog_core_prompt::prompt::notice::{OwnedSections, acknowledge_pending, note_told, snapshot_pending, stage_prompt_settings_notice};

    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let skills = |skills: &str| OwnedSections { skills: skills.into(), ..OwnedSections::default() };
    let own = skills("- tidy: x\n- pdf: z");
    let header = |cwd: &str, workflow: &str, sections: &OwnedSections| {
        let route = json!({ "cwd": cwd, "provider": "custom-harness", "model": "harness-model", "workflow": { "id": workflow, "name": workflow } });
        let mut header = route.as_object().cloned().expect("header");
        header.insert("promptSettings".into(), sections.record());
        header
    };
    let mut told = header("/moved", "beta", &skills("- tidy: x"));
    stage_prompt_settings_notice(&mut told, &skills("- tidy: x\n- docx: y"), 1);
    let (revision, notice) = snapshot_pending(&told).expect("staged");
    assert!(acknowledge_pending(&mut told, revision));
    note_told(&mut told, ["workflow", "workspace"]);
    directory.create_with_id(ThreadId::from("sess_source"), told, json!({})).await.expect("create");
    directory.create_with_id(ThreadId::from("sess_heir"), header("/ws", "alpha", &own), json!({})).await.expect("create");
    let row = mixdog_core_prompt::prompt::notice::carry_reminders(&json!({ "role": "user", "content": "go" }), &notice, None, Some(revision)).unwrap();
    let source = directory.open_handle(&ThreadId::from("sess_source"), &CallContext::internal("test")).await.expect("open");
    let append = CoreRequest {
        method: Method("thread/inheritedRows/append"),
        params: json!({ "messages": [row, { "role": "assistant", "content": "done" }], "set": {}, "unset": [], "conversationRows": 0 }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    source.request(append).await.expect("the source's rows");
    let params = json!({ "threadId": "sess_source", "intoThreadId": "sess_heir", "opId": "op-inherit" });
    directory.request(request("thread/fork", params, "op-inherit")).await.expect("carried");
    let heir = directory.open_handle(&ThreadId::from("sess_heir"), &CallContext::internal("test")).await.expect("open");
    let rows = directory.model_context(&ThreadId::from("sess_heir")).read().await.expect("context");
    assert!(rows[0].1["content"].as_str().is_some_and(|text| text.contains("Added: docx")), "{rows:?}");
    let mut held = heir.live_header().header().as_ref().clone();
    assert!(workflow_notice(&held).is_some_and(|notice| notice.content.contains("now runs the alpha workflow")));
    assert!(workspace_notice(&held).is_some_and(|notice| notice.content.contains("The working folder is now /ws.")));
    stage_prompt_settings_notice(&mut held, &own, 2);
    let (_, notice) = snapshot_pending(&held).expect("the heir's own");
    assert!(notice.contains("Added: pdf") && notice.contains("Removed: docx"), "{notice}");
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
