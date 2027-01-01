//! What a person finds again when the core ended under their conversations: the built `mixdogd` is started, killed by the system
//! at a chosen moment (or replaced as an update replaces it) and started again on the same folders, with a scripted model.
#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the tests lay out folders and run the core as a process")]

mod machine;
mod model;

use std::path::Path;
use std::sync::atomic::Ordering::SeqCst;

use machine::Core;
use machine::Machine;
use machine::count;
use machine::until;
use mixdog_app_server_client::ThreadId;
use model::Ask;
use model::Reply;
use serde_json::Value;
use serde_json::json;

/// What an owner reads of an agent the core's end cut.
const HELPER_CUT: &str = "the daemon restarted while this agent task was running";
/// What the owner of a background tool call the core's end cut reads.
const CALL_CUT: &str = "the daemon restarted while this tool call was running";
const SUMMARY: &str = "## Goal\nThe door by the sea.";
const RECAP: &str = "door|fact\nThe user asked to remember the door, and the assistant noted that it is by the sea.";

/// A command that notes in `file` that it ran, and then goes on for longer than any test.
fn goes_on(file: &str) -> Value {
    json!({ "command": if cfg!(windows) { format!("Add-Content {file} ran; Start-Sleep 600") } else { format!("echo ran >> {file}; sleep 600") } })
}

/// An answer long enough that a summary of the conversation is shorter. The end of a full conversation is kept beside its summary, so
/// one that is to be summarized by itself needs `times` more: a debug core takes over a second for that long an answer, so only it does.
fn at_length(times: usize) -> String {
    format!("Noted. {}", "The door is by the sea. ".repeat(1_500 * times))
}

fn ask_helper() -> Reply {
    Reply::call("agent", json!({ "action": "spawn", "agent": "worker", "tag": "helper", "prompt": "count the files" }))
}

/// A search whose explorer is never answered, and the message during which it goes on in the background.
async fn search_in_background(machine: &Machine, core: &Core, thread: &ThreadId) {
    core.send(thread, "look around").await;
    core.told_when(thread, "the explorer's search", |_| !machine.model.asked(is_search).is_empty()).await;
    core.send(thread, "do not wait").await;
    core.told_when(thread, "the search in the background", |told| count(told, "task_call_") > 0 && told.last().is_some_and(|last| last.contains("Noted")))
        .await;
}

fn look_around() -> Reply {
    Reply::call("explore", json!({ "query": ["where is the hidden door"] }))
}

fn is_search(ask: &Ask) -> bool {
    ask.all().contains("where is the hidden door") && !ask.all().contains("look around")
}

