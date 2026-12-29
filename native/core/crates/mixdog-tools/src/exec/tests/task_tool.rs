//! The task tool over shell jobs and agent tasks, and its answers.

use super::*;

/// The id the model reads in the note of a shell result.
fn told_id(output: ToolOutput) -> String {
    let [ToolPart::Text(text)] = &output.parts[..] else { panic!("one text: {output:?}") };
    let note = mixdog_protocol::short_note::short_result(text, output.meta.as_ref().expect("a marked result")).expect("a start note");
    note.strip_prefix("task ").and_then(|rest| rest.split_once(':')).expect("a task's note").0.to_owned()
}

/// A job keeps its own id; the short one the model reads is made from it, and names it to `task` in its own conversation only.
#[tokio::test]
async fn a_job_answers_to_the_short_id_made_from_its_own() {
    let rig = rig();
    let started = rig.shell.call(&ctx(&rig, "same"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    assert_eq!(started.meta.as_ref().unwrap()["executionId"], "task-same");
    let id = told_id(started);
    assert_eq!(id, "bpzv7sn");
    let call = |action: &str, id: &str| serde_json::json!({"action": action, "task_id": id});
    let mut other = ctx(&rig, "o1");
    other.thread_id = ThreadId::from("other");
    assert_eq!(body(rig.task.call(&other, call("cancel", &id)).await), "Error: task not found: bpzv7sn");
    let c = ctx(&rig, "t1");
    assert!(body(rig.task.call(&c, call("cancel", &id)).await).contains("task_id: task-same\n"));
    assert!(body(rig.task.call(&c, call("read", "task-same")).await).contains("status: cancelled\n"));
}

/// Two jobs of one conversation whose short ids are the same: the id is refused, and the longer ones it names are not.
#[tokio::test]
async fn a_short_id_two_jobs_share_is_refused_and_a_longer_one_is_not() {
    let rig = rig();
    let start = serde_json::json!({"command": "sleep 100", "background": true});
    for call in ["x81986", "x141857"] {
        assert_eq!(told_id(rig.shell.call(&ctx(&rig, call), start.clone()).await.unwrap()), "bi6v2bf");
    }
    let c = ctx(&rig, "t1");
    let call = |id: &str| serde_json::json!({"action": "cancel", "task_id": id});
    let refused = body(rig.task.call(&c, call("bi6v2bf")).await);
    assert_eq!(refused, "Error: \"bi6v2bf\" names more than one task: bi6v2bfweovsi1, bi6v2bfl4k1hd2. Nothing was done; use one of these ids.");
    assert!(rig.runtime.list(&c.thread_id).iter().all(|job| job.is_running()));
    assert!(body(rig.task.call(&c, call("bi6v2bfl4k1hd2")).await).contains("task_id: task-x81986\n"));
}

/// An agent's tag that is also a job's id names two tasks: neither is touched.
#[tokio::test]
async fn an_id_that_is_also_an_agents_tag_is_refused() {
    struct Tagged(Arc<FakeAgentTasks>);
    impl AgentTasks for Tagged {
        fn list(&self, owner: &ThreadId) -> Vec<AgentTaskRow> {
            self.0.list(owner)
        }
        fn view(&self, owner: &ThreadId, task_id: &str) -> Option<AgentTaskView> {
            self.0.view(owner, task_id)
        }
        fn tagged(&self, _: &ThreadId, tag: &str) -> Option<String> {
            matches!(tag, "task-l1" | "bnotes1").then(|| "task_agent_1".to_owned())
        }
        fn cancel(&self, owner: &ThreadId, task_id: &str, reason: &str) -> Option<AgentTaskCancellation> {
            self.0.cancel(owner, task_id, reason)
        }
        fn acknowledge(&self, _: &str) {}
    }
    let rig = rig();
    let agents = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(Arc::new(Tagged(agents.clone())));
    rig.shell.call(&ctx(&rig, "l1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "t1");
    let refused = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task-l1"})).await);
    assert!(refused.starts_with("Error: \"task-l1\" names more than one task: b") && refused.contains(", task_agent_1."), "{refused}");
    assert!(rig.runtime.list(&c.thread_id)[0].is_running() && agents.cancelled.lock().unwrap().is_empty());
    let cancelled = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "bnotes1"})).await);
    assert!(cancelled.contains("cancelled: agent/"), "{cancelled}");
}

