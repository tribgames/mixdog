//! Mixdog tools handed to the agent through the session's server, and calls that go on as tasks.

use super::*;
use mixdog_protocol::short_note::short_id;

#[tokio::test]
async fn the_agent_is_handed_the_sessions_tools_and_its_call_runs_in_the_session_as_that_tools_call() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    // The agent's listing is what the session's side lists, in its order, and no tool besides.
    let sent: Vec<String> = tools.definitions(&thread()).await.expect("the session's tools").into_iter().map(|tool| tool.name).collect();
    assert_eq!(completed_text(&end), format!("tools={}", sent.join(",")));
    // Nothing the agent has its own tool for is withheld: the agent reads Office files, lists and searches through Mixdog's.
    assert!(sent.iter().any(|name| name == "read"), "{sent:?}");
    assert!(!sent.iter().any(|name| name == DEFERRED_TOOL) && sent.ends_with(&["load_tool".to_owned(), "call_tool".to_owned()]), "{sent:?}");

    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool read {"path":"a.txt"}"#).await;
    let result = r#"read ran with {"path":"a.txt"}"#;
    assert_eq!(end, TurnEnd::Completed { text: format!("result:{result}"), stop_reason: Some("end_turn".into()), tool_calls: 1 });
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "read".to_owned(), json!({ "path": "a.txt" }))]);
    // The loop's own execution ran it: judged by the gate once and reported to the hooks once.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge read", "report read"]);
    // One card, Mixdog's own tool's: the agent's report of the same call is no second one.
    let rows = surface.rows();
    assert_eq!(rows.iter().map(|row| row["role"].as_str().unwrap_or_default()).collect::<Vec<_>>(), ["assistant", "tool", "assistant"], "{rows:?}");
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("read"), &json!({ "path": "a.txt" })));
    assert_eq!((&rows[1]["toolCallId"], &rows[1]["content"]), (&call["id"], &json!(result)));

    // The agent's system prompt ends with the word to prefer the session's tools.
    let end = within("the turn", world.prompt(&thread(), &Surface::default(), "whoami", None, CancellationToken::new())).await;
    assert!(completed_text(&end).contains(&format!("append=RULES\n\n{}", mixdog_acp::mcp::preference())), "{end:?}");
}

/// A turn of `text` on `world`'s agent, which runs the session's tools and reports its progress as the daemon's turns
/// do, on `clock`: each row it commits takes 1 s of the clock and each piece of the agent's text 500 ms, and nothing
/// else moves it but what the test does.
async fn timed_turn(world: &World, tools: &Tools, surface: &Surface, clock: &Arc<std::sync::atomic::AtomicI64>, text: &str) -> TurnEnd {
    surface.takes(clock, 1_000, 500);
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
    let read = clock.clone();
    let (progress, _) = tokio::sync::watch::channel(mixdog_core_run::run_host::progress::RunProgress::default());
    let context = TurnContext {
        now_ms: Arc::new(move || read.load(Ordering::SeqCst)),
        calls: Some(tools.calls(surface)),
        progress: Some(progress),
        ..world.context(CancellationToken::new())
    };
    mixdog_acp::turn::run(&session, Arc::new(surface.clone()), Ask::Prompt(vec![json!({ "type": "text", "text": text })]), context).await
}

/// The time the pieces of the agent's text took on [`timed_turn`]'s clock.
fn text_ms(surface: &Surface) -> u64 {
    500 * surface.events().iter().filter(|event| matches!(event, Event::Delta(_))).count() as u64
}