async fn ran(project: &Path, file: &str) {
    until(file, async || std::fs::read_to_string(project.join(file)).ok().filter(|text| text.contains("ran"))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_and_a_tool_cut_by_a_kill_say_so_once_and_the_waiting_messages_go_on() {
    let machine = Machine::new(json!({}), |ask| match ask.last() {
        last if last.contains("and then") => Reply::text("Went on."),
        last if last.contains("tell me") => Reply::held("Half an answer"),
        last if last.contains("run it") => Reply::call("shell", goes_on("tool.txt")),
        _ => Reply::text("Noted"),
    });
    let core = machine.start().await;
    let (answer, tool) = (core.conversation(&machine).await, core.conversation(&machine).await);
    for (thread, prompt) in [(&answer, "tell me"), (&tool, "run it")] {
        core.open(thread).await;
        core.send(thread, prompt).await;
    }
    core.shows(&answer, "Half an answer").await;
    ran(&machine.project, "tool.txt").await;
    for thread in [&answer, &tool] {
        assert_eq!(core.send(thread, "and then").await["kind"], "queued");
    }
    core.kill().await;

    let core = machine.start().await;
    for thread in [&answer, &tool] {
        core.open(thread).await;
        let told = core.told_when(thread, "the waiting message's answer", |told| count(told, "Went on.") > 0).await;
        assert_eq!((core.cuts(thread).await, count(&told, "and then"), count(&told, "Went on.")), (1, 1, 1), "{told:#?}");
    }
    assert_eq!(std::fs::read_to_string(machine.project.join("tool.txt")).expect("the tool's note").matches("ran").count(), 1, "the tool ran again");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_update_hands_over_an_answer_a_goal_a_waiting_message_a_command_and_an_agent() {
    let machine = Machine::new(json!({}), |ask| match ask.last() {
        last if last.contains("and then") => Reply::text("Went on."),
        last if last.contains("tell me") => Reply::held("Half an answer"),
        last if last.contains("start it") => {
            let mut input = goes_on("command.txt");
            input["background"] = json!(true);
            Reply::call("shell", input)
        }
        last if last.contains("ask a helper") => ask_helper(),
        last if last.contains("count the files") => Reply::held("Counting"),
        _ if is_search(ask) => Reply::held("Looking"),
        last if last.contains("look around") => look_around(),
        _ if ask.all().contains("Ship it") => Reply::held("Shipping"),
        _ => Reply::text("Noted"),
    });
    let core = machine.start().await;
    let mut threads = Vec::new();
    for prompt in ["tell me", "start it", "ask a helper"] {
        let thread = core.conversation(&machine).await;
        core.open(&thread).await;
        core.send(&thread, prompt).await;
        threads.push(thread);
    }
    let goal = core.conversation(&machine).await;
    core.open(&goal).await;
    core.call("thread/goal/set", json!({ "threadId": goal, "goal": "Ship it" })).await;
    core.shows(&threads[0], "Half an answer").await;
    core.send(&threads[0], "and then").await;
    ran(&machine.project, "command.txt").await;
    until("the helper's work", async || (!machine.model.asked(|ask| ask.last().contains("count the files")).is_empty()).then_some(())).await;
    until("the goal's turn", async || (!machine.model.asked(|ask| ask.all().contains("Ship it")).is_empty()).then_some(())).await;
    for thread in &threads[1..] {
        core.told_when(thread, "the turn's answer", |told| count(told, "Noted") > 0).await;
    }
    let search = core.conversation(&machine).await;
    core.open(&search).await;
    search_in_background(&machine, &core, &search).await;
    threads.push(search);

    machine.install("two");
    let token = machine.ensure("two", None).await.expect_err("work runs");
    machine.ensure("two", Some(&token)).await.expect("the core is replaced");
    drop(core);
    let core = machine.connect(None).await;
    until("the goal goes on", async || (machine.model.asked(|ask| ask.all().contains("Ship it")).len() > 1).then_some(())).await;
    for thread in &threads {
        core.open(thread).await;
    }
    let told = core.told_when(&threads[0], "the waiting message's answer", |told| count(told, "Went on.") > 0).await;
    assert_eq!((core.cuts(&threads[0]).await, count(&told, "and then"), count(&told, "Went on.")), (1, 1, 1), "{told:#?}");
    // The end of a command an earlier core ran wakes nobody: the next turn is told it.
    machine.command_end_stored().await;
    core.send(&threads[1], "what became of it").await;
    core.send(&threads[3], "what became of it").await;
    for (thread, end) in [(&threads[1], "closed or was updated while"), (&threads[2], HELPER_CUT), (&threads[3], CALL_CUT)] {
        let told = core.told_when(thread, end, |told| count(told, end) > 0 && told.last().is_some_and(|last| last.contains("Noted"))).await;
        assert_eq!(count(&told, end), 1, "{told:#?}");
    }
    for thread in &threads[2..] {
        let cards = core.ends_shown(thread).await;
        assert_eq!(cards.len(), 1, "{cards:#?}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_a_kill_cut_leaves_the_conversation_whole_and_one_asked_for_is_not_forgotten() {
    // No summary is written ahead: one is asked for when the conversation is full.
    let settings = json!({ "compaction": { "precompute": false } });
    let killed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let again = killed.clone();
    let machine = Machine::new(settings, move |ask| match ask.last() {
        _ if ask.is_summary() && again.load(SeqCst) => Reply::text(SUMMARY),
        _ if ask.is_summary() => Reply::held("## Goal"),
        _ if ask.is_recap() => Reply::text(RECAP),
        last if last.contains("tell me") => Reply::held("Half an answer"),
        last if last.contains("remember everything") => Reply::text(&at_length(7)),
        last if last.contains("remember") => Reply::text(&at_length(1)),
        last if last.contains("fill it") => Reply::call("shell", json!({ "command": "echo full" })).after(499_995),
        _ => Reply::text("Noted"),
    });
    let core = machine.start().await;
    let mut threads = Vec::new();
    for prompt in ["remember everything", "remember the door", "remember the door", "remember the door"] {
        let thread = core.conversation(&machine).await;
        core.open(&thread).await;
        core.send(&thread, prompt).await;
        threads.push(thread);
    }
    for thread in &threads {
        core.told_when(thread, "an answer", |told| count(told, "Noted") > 0).await;
    }
    core.send(&threads[0], "fill it").await;
    until("the automatic one", async || (!machine.model.asked(|ask| ask.is_summary()).is_empty()).then_some(())).await;
    let ask = json!({ "threadId": threads[1], "options": { "recoverAgent": true } });
    let client = core.client.clone();
    tokio::spawn(async move { client.call_raw("thread/compact/start", ask, Default::default()).await });
    until("the one asked for", async || (machine.model.asked(|ask| ask.is_summary()).len() > 1).then_some(())).await;
    // The person asks for the one, the model for the other.
    for (thread, options) in [(&threads[2], json!({ "recoverAgent": true })), (&threads[3], json!({ "afterTurn": true }))] {
        core.send(thread, "tell me").await;
        core.shows(thread, "Half an answer").await;
        core.call("thread/compact/start", json!({ "threadId": thread, "options": options })).await;
    }
    core.kill().await;
    killed.store(true, SeqCst);

    let core = machine.start().await;
    for thread in &threads {
        core.open(thread).await;
    }
    let summaries = || machine.model.asked(|ask| ask.is_summary()).len();
    for thread in &threads[1..] {
        core.told_when(thread, "the summary asked for", |told| count(told, SUMMARY) > 0).await;
    }
    assert_eq!(summaries(), 5, "one cut by the kill, one asked for before it, that one again and the two that waited");
    let told = core.told(&threads[0]).await;
    assert_eq!((core.cuts(&threads[0]).await, count(&told, "remember everything"), count(&told, "[exit code: 0]")), (1, 1, 1), "{told:#?}");
    core.kill().await;

    // Made once, it is not made again.
    let core = machine.start().await;
    for thread in &threads {
        core.open(thread).await;
        core.send(thread, "still there").await;
    }
    for (thread, cuts) in threads.iter().zip([1, 0, 1, 1]) {
        core.told_when(thread, "the next answer", |told| told.iter().skip_while(|line| !line.contains("still there")).any(|line| line.contains("Noted"))).await;
        assert_eq!(core.cuts(thread).await, cuts);
    }
    assert_eq!(summaries(), 6, "the full conversation's next turn is the only one to summarize");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_whose_core_dies_right_after_its_commit_is_not_made_again() {
    let machine = Machine::new(json!({ "compaction": { "precompute": false } }), |ask| match ask.last() {
        _ if ask.is_summary() => Reply::text(SUMMARY),
        _ if ask.is_recap() => Reply::text(RECAP),
        last if last.contains("remember") => Reply::text(&at_length(1)),
        _ => Reply::text("Noted"),
    });
    let core = machine.start_with(&[("MIXDOG_NEW_TASK_CRASH_AT", "compaction-committed")]).await;
    let thread = &core.conversation(&machine).await;
    core.open(thread).await;
    core.send(thread, "remember the green door").await;
    core.told_when(thread, "an answer", |told| told.last().is_some_and(|last| last.contains("The door is by the sea"))).await;
    let (client, ask) = (core.client.clone(), json!({ "threadId": thread, "options": { "recoverAgent": true } }));
    tokio::spawn(async move { client.call_raw("thread/compact/start", ask, Default::default()).await });
    core.crashed().await;
    let core = machine.start().await;
    core.open(thread).await;
    core.send(thread, "and now").await;
    core.told_when(thread, "the next answer", |told| told.iter().skip_while(|line| !line.contains("and now")).any(|line| line.contains("Noted"))).await;
    assert_eq!(machine.model.asked(|ask| ask.is_summary()).len(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_command_and_an_agent_a_kill_cut_are_told_once_though_another_program_has_their_process_ids() {
    let machine = Machine::new(json!({}), |ask| match ask.last() {
        last if last.contains("start it") => {
            let mut input = goes_on("command.txt");
            input["background"] = json!(true);
            Reply::call("shell", input)
        }
        last if last.contains("ask a helper") => ask_helper(),
        last if last.contains("count the files") => Reply::held("Counting"),
        _ if is_search(ask) => Reply::held("Looking"),
        last if last.contains("look around") => look_around(),
        _ => Reply::text("Noted"),
    });
    let core = machine.start().await;
    let mut threads = Vec::new();
    for prompt in ["start it", "ask a helper"] {
        let thread = core.conversation(&machine).await;
        core.open(&thread).await;
        core.send(&thread, prompt).await;
        core.told_when(&thread, "the turn's answer", |told| count(told, "Noted") == 1).await;
        threads.push(thread);
    }
    ran(&machine.project, "command.txt").await;
    until("the helper's work", async || (!machine.model.asked(|ask| ask.last().contains("count the files")).is_empty()).then_some(())).await;
    let search = core.conversation(&machine).await;
    core.open(&search).await;
    search_in_background(&machine, &core, &search).await;
    threads.push(search);
    core.kill().await;
    machine.reuse_process_ids();

    for start in 0..2 {
        let core = machine.start().await;
        machine.command_end_stored().await;
        for (thread, end) in threads.iter().zip(["its outcome was lost", HELPER_CUT, CALL_CUT]) {
            core.open(thread).await;
            core.send(thread, "what became of it").await;
            let told = core
                .told_when(thread, end, |told| {
                    count(told, end) > 0 && count(told, "what became of it") > start && told.last().is_some_and(|last| last.contains("Noted"))
                })
                .await;
            assert_eq!(count(&told, end), 1, "{told:#?}");
        }
        core.kill().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_whose_core_dies_before_or_after_the_owner_has_it_reaches_the_owner_once() {
    let (go, held) = std::sync::mpsc::channel();
    let held = std::sync::Mutex::new(held);
    let machine = Machine::new(json!({}), move |ask| match ask.last() {
        last if last.contains("ask a helper") => ask_helper(),
        last if last.contains("count the files") => {
            held.lock().expect("one helper").recv().expect("the test lets the helper end");
            Reply::text("There are 42 files.")
        }
        _ => Reply::text("Noted"),
    });
    let core = machine.start_with(&[("MIXDOG_NEW_TASK_CRASH_AT", "agent-report-unstored")]).await;
    let thread = core.conversation(&machine).await;
    core.open(&thread).await;
    core.send(&thread, "ask a helper").await;
    core.told_when(&thread, "the turn's answer", |told| count(told, "Noted") == 1).await;
    go.send(()).expect("the helper waits");
    core.crashed().await;
    // Nobody opened the conversation in this core.
    machine::crashed(machine.spawn(&[("MIXDOG_NEW_TASK_CRASH_AT", "agent-report-stored")])).await;

    let core = machine.start().await;
    core.open(&thread).await;
    let told = core.told_when(&thread, "the answer to the report", |told| count(told, "Noted") > 1).await;
    assert_eq!(count(&told, "There are 42 files."), 1, "{told:#?}");
}