/// `task-tool.mjs:113-116`, `:466-514`: `task` lists the agent tasks beside the shell jobs and reads and cancels one by the id
/// `agent` returned; an id nothing holds is still not found.
#[tokio::test]
async fn task_lists_reads_and_cancels_agent_tasks() {
    let rig = rig();
    let agents = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(agents.clone());
    rig.shell.call(&ctx(&rig, "l1"), serde_json::json!({"command": "sleep 100", "background": true})).await.unwrap();
    let c = ctx(&rig, "t1");

    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.starts_with("background tasks: 2\n- task-l1 shell/shell running"), "{listed}");
    assert!(listed.contains("\n- task_agent_1 agent/spawn running label=w1"), "{listed}");

    // Node's handler lowercases the action without trimming: a padded one is refused for an agent task too.
    let padded = body(task.call(&c, serde_json::json!({"action": " READ ", "task_id": "task_agent_1"})).await);
    assert_eq!(padded, "Error: task action must be one of list|read|cancel|await|unawait (got \" READ \")");
    let read = body(task.call(&c, serde_json::json!({"action": "READ", "task_id": "\u{feff}task_agent_1 "})).await);
    assert_eq!(read, "background task\ntask_id: task_agent_1\nstatus: running");
    assert!(agents.acknowledged.lock().unwrap().is_empty(), "a running task is not acknowledged");

    // A read of the finished task is acknowledged.
    agents.end("completed");
    let finished = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task_agent_1"})).await);
    assert_eq!(finished, "background task\ntask_id: task_agent_1\nstatus: completed");
    assert_eq!(*agents.acknowledged.lock().unwrap(), ["task_agent_1"]);
    let late_cancel = task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_agent_1"})).await.unwrap_err();
    assert_eq!(late_cancel.message_for_model, "Error: task already completed: task_agent_1");
    assert!(agents.cancelled.lock().unwrap().is_empty());

    let other = FakeAgentTasks::running();
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(other.clone());
    let cancelled = body(task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_agent_1"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task_agent_1\ncancelled: agent/spawn");
    assert_eq!(*other.cancelled.lock().unwrap(), ["cancelled by task control"]);

    let unknown = body(task.call(&c, serde_json::json!({"action": "read", "task_id": "task_nope"})).await);
    assert_eq!(unknown, "Error: task not found: task_nope");
}

#[tokio::test]
async fn task_cancel_refuses_protected_agent_task_without_cancelling_it() {
    struct ProtectedAgentTasks {
        status: std::sync::Mutex<String>,
    }

    #[async_trait::async_trait]
    impl AgentTasks for ProtectedAgentTasks {
        fn surface(&self) -> &'static str {
            "tool"
        }

        fn list(&self, _: &ThreadId) -> Vec<AgentTaskRow> {
            vec![AgentTaskRow {
                task_id: "task_tool_1".into(),
                operation: "ask_user".into(),
                label: None,
                status: self.status.lock().unwrap().clone(),
                error: None,
            }]
        }

        fn view(&self, _: &ThreadId, task_id: &str) -> Option<AgentTaskView> {
            (task_id == "task_tool_1").then(|| AgentTaskView {
                operation: "ask_user".into(),
                status: self.status.lock().unwrap().clone(),
                text: format!("background task\ntask_id: {task_id}\nstatus: running"),
                head: String::new(),
                images: Vec::new(),
            })
        }

        fn cancel(&self, owner: &ThreadId, task_id: &str, _: &str) -> Option<AgentTaskCancellation> {
            let _ = self.view(owner, task_id)?;
            Some(AgentTaskCancellation::Refused {
                reason: format!("Error: task {task_id} is waiting for user input and cannot be cancelled with `task cancel`."),
            })
        }

        fn acknowledge(&self, _: &str) {}
    }

    let rig = rig();
    let protected = Arc::new(ProtectedAgentTasks { status: std::sync::Mutex::new("running".into()) });
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(protected.clone());
    let c = ctx(&rig, "t1");
    let err = task.call(&c, serde_json::json!({"action": "cancel", "task_id": "task_tool_1"})).await.unwrap_err();
    assert!(err.message_for_model.contains("waiting for user input"), "{err:?}");
    assert_eq!(*protected.status.lock().unwrap(), "running");
}