/// The agent waits on a call of a Mixdog tool from its receipt to the send of its answer: the lookup of the tool and the
/// commits of the call's row and of its result's are none of the agent's time. Here the agent calls at once, so its
/// time is its text's after the answer.
#[tokio::test]
async fn a_call_of_a_mixdog_tool_is_out_of_the_agents_time_from_its_receipt() {
    let (world, tools) = handing(&[]);
    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let end = within("the turn", timed_turn(&world, &tools, &surface, &clock, r#"tool read {"path":"a.txt"}"#)).await;
    assert!(completed_text(&end).starts_with("result:"), "{end:?}");
    assert_eq!(surface.usage().request_ms, text_ms(&surface), "the agent had the turn for its text alone");
}

/// A plan the agent tells is no call it waits on: its time goes on through the plan's row and the plan's write into the
/// session's step list, the turn's progress while that write runs included, to the call it makes 3 s after them. All
/// the turn ran before that call is the agent's, and its text after the call's answer.
#[tokio::test]
async fn a_plan_the_agent_tells_leaves_its_time_running_to_its_next_call() {
    let (world, tools) = handing(&[]);
    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let running = timed_turn(&world, &tools, &surface, &clock, r#"plantool read {"path":"a.txt"}"#);
    let works = async {
        let planned = world.events.told("planned").await;
        // The plan's write ended: its result's row is in.
        surface.until(|events| events.iter().any(|event| matches!(event, Event::Commit(item) if item.role.as_deref() == Some("tool")))).await;
        let called_at = clock.fetch_add(3_000, Ordering::SeqCst) + 3_000;
        drop(planned);
        called_at
    };
    let (end, called_at) = within("the turn", async { tokio::join!(running, works) }).await;
    assert!(completed_text(&end).starts_with("result:"), "{end:?}");
    assert_eq!(surface.usage().request_ms, called_at as u64 + text_ms(&surface), "the agent had the turn to its call, and for its text after it");
}

/// The same call made again of a Mixdog tool still running as a task is answered with that task, and the agent waits on
/// that answer from the call's receipt as on any other.
#[tokio::test]
async fn a_call_made_again_of_a_tool_still_running_is_out_of_the_agents_time_until_its_answer_is_sent() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let call = format!(r#"tool {SLOW} {{"step":1}}"#);
    let first = tools.prompt_past_the_deadline(&world, &Surface::default(), &call).await;
    assert!(completed_text(&first).contains(&format!(": {SLOW} running\n")), "the call goes on as a task: {first:?}");

    let (surface, clock) = (Surface::default(), Arc::new(std::sync::atomic::AtomicI64::new(0)));
    let again = within("the call made again", timed_turn(&world, &tools, &surface, &clock, &call)).await;
    let said = completed_text(&again);
    assert!(said.contains("still running as Mixdog background task"), "the answer names the running task: {said}");
    assert_eq!(surface.usage().request_ms, text_ms(&surface), "the agent had the turn for its text alone");
}

#[tokio::test]
async fn the_agents_prompt_is_appended_the_bridge_sessions_system_text_with_its_roster_and_bridge_section() {
    let (world, _tools) = handing(&[]);
    // A bridge session's system text as Mixdog composes it: the roster of its deferred tools, then how to reach them.
    let rules = "RULES\n\n---\n\n<available-deferred-tools>\n- browser: Browser.\n</available-deferred-tools>\n\n<tool-bridge>\nRun one with call_tool {name, arguments}.\n</tool-bridge>";
    let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some(rules.to_owned())).await.expect("the agent starts");
    let whoami = Ask::Prompt(vec![json!({ "type": "text", "text": "whoami" })]);
    let told = within("the turn", mixdog_acp::turn::run(&session, Arc::new(Surface::default()), whoami, world.context(CancellationToken::new()))).await;
    assert!(completed_text(&told).contains(&format!("append={rules}\n\n{} model=", mixdog_acp::mcp::preference())), "{told:?}");
}

#[tokio::test]
async fn a_deferred_tool_is_not_listed_and_runs_through_call_tool_as_a_direct_call_runs() {
    let (world, tools) = handing(&[]);
    let end = within("the listing", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    assert!(!completed_text(&end).contains(DEFERRED_TOOL), "{end:?}");

    let surface = Surface::default();
    let bridged = json!({ "name": DEFERRED_TOOL, "arguments": { "url": "x" } });
    let end = tools.prompt(&world, &surface, &format!("tool call_tool {bridged}")).await;
    // The tool ran once, with the arguments it was passed, and answered what a call of it answers.
    assert_eq!(completed_text(&end), r#"result:browser ran with {"url":"x"}"#);
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), DEFERRED_TOOL.to_owned(), json!({ "url": "x" }))]);
    // The loop projected the call onto its target: the gate judged the target once and the hooks heard of it once, and
    // neither heard of `call_tool`.
    assert_eq!(*tools.seen.lock().unwrap(), ["judge browser", "report browser"]);
    // The session shows the call the agent made: the bridge tool's, as a Mixdog bridge session shows it.
    let rows = surface.rows();
    let call = &rows[0]["toolCalls"][0];
    assert_eq!((&call["name"], &call["arguments"]), (&json!("call_tool"), &bridged), "{rows:?}");
    assert_eq!(rows[1]["content"], r#"browser ran with {"url":"x"}"#);

    // A directly defined tool called with the same arguments answers in the same form: the bridge added nothing to the outcome.
    let direct = tools.prompt(&world, &Surface::default(), r#"tool read {"url":"x"}"#).await;
    assert_eq!(completed_text(&direct), r#"result:read ran with {"url":"x"}"#);

    // The server lists no deferred tool, and a call of one by its own name is refused: the bridge is the way to it.
    let end = tools.prompt(&world, &Surface::default(), r#"tool browser {"url":"y"}"#).await;
    assert_eq!(completed_text(&end), "error:browser is not a tool of this session.");
    assert_eq!(tools.ran.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn load_tool_describes_a_deferred_tool_to_the_agent_and_runs_nothing() {
    let (world, tools) = handing(&[]);
    let end = tools.prompt(&world, &Surface::default(), r#"tool load_tool {"names":"browser"}"#).await;
    let described = completed_text(&end);
    assert!(described.starts_with("result:") && described.contains(DEFERRED_TOOL) && described.contains(&self::described(DEFERRED_TOOL)), "{described}");
    assert!(tools.ran.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_skills_instructions_come_back_to_the_agent_as_the_calls_result() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, r#"tool Skill {"name":"pdf"}"#).await;
    assert_eq!(completed_text(&end), "result:Skill pdf loaded\n<skill>\nDo the thing this way.\n</skill>");
    // The session's row of the call is the loop's tool message of it.
    let rows = surface.rows();
    assert_eq!((&rows[0]["toolCalls"][0]["name"], &rows[1]["content"]), (&json!("Skill"), &json!("Skill pdf loaded")), "{rows:?}");
}

#[tokio::test]
async fn a_handed_calls_card_shows_its_diff_and_its_images_reach_the_agent_as_images() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, "tool edit {}").await;
    assert_eq!(completed_text(&end), "result:edited");
    let rows = surface.rows();
    assert_eq!((&rows[1]["role"], &rows[1]["uiDiff"]), (&json!("tool"), &json!("@@ -1 +1 @@\n-one\n+two")), "{rows:?}");

    let end = tools.prompt(&world, &Surface::default(), "tool picture {}").await;
    assert_eq!(completed_text(&end), "result:a picture images=1");
}

#[tokio::test]
async fn a_file_backed_tool_image_reaches_an_image_capable_agent_and_omits_for_a_text_only_agent() {
    use mixdog_agent::offload::{ImageCompactor, ImageOutcome};

    struct StoredImages(Mutex<std::collections::HashMap<String, Vec<u8>>>);

    #[async_trait]
    impl ImageCompactor for StoredImages {
        async fn import_blob(&self, reference: &str) -> Option<(String, String)> {
            self.0.lock().unwrap().contains_key(reference).then(|| (reference.to_owned(), "image/png".to_owned()))
        }

        async fn compact(&self, data: &str, mime: &str) -> ImageOutcome {
            let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data).expect("valid base64");
            let reference = "d".repeat(64);
            self.0.lock().unwrap().insert(reference.clone(), bytes);
            ImageOutcome::Stored { reference, mime: mime.to_owned(), note: None }
        }
    }

    #[async_trait]
    impl Attachments for StoredImages {
        async fn bytes(&self, reference: &str) -> Option<Vec<u8>> {
            self.0.lock().unwrap().get(reference).cloned()
        }
    }

    let store = Arc::new(StoredImages(Mutex::default()));
    let run_picture = |world: World, store: Arc<StoredImages>| async move {
        let tools = Tools::new(world.processes.clone());
        world.agents.bind_tools(tools.clone());
        let surface = Surface::default();
        let tokens = mixdog_rt::testing::tokens();
        let calls = Arc::new(HandedCalls::new(HandedParts {
            tools: ToolSet::new(tools.set.clone()),
            tool_env: ToolEnv {
                thread_id: thread(),
                turn_id: TurnId::from("turn-1"),
                cwd: AbsPath::new(std::env::temp_dir()).expect("an absolute temp dir"),
                surface: SurfaceKind::Lead,
                io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
                approvals: Arc::new(Cards(surface.clone())),
                files: Arc::new(MockFileService::default()),
                processes: tools.processes.clone(),
                progress: Arc::new(MockProgress::default()),
                deadline_of: None,
                notify: None,
                review: None,
                background: None,
            },
            gate: Arc::new(Witness(tools.seen.clone())),
            hooks: Some(Arc::new(Witness(tools.seen.clone()))),
            guards: Arc::new(mixdog_agent::env::NoGuards),
            reuse: None,
            clock: Arc::new(Zero),
            observer: Arc::new(mixdog_agent::env::NullObserver),
            mcp: None,
            live_cwd: None,
            artifacts: None,
            images: Some(store.clone()),
            failures: None,
            repeat: Default::default(),
            cancel: CancellationToken::new(),
            signal: None,
            slot: None,
            asks: None,
            limits: None,
            hidden_agent: false,
            vision: None,
            reactions: None,
        }));
        let session = world.agents.session(&thread(), &world.preset, world.cwd(), None, Some("RULES".into())).await.expect("the agent starts");
        let context = TurnContext { calls: Some(calls), attachments: Some(store), ..world.context(CancellationToken::new()) };
        let end = within(
            "the turn",
            mixdog_acp::turn::run(&session, Arc::new(surface), Ask::Prompt(vec![json!({ "type": "text", "text": "tool picture {}" })]), context),
        )
        .await;
        completed_text(&end).to_owned()
    };

    // Image-capable agent receives the stored file-backed image as real MCP image content.
    let limit = mixdog_imaging::policy::IMAGE_TARGET_RAW_SIZE;
    let image_world = World::build(&[], |preset, _| preset.quirks.mcp_max_output_bytes = Some(limit));
    let seen = run_picture(image_world, store.clone()).await;
    assert_eq!(seen, "result:a picture images=1");

    // Agent advertising promptCapabilities.image = false receives no image block and a clear omission line.
    let no_image_world = World::build(&[("FAKE_AGENT_NO_IMAGES", "1")], |preset, _| preset.quirks.mcp_max_output_bytes = Some(limit));
    let omitted = run_picture(no_image_world, store).await;
    assert_eq!(omitted, format!("result:a picture\n{}", mixdog_acp::mcp::IMAGE_OMITTED_UNSUPPORTED));
}

#[tokio::test]
async fn a_stop_that_lands_while_a_calls_result_is_stored_still_leaves_the_call_its_result() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    let cancel = CancellationToken::new();
    // The turn's own surface refuses the result's row and the turn is stopped in that moment.
    *surface.0.stops_at_result.lock().unwrap() = Some(cancel.clone());
    let end = within("the turn", world.prompt_with(&thread(), &surface, "tool read {}", None, cancel, Some(tools.calls(&surface)))).await;
    assert_eq!(end, TurnEnd::Interrupted);
    let rows = surface.rows();
    let call = rows[0]["toolCalls"][0]["id"].clone();
    assert!(call.is_string() && rows.iter().any(|row| row["role"] == "tool" && row["toolCallId"] == call), "the stored call has no result: {rows:?}");
}

#[tokio::test]
async fn the_agents_own_plan_and_the_todo_tool_write_the_sessions_one_step_list() {
    let (world, tools) = handing(&[]);
    // The agent's own plan update is written into the session's list by the `todo` tool, as a call of that tool is.
    let surface = Surface::default();
    tools.prompt(&world, &surface, "stream").await;
    let plan = json!({ "op": "set", "items": [{ "content": "first", "status": "completed" }, { "content": "second", "status": "in_progress" }] });
    assert_eq!(*tools.ran.lock().unwrap(), [(thread(), "todo".to_owned(), plan.clone())]);
    let rows = surface.rows();
    let card = rows.iter().find_map(|row| row["toolCalls"].as_array()?.iter().find(|call| call["name"] == "todo")).expect("the plan's card");
    let row = rows.iter().find(|row| row["toolCallId"] == card["id"]).expect("the plan's result");
    assert_eq!((&card["arguments"], &row["content"]), (&plan, &json!(format!("todo ran with {plan}"))), "{rows:?}");

    // The tool itself, called by the agent, writes the same list: the newer of the two is what it shows.
    let next = json!({ "op": "set", "items": ["only"] });
    let end = tools.prompt(&world, &Surface::default(), &format!("tool todo {next}")).await;
    assert_eq!(completed_text(&end), format!("result:todo ran with {next}"));
    assert_eq!(tools.ran.lock().unwrap().last(), Some(&(thread(), "todo".to_owned(), next)));
}

#[tokio::test]
async fn a_handed_tools_approval_is_asked_on_the_sessions_card_and_a_refusal_reaches_the_agent() {
    let (world, tools) = handing(&[]);
    let surface = Surface::default();
    surface.0.answers.lock().unwrap().extend([decided(json!({ "approved": false })), decided(json!({ "approved": true }))]);
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert!(completed_text(&end).starts_with("error:"), "{end:?}");
    assert!(tools.ran.lock().unwrap().is_empty());
    let end = tools.prompt(&world, &surface, r#"tool shell {"command":"ls"}"#).await;
    assert_eq!(completed_text(&end), r#"result:shell ran with {"command":"ls"}"#);
    // The loop's approval wait asked on the session's card, for the call the card is of.
    let asks = surface.0.asks.lock().unwrap().clone();
    assert_eq!(asks.iter().map(|ask| ask.tool.as_deref()).collect::<Vec<_>>(), [Some("shell"), Some("shell")]);
    let rows = surface.rows();
    assert_eq!(asks[0].call_id.as_ref().map(|id| json!(id.as_str())), Some(rows[0]["toolCalls"][0]["id"].clone()), "{rows:?}");
    // The refused call has its card and its result as the approved one has.
    assert_eq!(cards(&surface), ["shell", "shell"]);
    assert_eq!(rows.iter().filter(|row| row["role"] == "tool").count(), 2, "{rows:?}");
}

/// A call of a Mixdog tool still running when the agent's deadline for it nears is answered before the deadline and goes
/// on as a background task of the session: the answer, which is also the call's row, names the task and the `task` tool,
/// and the turn ends while the call runs. The `task` tool lists the task as that tool's call. The same call made again
/// while it runs is answered with that task and not run again. Once the call ends its end is delivered to the session
/// as that tool's call, with its result, and the session's `task` tool gives that result.
#[tokio::test]
async fn a_call_still_running_near_the_agents_deadline_goes_on_as_a_task_whose_end_is_delivered_and_whose_result_the_task_tool_gives() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let call = format!(r#"tool {SLOW} {{"step":1}}"#);
    let end = tools.prompt_past_the_deadline(&world, &surface, &call).await;
    let told = completed_text(&end).strip_prefix("result:").expect("an answer that is no error").to_owned();
    let task = only_task(&tools);
    let kept = mixdog_acp::mcp::kept(SLOW, &task);
    assert_eq!(told, read_as(&kept, &task));
    let rows = surface.rows();
    assert_eq!((&rows[0]["toolCalls"][0]["name"], &rows[1]["role"], &rows[1]["content"]), (&json!(SLOW), &json!("tool"), &json!(kept)), "{rows:?}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task).expect("the session's task").status, "running");
    let listed = tools.prompt(&world, &Surface::default(), r#"tool task {"action":"list"}"#).await;
    assert!(completed_text(&listed).contains(&format!("\n- {} {SLOW} running", short_id(&task))), "{listed:?}");

    let again = tools.prompt(&world, &Surface::default(), &call).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again(SLOW, &task)));

    tools.release.add_permits(1);
    within("the call's end", tools.board.wait_terminal(&task)).await;
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == SLOW).count(), 1, "the call ran more than once");
    let delivered = within("the call's delivery", async {
        loop {
            if let Some(delivered) = tools.delivered.0.lock().unwrap().first().cloned() {
                return delivered;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    let (owner, surface, delivered_task, status, notification) = delivered;
    assert_eq!((owner, surface.as_str(), delivered_task.as_str(), status.as_str()), (thread(), "tool", task.as_str(), "completed"));
    assert!(notification.contains(&format!("<summary>Tool call \"{SLOW}\"</summary>")), "{notification}");
    assert!(notification.contains("<result>\nslow ended with {\"step\":1}\n</result>"), "{notification}");
    let end = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"read","task_id":"{task}"}}"#)).await;
    let got = completed_text(&end);
    assert!(got.starts_with(&format!("result:task {}: {SLOW} completed, ", short_id(&task))), "{got}");
    assert!(got.ends_with(r#"slow ended with {"step":1}"#), "{got}");
}

/// A generation that outlasts the agent's deadline for it goes on as one task whoever asks for that first, the agent's deadline
/// or, later, the tool's own wait: its end is delivered once, with its result, and a cancel of the task stops the generation.
#[tokio::test]
async fn a_generation_past_the_agents_deadline_is_one_task_with_one_notice_and_its_cancel_stops_it() {
    for cancels in [false, true] {
        let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
        let call = r#"tool media {"action":"generate","kind":"image","prompt":"a red fox"}"#;
        let end = tools.prompt_past_the_deadline(&world, &Surface::default(), call).await;
        let told = completed_text(&end);
        let task = only_task(&tools);
        assert_eq!(told, format!("result:task {}: media in background", short_id(&task)));
        let (wait_over, stopped) = &tools.generation;
        wait_over.cancel();
        let again = tools.prompt(&world, &Surface::default(), call).await;
        assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again("media", &task)));
        if cancels {
            tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"cancel","task_id":"{task}"}}"#)).await;
            within("the generation's stop", stopped.cancelled()).await;
        } else {
            tools.release.add_permits(1);
        }
        within("the task's end", tools.board.wait_terminal(&task)).await;
        let listed = AgentTasks::list(&tools.board, &thread());
        let [row] = listed.as_slice() else { panic!("one task: {listed:?}") };
        assert_eq!((row.operation.as_str(), row.status.as_str()), ("media", if cancels { "cancelled" } else { "completed" }));
        if !cancels {
            within("the delivery", async {
                while tools.delivered.0.lock().unwrap().is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await;
            let delivered = tools.delivered.0.lock().unwrap().clone();
            let [(_, _, of, _, notification)] = delivered.as_slice() else { panic!("one notice: {delivered:?}") };
            assert_eq!(of, &task);
            assert!(notification.contains("media ended with "), "{notification}");
            assert!(!stopped.is_cancelled(), "the generation was stopped");
        }
    }
}

/// The one task of the session's table, by its own id.
fn only_task(tools: &Tools) -> String {
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one task: {listed:?}") };
    task.task_id.clone()
}

/// What the agent reads of `kept`, the stored answer that names `task`.
fn read_as(kept: &str, task: &str) -> String {
    mixdog_acp::mcp::kept_answer(kept, task)["content"][0]["text"].as_str().expect("a text").to_owned()
}

/// When `ask_user` hits `mcp_call_deadline` and hands off to a background task, its provisional tool row carries
/// `meta.backgroundPending: true` so the transcript keeps the question card open; once the background call finishes,
/// `settle_detached_result` amends that exact provisional row id with the real result before releasing the call.
#[tokio::test]
async fn backgrounded_ask_user_marks_pending_and_settles_provisional_row_on_completion() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let end = tools.prompt_past_the_deadline(&world, &surface, r#"tool ask_user {"question":"Push now?"}"#).await;
    let told = completed_text(&end).strip_prefix("result:").expect("an answer that is no error").to_owned();
    let task = only_task(&tools);
    let kept = mixdog_acp::mcp::kept_user_input("ask_user", &task);
    assert_eq!(told, read_as(&kept, &task));

    let commits: Vec<ItemCommit> = surface
        .events()
        .into_iter()
        .filter_map(|event| match event {
            Event::Commit(item) => Some(item),
            _ => None,
        })
        .collect();
    let provisional =
        commits.iter().find(|item| item.body["role"] == "tool" && item.body["content"] == json!(kept)).expect("provisional ask_user tool row committed");
    assert_eq!(provisional.body["meta"]["backgroundPending"], json!(true), "provisional ask_user row must mark backgroundPending");
    assert!(surface.0.settled.lock().unwrap().is_empty(), "must not settle before background ask_user completes");

    tools.release.add_permits(1);
    within("ask_user background end", tools.board.wait_terminal(&task)).await;
    within("ask_user settled and released", async {
        loop {
            let changed = surface.0.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if !surface.0.settled.lock().unwrap().is_empty() && !surface.0.released.lock().unwrap().is_empty() {
                return;
            }
            changed.await;
        }
    })
    .await;

    let settled = surface.0.settled.lock().unwrap().clone();
    assert_eq!(settled.len(), 1, "exactly one detached settlement expected: {settled:?}");
    let (call_id, result_iid, body) = &settled[0];
    assert_eq!(result_iid.as_str(), provisional.iid.as_str(), "settlement targets the exact provisional row iid");
    assert_eq!(call_id.as_str(), provisional.body["toolCallId"].as_str().expect("toolCallId"));
    assert_eq!(body["content"], json!(r#"ask_user ended with {"question":"Push now?"}"#));
    assert!(body.get("meta").and_then(|meta| meta.get("backgroundPending")).is_none(), "settled body clears backgroundPending: {body}");
    assert!(surface.0.released.lock().unwrap().contains(call_id), "call released after settlement");
}

/// Regression for #535: once `ask_user` moves to a background task at `mcp_call_deadline`, the model cannot proceed
/// with follow-up tools in that same turn, cannot cancel the pending question via `task cancel` in either the same turn
/// or a later turn, and repeating the same `ask_user` call gets the user-input wait notice rather than running again;
/// the card stays open until the user answers.
#[tokio::test]
async fn backgrounded_ask_user_blocks_same_turn_followup_tools_and_cross_turn_task_cancel() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let turn = r#"calls ask_user {"question":"Push now?"} ;; read {"path":"a.txt"} ;; task {"action":"cancel","task_id":"$TASK"}"#;
    let end = tools.prompt_past_the_deadline(&world, &surface, turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one ask_user task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), ("ask_user", "running"));
    assert!(said.contains(&read_as(&mixdog_acp::mcp::kept_user_input("ask_user", &task.task_id), &task.task_id)), "{said}");
    let expected_refusal = mixdog_acp::mcp::pending_user_input_refusal(&task.task_id);
    assert!(said.contains(&format!("error:{expected_refusal}")), "same-turn follow-up calls must be refused: {said}");
    assert!(!tools.ran.lock().unwrap().iter().any(|(_, name, _)| name == "read"), "follow-up tool must not execute while ask_user is waiting");
    assert!(surface.0.released.lock().unwrap().is_empty(), "ask_user call must remain open");

    // In a subsequent turn while the user still has not answered, `task cancel` is blocked by the board and repeating
    // the same `ask_user` returns the dedicated user-input wait notice.
    let cancel_turn = tools.prompt(&world, &Surface::default(), &format!(r#"tool task {{"action":"cancel","task_id":"{}"}}"#, task.task_id)).await;
    let cancel_said = completed_text(&cancel_turn);
    assert!(cancel_said.starts_with("error:") && cancel_said.contains("waiting for user input"), "cross-turn task cancel must be refused: {cancel_said}");
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("still tracked").status, "running");
    assert!(surface.0.released.lock().unwrap().is_empty(), "cross-turn task cancel must not release ask_user");

    let again = tools.prompt(&world, &Surface::default(), r#"tool ask_user {"question":"Push now?"}"#).await;
    assert_eq!(completed_text(&again), format!("result:{}", mixdog_acp::mcp::kept_again_user_input("ask_user", &task.task_id)));
    assert_eq!(tools.ran.lock().unwrap().iter().filter(|(_, name, _)| name == "ask_user").count(), 1);

    // Once the user answers, the background call completes and settles normally.
    tools.release.add_permits(1);
    within("ask_user background end", tools.board.wait_terminal(&task.task_id)).await;
    assert_eq!(AgentTasks::view(&tools.board, &thread(), &task.task_id).expect("settled").status, "completed");
}

/// A call gone on as a background task holds nothing the turn's later calls need: the calls the agent makes after it in
/// the same turn run at once, a `task cancel` of that very task included. The cancel stops the call, and its end closes
/// what it still asks the person.
#[tokio::test]
async fn a_call_gone_on_as_a_task_leaves_the_turns_later_calls_free_and_a_cancel_of_it_ends_it() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let surface = Surface::default();
    let turn = format!(r#"calls {SLOW} {{}} ;; read {{"path":"a.txt"}} ;; task {{"action":"cancel","task_id":"$TASK"}}"#);
    let end = tools.prompt_past_the_deadline(&world, &surface, &turn).await;
    let said = completed_text(&end);
    let listed = AgentTasks::list(&tools.board, &thread());
    let [task] = listed.as_slice() else { panic!("one task: {listed:?}") };
    assert_eq!((task.operation.as_str(), task.status.as_str()), (SLOW, "cancelled"));
    assert!(said.contains(&read_as(&mixdog_acp::mcp::kept(SLOW, &task.task_id), &task.task_id)), "{said}");
    assert!(said.contains("\nresult:read ran with {\"path\":\"a.txt\"}\n"), "the next call did not run at once: {said}");
    assert!(said.ends_with(&format!("task {}: cancelled", short_id(&task.task_id))), "the cancel did not run at once: {said}");
    let call = surface.rows()[0]["toolCalls"][0]["id"].as_str().expect("the call's id").to_owned();
    let released = within("the call's end", async {
        loop {
            if let Some(released) = surface.0.released.lock().unwrap().first().cloned() {
                return released;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert_eq!(released, call);
}

/// A call gone on as a background task keeps its result whole: the image it ends with is given by the `task` tool with
/// the text, to the agent and to the session's row of the read alike.
#[tokio::test]
async fn a_call_gone_on_as_a_task_keeps_the_images_of_its_result() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let end = tools.prompt_past_the_deadline(&world, &Surface::default(), &format!(r#"tool {SLOW} {{"picture":true}}"#)).await;
    assert!(completed_text(&end).contains(&format!(": {SLOW} running\n")), "{end:?}");
    let task = only_task(&tools);
    tools.release.add_permits(1);
    within("the call's end", tools.board.wait_terminal(&task)).await;
    let surface = Surface::default();
    let end = tools.prompt(&world, &surface, &format!(r#"tool task {{"action":"read","task_id":"{task}"}}"#)).await;
    let got = completed_text(&end);
    assert!(got.contains("slow ended with {\"picture\":true}\n[an image of the result: `task` read of this task gives it]"), "{got}");
    assert!(got.ends_with(" images=1"), "{got}");
    let rows = surface.rows();
    let row = rows.iter().find(|row| row["role"] == "tool").expect("the read's row");
    assert!(row["content"].as_array().is_some_and(|parts| parts.iter().any(|part| part["type"] == "image")), "{rows:?}");
}

/// A call gone on as a background task that ends with no output is delivered with an empty result, not the stored form
/// of one.
#[tokio::test]
async fn a_call_gone_on_as_a_task_that_ends_with_no_output_is_delivered_without_its_stored_form() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = Some(Duration::from_secs(2))));
    let end = tools.prompt_past_the_deadline(&world, &Surface::default(), &format!(r#"tool {SLOW} {{"silent":true}}"#)).await;
    assert!(completed_text(&end).contains(&format!(": {SLOW} running\n")), "{end:?}");
    let task = only_task(&tools);
    tools.release.add_permits(1);
    within("the call's end", tools.board.wait_terminal(&task)).await;
    let notification = within("the call's delivery", async {
        loop {
            if let Some((.., notification)) = tools.delivered.0.lock().unwrap().first().cloned() {
                return notification;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    assert!(notification.contains(&format!("<summary>Tool call \"{SLOW}\"</summary>")), "{notification}");
    assert!(!notification.contains("\"images\""), "{notification}");
}

/// An agent that waits for every call to end is answered with the call's result when it ends, and no call of its goes
/// on as a task.
#[tokio::test]
async fn an_agent_that_waits_for_every_call_is_answered_with_its_result_when_it_ends() {
    let (world, tools) = handing_in(World::build(&[], |preset, _| preset.quirks.mcp_call_deadline = None));
    let release = async {
        within("the call", async {
            while tools.ran.lock().unwrap().is_empty() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        tools.release.add_permits(1);
    };
    let (surface, call) = (Surface::default(), format!("tool {SLOW} {{}}"));
    let (end, ()) = tokio::join!(tools.prompt(&world, &surface, &call), release);
    assert_eq!(completed_text(&end), "result:slow ended with {}");
    assert!(AgentTasks::list(&tools.board, &thread()).is_empty());
}

#[tokio::test]
async fn a_session_handed_the_tools_has_the_agent_definition_without_the_clis_own_tools_written_for_its_start() {
    let (world, _tools) = handing(&[]);
    let end = within("the definition", world.prompt(&thread(), &Surface::default(), "definition", None, CancellationToken::new())).await;
    let text = completed_text(&end).strip_prefix("definition=").expect("the definition").to_owned();
    assert!(text.contains("\ntools: []\n"), "{text}");
    // Every tool the session's server lists is declared to the model with its schema.
    let end = within("the tools", world.prompt(&thread(), &Surface::default(), "tools", None, CancellationToken::new())).await;
    let names = completed_text(&end).strip_prefix("tools=").expect("the tools").to_owned();
    assert!(names.contains("read"), "{names}");
    for name in names.split(',') {
        assert!(text.contains(&format!("      \"{name}\":\n        eager: true\n")), "{name} in {text}");
    }
}

#[tokio::test]
async fn an_agent_that_takes_no_http_server_reaches_the_tools_through_the_bridge_program() {
    let (world, tools) = handing(&[("FAKE_AGENT_STDIO_MCP", "1")]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    assert_eq!((&servers[0]["name"], &servers[0]["args"], servers[0].get("url")), (&json!("mixdog"), &json!(["mcp-bridge"]), None));
    let end = tools.prompt(&world, &Surface::default(), r#"tool read {"path":"b.txt"}"#).await;
    assert_eq!(completed_text(&end), r#"result:read ran with {"path":"b.txt"}"#);
    assert_eq!(tools.ran.lock().unwrap().len(), 1);
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "a test's own blocking client")]
async fn the_tool_server_answers_its_agent_alone_and_ends_with_the_agents_process() {
    let (world, _tools) = handing(&[]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    let servers: Value = serde_json::from_str(completed_text(&end).strip_prefix("servers=").expect("the servers")).expect("JSON");
    let url = servers[0]["url"].as_str().expect("an HTTP server");
    assert!(url.starts_with("http://127.0.0.1:"), "{url}");
    let port: u16 = url.split(':').nth(2).and_then(|rest| rest.split('/').next()).and_then(|port| port.parse().ok()).expect("the port");
    let token = servers[0]["headers"][0]["value"].as_str().and_then(|value| value.strip_prefix("Bearer ")).expect("the token").to_owned();
    let list = json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }).to_string();
    let post = |token: String, message: String| tokio::task::spawn_blocking(move || mixdog_acp::mcp_bridge::post(port, &token, &message));

    let listed = within("the listing", post(token.clone(), list.clone())).await.expect("joined").expect("answered").expect("a body");
    assert!(listed.contains(r#""name":"read""#), "{listed}");
    let refused = within("the refusal", post("not-the-token".to_owned(), list.clone())).await.expect("joined").expect_err("refused");
    assert!(refused.to_string().contains("401"), "{refused}");

    // The server is the process's: it is gone once the agent is.
    let session = world.agents.running(&thread()).expect("the session's agent");
    world.agents.release(&thread());
    within("the agent's exit", session.connection.exited().cancelled()).await;
    within("the server's end", async {
        while post(token.clone(), list.clone()).await.expect("joined").is_ok() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[tokio::test]
async fn a_session_whose_tools_are_not_bound_hands_its_agent_no_server() {
    let world = World::new(&[]);
    let end = within("the servers", world.prompt(&thread(), &Surface::default(), "servers", None, CancellationToken::new())).await;
    assert_eq!(completed_text(&end), "servers=[]");
}
