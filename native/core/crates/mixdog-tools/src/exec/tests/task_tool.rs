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
    assert_eq!(padded, "Error: task action must be one of list|read|cancel (got \" READ \")");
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

#[tokio::test]
async fn a_finished_command_answers_its_exit_code_and_its_output() {
    let rig = rig();
    let text = body(rig.shell.call(&ctx(&rig, "c1"), serde_json::json!({"command": "echo golden-out"})).await);
    assert_eq!(text, "[exit code: 0]\n\ngolden-out\n");
}

#[tokio::test]
async fn the_first_job_sweeps_the_ended_jobs_logs_older_than_a_week_once_beside_the_command() {
    let rig = rig();
    let logs = rig.dir.path().join("l");
    std::fs::create_dir_all(&logs).unwrap();
    let day = std::time::Duration::from_secs(24 * 60 * 60);
    let now = std::time::SystemTime::now();
    let aged_with = |name: &str, body: &str, age: std::time::Duration| {
        let path = logs.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(now - age).unwrap();
        path
    };
    let aged = |name: &str, age| aged_with(name, "", age);
    let job = |id: &str, state: &str, age| {
        [
            aged(&format!("{id}.stdout.log"), age),
            aged(&format!("{id}.stderr.log"), age),
            aged_with(&format!("{id}.owner.json"), &format!(r#"{{"pid":1,"state":"{state}"}}"#), age),
        ]
    };
    let expired = job("task-old", "finished", day * 8);
    let recent = job("task-recent", "finished", day * 6);
    let live = job("task-live-elsewhere", "running", day * 8);
    let users = aged("task-my-personal-notes.stdout.log", day * 8);
    let foreign = aged("notes.txt", day * 8);
    let gate = super::super::spill::sweep_gate::hold(&logs);
    let echo = serde_json::json!({"command": "echo golden-out"});
    mixdog_rt::time::timeout(std::time::Duration::from_secs(60), rig.shell.call(&ctx(&rig, "c1"), echo.clone()))
        .await
        .expect("the command completes while the log sweep is held")
        .unwrap();
    assert!(expired.iter().all(|p| p.exists()), "the held sweep has removed nothing yet");
    gate.notify_one();
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(expired.iter().all(|p| !p.exists()), "the ended job's week-old logs and record went");
    assert!(recent.iter().all(|p| p.exists()), "the newer ones stayed");
    assert!(live.iter().all(|p| p.exists()), "a running job's silent logs stay");
    assert!(users.exists() && foreign.exists(), "files with no ownership record stay");
    let later = job("task-later", "finished", day * 8);
    rig.shell.call(&ctx(&rig, "c2"), echo).await.unwrap();
    rig.runtime.drain_snapshots(&CancellationToken::new()).await;
    assert!(later.iter().all(|p| p.exists()), "the sweep runs once per runtime");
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
        (serde_json::json!({"action": "poke", "task_id": "x"}), "Error: task action must be one of list|read|cancel (got \"poke\")"),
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

/// What the model reads for a timeout, a cancelled foreground command, a hold that ran out, an explicit background start
/// and the cancel of a running and an ended task.
#[tokio::test(start_paused = true)]
async fn a_timeout_a_cancel_a_hold_and_a_background_start_each_answer_with_their_own_text() {
    let mut rig = rig();
    // A clock that moves, as the hold text counts real seconds.
    let begun = tokio::time::Instant::now();
    let mut config = rig.runtime.config.clone_for_test();
    config.now_ms = Arc::new(move || golden_ms() + begun.elapsed().as_millis() as u64);
    rig.runtime = ExecRuntime::new(config);
    rig.shell = ShellTool::new(rig.runtime.clone());
    rig.task = TaskTool::new(rig.runtime.clone());
    let err = rig.shell.call(&ctx(&rig, "g1"), serde_json::json!({"command": "echo begin; Start-Sleep 30", "timeout_ms": 1500})).await.unwrap_err();
    assert_eq!(
        normalize(&err.message_for_model),
        "Error: [shell-run-failed] [timeout: 1500ms signal: SIGKILL cause: timeout] — command killed; partial effects may remain\n\nbegin\n"
    );

    // Aborted once the command is running: the kill arrives, the text names the cancellation.
    let c = ctx(&rig, "g2");
    let cancel = c.cancel.clone();
    let call = rig.shell.call(&c, serde_json::json!({"command": "echo started; Start-Sleep 30"}));
    let abort = async {
        while rig.processes.senders.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
        cancel.cancel();
    };
    let (outcome, ()) = tokio::join!(call, abort);
    assert_eq!(normalize(&body(outcome)), "Error: [shell-run-failed] [signal: SIGKILL cause: cancellation]\n\nstarted\n");

    let held = body(rig.shell.call(&ctx(&rig, "g3"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "wait_ms": 1000})).await);
    assert_eq!(
        normalize(&held),
        "background task\ntask_id: JOB\nstatus: running\nlogs: LOGS\nmoved to background after the 1s hold\n\n[progress] 0.0 KB, 1 lines so far · last line: \"tick\"\n\n[stdout]\ntick\n"
    );

    let started = body(rig.shell.call(&ctx(&rig, "g4"), serde_json::json!({"command": "echo tick; Start-Sleep 30", "background": true})).await);
    assert_eq!(
        normalize(&started),
        "background task\ntask_id: JOB\nstatus: running\nlogs: LOGS\nstarted in the background\n\n[progress] 0.0 KB, 1 lines so far · last line: \"tick\"\n\n[stdout]\ntick\n"
    );

    let c = ctx(&rig, "g5");
    // Cancelling a task twice answers the same: it is completed and was cancelled.
    for _ in 0..2 {
        let input = serde_json::json!({"action": "cancel", "task_id": "task-g4"});
        assert_eq!(normalize(&body(rig.task.call(&c, input).await)), "status: completed\ntask_id: JOB\ncancelled: shell/shell");
    }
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
                "code": "task-completion", "executionId": "task-a", "status": "completed"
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
        "background tasks: 2\n- JOB shell/shell completed label=echo done-out\n- JOB shell/shell running label=echo tick; Start-Sleep 30"
    );
}

/// A call dropped mid-run (cancelled) still notes its folder.
#[tokio::test]
async fn a_cancelled_shell_call_still_notes_its_folder() {
    let rig = rig();
    let context = ctx(&rig, "x1");
    let call = rig.shell.call(&context, serde_json::json!({"command": "echo started; Start-Sleep 30"}));
    let running = async {
        while rig.processes.senders.lock().unwrap().is_empty() {
            tokio::task::yield_now().await;
        }
    };
    // The command is running when the future is dropped.
    tokio::select! {
        _ = call => panic!("the call finished"),
        () = running => {}
    }
    assert_eq!(rig.review.notes.lock().unwrap().len(), 1);
    assert_eq!(*rig.review.notes.lock().unwrap(), vec![Some(vec![rig.dir.path().to_string_lossy().into_owned()])]);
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

/// The shell text a session is sent follows the platform's shell family, whatever shell the setting names.
#[test]
fn the_shell_text_follows_the_platform_and_not_the_setting() {
    let windows = super::super::shell::shell_spec(super::super::shell::ShellKind::of(true), true).definition();
    let posix = super::super::shell::shell_spec(super::super::shell::ShellKind::of(false), true).definition();
    assert_ne!(windows, posix);
    assert_eq!(windows, super::super::shell::shell_spec(super::super::shell::ShellKind::of(true), true).definition());
    for (windows, background) in [(true, true), (false, true), (true, false), (false, false)] {
        let desc = super::super::shell::shell_spec(super::super::shell::ShellKind::of(windows), background).description;
        assert!(desc.contains("read-type call placed after shell"), "{windows}/{background}: {desc}");
    }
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

/// The instruction a completion notice carries for each kind of end: completed, a non-zero exit that stays completed,
/// cancelled, timed out, a signal death and no exit status.
#[test]
fn the_completion_instruction_names_how_the_task_ended() {
    for (status, code, want) in [
        ("completed", Some(0), "Shell task completed (exit 0)"),
        ("completed", Some(3), "Shell task completed (exit 3)"),
        ("cancelled", Some(137), "Shell task was cancelled (exit 137)"),
        ("failed", Some(124), "Shell task failed (exit 124)"),
        ("failed", None, "Shell task failed (exit n/a)"),
    ] {
        assert_eq!(super::super::jobs::completion_instruction(status, code), want, "{status} {code:?}");
    }
}