/// One call marks several running commands as awaited and another takes a mark back; one that just ended, an agent's task and an
/// unknown id beside them stop nothing. A session shows as waiting for a marked command alone, and so does its lead; every one
/// keeps it. One that ended with its notice still on its way is told of as ended and waited for until it is delivered.
#[tokio::test]
async fn await_marks_running_commands_and_unawait_takes_the_mark_back() {
    use mixdog_core_api::work_provenance::WorkProvenance;

    let rig = rig();
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
    rig.runtime.set_provenance(provenance.clone());
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(FakeAgentTasks::running());
    let c = ctx(&rig, "t1");
    let agent = serde_json::json!({"taskId": "a1", "kind": "agent_task", "originThread": "lead", "state": "running", "admittedAtMs": 0});
    drop(provenance.admit(serde_json::from_value(agent).unwrap()).await.unwrap());
    provenance.bind_live_turn(c.thread_id.as_str(), c.turn_id.as_str(), "a1");
    let lead_waits = || rig.runtime.has_active(&ThreadId::from("lead"), true);
    let start = serde_json::json!({"command": "sleep 100", "background": true});
    rig.shell.call(&ctx(&rig, "ended"), start.clone()).await.unwrap();
    let ended = rig.runtime.get(&c.thread_id, "task-ended").unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ended.handle).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    ended.settled().await;
    let short = told_id(rig.shell.call(&ctx(&rig, "same"), start.clone()).await.unwrap());
    rig.shell.call(&ctx(&rig, "b"), start).await.unwrap();
    let awaited = || ["task-same", "task-b", "task-ended"].map(|id| provenance.get(id).unwrap().awaited);
    let waiting = || rig.runtime.has_active(&c.thread_id, true);
    assert!(!waiting() && rig.runtime.has_active(&c.thread_id, false), "a command nobody waits for only keeps its session");

    let call = |action: &str, ids: &str| serde_json::json!({"action": action, "task_id": ids});
    let told = body(task.call(&c, call("await", &format!("{short}, task-b task-ended task_agent_1 task-nope"))).await);
    assert_eq!(
        told,
        format!(
            "awaited: {short}, task-b\nalready ended, its notice comes as always: task-ended\nan agent or tool call, awaited without a mark: task_agent_1\nError: task not found: task-nope"
        )
    );
    assert_eq!(awaited(), [true, true, false]);
    assert!(waiting() && lead_waits());
    let listed = body(task.call(&c, serde_json::json!({"action": "list"})).await);
    assert!(listed.contains("- task-b shell/shell running label=sleep 100 — awaited\n"), "{listed}");

    assert_eq!(body(task.call(&c, call("unawait", "task-b")).await), "no longer awaited: task-b");
    assert_eq!(awaited(), [true, false, false]);
    assert!(waiting(), "the other command is still awaited");
    body(task.call(&c, call("unawait", "task-same")).await);
    assert!(!waiting() && !lead_waits() && rig.runtime.has_active(&c.thread_id, false));
    assert_eq!(body(task.call(&c, call("await", "task-nope")).await), "Error: task not found: task-nope");

    let notice = provenance.hold("task-ended");
    assert_eq!(body(task.call(&c, call("await", "task-ended")).await), "already ended, its notice comes as always: task-ended");
    assert!(waiting());
    drop(notice);
    assert!(!waiting());
}

/// What the task tool answers for an empty list, a call with no or a wrong action, a missing id and an id of no task.
#[tokio::test]
async fn the_task_tool_answers_a_bad_call_with_the_rule_it_broke() {
    let rig = rig();
    let c = ctx(&rig, "c0");
    for (input, text) in [
        (serde_json::json!({"action": "list"}), "background tasks: 0"),
        (serde_json::json!({}), "Error: task action is required"),
        (serde_json::json!({"action": "read"}), "Error: task_id is required"),
        (
            serde_json::json!({"action": "read", "task_id": "sess_abc"}),
            "Error: \"sess_abc\" is an agent/session id, not a background task_id. Agent tasks deliver completion notifications; use agent list/read only for manual recovery.",
        ),
        (serde_json::json!({"action": "poke", "task_id": "x"}), "Error: task action must be one of list|read|cancel|await|unawait (got \"poke\")"),
        (serde_json::json!({"action": "read", "task_id": "task-missing"}), "Error: task not found: task-missing"),
        (
            serde_json::json!({"action": "wait", "task_id": "task-missing"}),
            "Error: task action \"wait\" was removed. Completions and check-ins arrive automatically as a task notification that starts your next turn: say what is still running and end the turn instead of waiting.",
        ),
        (serde_json::json!({"action": "cancel", "task_id": "task-missing"}), "Error: task not found: task-missing"),
    ] {
        assert_eq!(body(rig.task.execute(&c, input.clone()).await), text, "{input}");
    }
}

/// A running background shell is listed and read as a bare header with its log paths.
#[tokio::test]
async fn a_running_background_shell_is_listed_and_read_as_its_header() {
    let rig = rig();
    let c = ctx(&rig, "c0");
    // A running shell `sleep 100`, id task-gold.
    let started = body(rig.shell.call(&ctx(&rig, "gold"), serde_json::json!({"command": "sleep 100", "background": true})).await);
    assert!(started.starts_with("background task\ntask_id: task-gold\nstatus: running\nlogs: "), "{started}");
    assert_eq!(body(rig.task.call(&c, serde_json::json!({"action": "list"})).await), "background tasks: 1\n- task-gold shell/shell running label=sleep 100");
    // `task read` of a running task that holds no result renders the bare header.
    let job = rig.runtime.get(&ThreadId::from("t"), "task-gold").unwrap();
    let shown = job.render(false, Some("")).replace(&super::super::jobs::shown_path(&rig.dir.path().join("l")), "/l");
    assert_eq!(
        shown,
        "background task\ntask_id: task-gold\nsurface: shell\nstatus: running\nstarted: 2026-01-02T03:04:05.678Z\nlogs: /l/task-gold.{stdout,stderr}.log"
    );
}

/// A caller that must have its answer before a hold would end (an agent that gives a call up after a deadline) gets it
/// then, as the end of the hold gives it: a command held for its long `wait_ms` moves to the background at the time the
/// caller set.
#[tokio::test(start_paused = true)]
async fn a_caller_that_must_have_the_answer_sooner_ends_the_shell_hold_then() {
    let mut rig = rig();
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    let mut c = ctx(&rig, "d1");
    c.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));

    let asked = tokio::time::Instant::now();
    let held = body(rig.shell.call(&c, serde_json::json!({"command": "echo tick; Start-Sleep 30", "wait_ms": 600000})).await);
    assert!(asked.elapsed() < std::time::Duration::from_secs(10), "the hold ran past the caller's time: {held}");
    assert!(held.starts_with("background task\ntask_id: task-d1\n"), "{held}");
    assert!(regex::Regex::new(r"\nmoved to background after the [01]s hold\n").unwrap().is_match(&held), "{held}");
}

/// `task read` of a finished task (its result once, then nothing new), of a running one, and `list` of both.
#[tokio::test(start_paused = true)]
async fn task_read_and_list_report_a_finished_and_a_running_task() {
    let rig = rig();
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"done-out\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let owner = ThreadId::from("t");
    rig.runtime.get(&owner, "task-a").unwrap().settled().await;
    let c = ctx(&rig, "x");
    for (call, tail) in [("first", "[stdout]\ndone-out\n"), ("again", "(no new output)")] {
        let output = rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-a"})).await.unwrap();
        assert_eq!(
            output.meta,
            Some(serde_json::json!({
                "code": "task-completion", "executionId": "task-a", "status": "completed", "short": true
            }))
        );
        assert_eq!(
            normalize(&body(Ok(output))),
            format!("background task\ntask_id: JOB\nsurface: shell\nstatus: completed\nexit_code: 0\nstarted: TS\nfinished: TS\nlogs: LOGS\n\n{tail}"),
            "{call}"
        );
    }
    rig.processes.quiet.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.shell.call(&ctx(&rig, "b"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "background": true})).await.unwrap();
    let mut taken = rig.runtime.get(&owner, "task-b").unwrap().output_updates();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().find(|(tx, _)| !tx.is_closed()).unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"tick\n".to_vec() });
    }
    taken.changed().await.expect("the collector takes the output");
    let output = rig.task.call(&c, serde_json::json!({"action": "read", "task_id": "task-b"})).await.unwrap();
    let code = output.meta.as_ref().map(|meta| meta["code"].clone());
    assert_eq!(code, Some("task-view".into()), "a running read cannot consume a future completion");
    let running = normalize(&body(Ok(output)));
    assert!(running.starts_with("background task\ntask_id: JOB\nsurface: shell\nstatus: running\nstarted: TS\nlogs: LOGS\n\n"), "{running}");
    assert!(running.ends_with("[stdout]\ntick\n") && !running.contains("Wait ceiling"), "{running}");
    assert_eq!(
        normalize(&body(rig.task.call(&c, serde_json::json!({"action": "list"})).await)),
        "background tasks: 2\n- JOB shell/shell completed label=echo done-out\n- JOB shell/shell running label=echo tick"
    );
}

/// A read gives a result until the conversation holds it, whatever was read or sent before: one whose answer was lost gives it
/// again. From then on only an explicit tail does, for a shell command and an agent task alike. A read that was cancelled, or
/// whose answer never got to the conversation, takes nothing from the task's own report.
#[tokio::test(start_paused = true)]
async fn a_read_gives_a_result_until_the_conversation_holds_it() {
    #[derive(Default)]
    struct Conversation(std::sync::Mutex<Vec<String>>);
    impl super::super::wake::QueuedWake for Conversation {
        fn delivered(&self, _: &ThreadId, execution_id: &str) -> Option<bool> {
            Some(self.0.lock().unwrap().iter().any(|held| held == execution_id))
        }
    }
    let rig = rig();
    let conversation = Arc::new(Conversation::default());
    rig.runtime.config.wake.register_queued(conversation.clone());
    let agents = FakeAgentTasks::running();
    agents.end("completed");
    let task = TaskTool::new(rig.runtime.clone()).with_agent_tasks(agents.clone());
    rig.shell.call(&ctx(&rig, "a"), serde_json::json!({"command": "echo done-out", "background": true})).await.unwrap();
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.values_mut().next().unwrap();
        send(tx, seq, |seq| ProcessEvent::Output { seq, stream: OutputStream::Stdout, bytes: b"done-out\n".to_vec() });
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    rig.runtime.get(&ThreadId::from("t"), "task-a").unwrap().settled().await;
    let c = ctx(&rig, "x");
    let read = |id: &'static str, output: &'static str| {
        let call = task.call(&c, serde_json::json!({"action": "read", "task_id": id, "output": output}));
        async move { body(call.await) }
    };
    let given = super::super::task::ALREADY_GIVEN;
    let mut cancelled = ctx(&rig, "y");
    cancelled.cancel = tokio_util::sync::CancellationToken::new();
    cancelled.cancel.cancel();
    for (id, result) in [("task-a", "[stdout]\ndone-out\n"), ("task_agent_1", "status: completed")] {
        let peeked = task.call(&cancelled, serde_json::json!({"action": "read", "task_id": id})).await.unwrap();
        assert_eq!(peeked.meta.as_ref().unwrap()["code"], "task-view", "{id}: a cancelled read is no delivery");
        for lost in ["first", "again"] {
            assert!(read(id, "new").await.ends_with(result), "{id} {lost}");
        }
        assert!(agents.acknowledged.lock().unwrap().is_empty(), "{id}: its report still stands");
        conversation.0.lock().unwrap().push(id.to_owned());
        let held = read(id, "new").await;
        assert!(held.ends_with(given) && !held.contains(result), "{held}");
        assert!(read(id, "tail").await.ends_with(result), "{id}");
    }
    assert!(agents.acknowledged.lock().unwrap().iter().all(|id| id == "task_agent_1") && !agents.acknowledged.lock().unwrap().is_empty());
}

/// The header a survivors task reads under, with its task id and timestamps as placeholders.
fn survivors_header(status: &str) -> String {
    let exit = if status == "completed" { "\nexit_code: 0" } else { "" };
    format!("background task\ntask_id: <TASK>\nsurface: shell\nstatus: {status}{exit}\nstarted: <TIME>\nfinished: <TIME>")
}

/// A survivors task that ends on its own reads at every step: as its command ended with the processes that still run, then
/// completed with the result's `(no new output)` (`(no output)` for an explicit tail), and nothing left to cancel afterwards.
#[tokio::test]
async fn a_survivors_task_that_ends_on_its_own_reads_as_ended_with_its_processes_then_completed() {
    let rig = rig();
    let watch = FakeSurvivors::new(true);
    let (_, task, _, tracked) = survivors_rig(&rig, watch.clone()).await;
    let read = |call: &'static str| view(&task, &rig, call, serde_json::json!({"action": "read", "task_id": "task-s1"}));
    assert_eq!(
        read("r1").await,
        format!("{}\nnotification: the command has ended but left running: java.exe (pid 4711); task cancel ends them", survivors_header("completed"))
    );
    watch.gone.notify_one();
    tracked.settled().await;
    let completed = format!("{}\n\n(no new output)", survivors_header("completed"));
    assert_eq!(view(&task, &rig, "w", serde_json::json!({"action": "read", "task_id": "task-s1"})).await, completed);
    assert_eq!(read("r2").await, format!("{}\n\n(no new output)", survivors_header("completed")));
    assert_eq!(
        view(&task, &rig, "t", serde_json::json!({"action": "read", "task_id": "task-s1", "output": "tail"})).await,
        format!("{}\n\n(no output)", survivors_header("completed"))
    );
    assert_eq!(view(&task, &rig, "c", serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await, "Error: task not found: <TASK>");
}

/// A cancel ends the task as cancelled with no body, a second cancel finds no task, and the observer's own exit event
/// arriving while the kill is still reporting cannot make it completed (the cancel is latched before anything is signalled).
#[tokio::test]
async fn a_cancelled_survivors_task_stays_cancelled_whichever_exit_event_comes_first() {
    let rig = rig();
    let hold = Arc::new(tokio::sync::Notify::new());
    let watch = FakeSurvivors::holding(true, hold.clone());
    let (_, task, _, tracked) = survivors_rig(&rig, watch).await;
    let cancel = view(&task, &rig, "c1", serde_json::json!({"action": "cancel", "task_id": "task-s1"}));
    // The kill has signalled; the observer sees the survivors go and finishes before the kill reports.
    let observer_first = async {
        tracked.settled().await;
        hold.notify_one();
    };
    let (cancelled, ()) = tokio::join!(cancel, observer_first);
    assert_eq!(cancelled, "status: completed\ntask_id: <TASK>\ncancelled: shell/shell");
    let got = |call: &'static str, extra: JsonValue| {
        let mut args = serde_json::json!({"action": "read", "task_id": "task-s1"});
        args.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        view(&task, &rig, call, args)
    };
    let cancelled_read = format!("{}\nerror: cancelled by task control", survivors_header("cancelled"));
    assert_eq!(got("r1", serde_json::json!({})).await, cancelled_read);
    assert_eq!(got("r2", serde_json::json!({"output": "tail"})).await, cancelled_read);
    assert_eq!(view(&task, &rig, "c2", serde_json::json!({"action": "cancel", "task_id": "task-s1"})).await, "Error: task not found: <TASK>");
}

/// Node `notifyToolCompletion`: the launching call's `notifyFn` takes the completion first, with
/// the meta that files it; the owner's default delivery is not used when it accepts.
#[tokio::test(start_paused = true)]
async fn a_background_end_goes_to_the_calls_notify_hook_first() {
    let owner = Arc::new(OwnerNotices::default());
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hook = {
        let seen = seen.clone();
        ToolNotify(Arc::new(move |text: &str, meta: &JsonValue| {
            seen.lock().unwrap().push((text.to_owned(), meta.clone()));
            true
        }))
    };
    background_end(Some(hook), &owner).await;
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.contains("task-c1"), "{}", seen[0].0);
    assert_eq!(seen[0].1["execution_surface"], "shell");
    assert_eq!(seen[0].1["execution_id"], "task-c1");
    assert_eq!(seen[0].1["status"], "cancelled");
    assert_eq!(seen[0].1["type"], "shell_task_result");
    assert!(owner.0.lock().unwrap().is_empty());
    // The whole meta of a cancelled job; the card's facts are beside the text, not in it.
    let mut meta = seen[0].1.clone();
    let card = meta.as_object_mut().unwrap().remove("card").expect("the card's facts");
    assert_eq!((card["summary"].as_str(), card["exitCode"].as_str()), (Some("Shell task was cancelled (exit 137): sleep 100"), Some("137")));
    assert_eq!(
        meta,
        serde_json::json!({
            "caller_session_id": "t", "execution_id": "task-c1", "execution_surface": "shell",
            "instruction": "Shell task was cancelled (exit 137)", "status": "cancelled", "type": "shell_task_result"
        })
    );
}
