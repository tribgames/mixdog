//! A question of a session another chat handed work to: the chat shows it, an answer given there reaches the asking session, and the
//! chat keeps the answered copy.

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::rooms::ids::room_member_session_id;
use mixdog_protocol::ApprovalResolution;
use mixdog_store::schema::record::Header;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::SessionHandle;
use super::delegated_host::DelegatedApprovalHost;
use super::runtime_hooks::HandoffQuestionsHub;
use super::runtime_hooks::RuntimeHooks;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::lock;
use super::tests::request;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

struct World {
    rig: Rig,
    directory: Arc<SessionDirectory>,
    host: Arc<DelegatedApprovalHost>,
    hub: Arc<HandoffQuestionsHub>,
    resolved: Arc<Mutex<Option<ApprovalResolution>>>,
    settled: Arc<tokio::sync::Notify>,
}

/// A core whose runs ask one question and end once it is settled.
fn world() -> World {
    let rig = Rig::new();
    let (resolved, settled): (Arc<Mutex<Option<ApprovalResolution>>>, Arc<tokio::sync::Notify>) = Default::default();
    let (seen, done) = (resolved.clone(), settled.clone());
    rig.set_script(Arc::new(move |run| {
        let (seen, done) = (seen.clone(), done.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let options = json!([{ "label": "Yes", "description": "Push it" }, { "label": "No", "description": "Hold it" }]);
            let ask = ApprovalAsk {
                kind: ApprovalKind::UserInput,
                call_id: Some(mixdog_protocol::ToolCallId::from("ask-1")),
                tool: Some("ask_user".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "questions": [{ "question": "Push?", "header": "Push", "options": options }] }),
                remember: Vec::new(),
                expires_after: None,
            };
            let resolution = run.port.request(ask).await;
            *lock(&seen) = Some(resolution);
            done.notify_waiters();
            RunOutcome::Completed(Default::default())
        })
    }));
    let host = DelegatedApprovalHost::new();
    let hub = HandoffQuestionsHub::new(host.clone());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runtime_hooks = hub.clone();
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    World { rig, directory, host, hub, resolved, settled }
}

async fn chat(world: &World, id: &str) -> (ThreadId, Arc<SessionHandle>) {
    let mut header = Header::new();
    header.insert("createdAt".into(), json!(1));
    header.insert("updatedAt".into(), json!(1));
    let id = ThreadId::from(id.to_owned());
    world.directory.create_with_id(id.clone(), header, json!({})).await.expect("the chat");
    let handle = world.directory.handle(&id).expect("loaded");
    (id, handle)
}

async fn shown(world: &World, chat: &ThreadId, handle: &SessionHandle, want: impl Fn(&[Value]) -> bool + Send + Sync) -> Vec<Value> {
    eventually_on!(&[&handle.cell.stepped], || {
        let questions = world.directory.member_handoff_questions(chat);
        want(&questions).then_some(questions)
    })
    .await
}

async fn answer(world: &World, thread: &ThreadId, id: &str) -> bool {
    let result = json!({ "approved": true, "answers": [{ "selected": ["Yes"] }] });
    let params = json!({ "threadId": thread, "approvalId": id, "result": result });
    let mixdog_core_api::Reply::Value(value) = world.directory.request(request("thread/approval/answer", params, "op-answer")).await.expect("answered") else {
        panic!("an answer replies a value")
    };
    value["accepted"] == true
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_of_a_task_is_answered_in_the_chat_that_handed_it_over() {
    let world = world();
    let (home, handle) = chat(&world, "sess_home_lead").await;
    let task = start_thread(&world.directory).await;
    world.host.note_handoff(&json!({ "runId": "run-1", "taskSessionId": task.id, "homeSessionId": home, "title": "Fix the build" }));
    turn(&task, "go", "op-1").await;

    let questions = shown(&world, &home, &handle, |questions| !questions.is_empty()).await;
    let [question] = questions.as_slice() else { panic!("one copy: {questions:?}") };
    assert_eq!((&question["kind"], &question["sessionId"], &question["surfaceSessionId"]), (&json!("question"), &json!(task.id), &json!(home)));
    assert_eq!(question["handoff"]["title"], "Fix the build");
    assert_eq!(question["args"]["questions"][0]["question"], "Push?");

    world.directory.release(&home).await;
    assert!(world.directory.handle(&home).is_some(), "a chat that shows a waiting question stays loaded");
    let settled = world.settled.notified();
    let id = question["id"].as_str().expect("an id").to_owned();
    assert!(!answer(&world, &task.id, "itm_unknown").await, "an unknown id answers nothing");
    assert!(answer(&world, &home, &id).await, "the chat's answer reaches the task");
    settled.await;
    let Some(ApprovalResolution::Decided { decision, .. }) = lock(&world.resolved).clone() else { panic!("the task's call was answered") };
    assert!(decision.approved);

    let records = shown(&world, &home, &handle, |questions| questions.iter().any(|question| question["record"].is_string())).await;
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["record"], "User has answered your questions: \"Push?\"=\"Yes\". You can now continue with these answers in mind.");
    assert!(!answer(&world, &home, &id).await, "an answered copy is not answered again");
    world.directory.release(&home).await;
    assert!(world.directory.handle(&home).is_none(), "nothing waits in it any more");
}

/// What a runtime shows is what waits now: a chat opened cold shows it from its first view, and once it has left, nothing of the
/// question reaches the chat again. On one thread, so nothing runs between a call's return and the look at what it left.
#[tokio::test]
async fn a_chat_opened_cold_shows_what_waits_at_once_and_a_settled_question_never_loads_it_again() {
    let world = world();
    let (home, _) = chat(&world, "sess_home_lead").await;
    world.directory.release(&home).await;
    let task = start_thread(&world.directory).await;
    world.host.note_handoff(&json!({ "runId": "run-1", "taskSessionId": task.id, "homeSessionId": home, "title": "" }));
    turn(&task, "go", "op-1").await;
    let id = eventually_on!(&[&task.cell.stepped], || world.hub.waiting_questions(&home).first().map(|question| question["id"].clone())).await;

    // A runtime that ended before anything it was offered was told.
    world.hub.started(&home, u64::MAX, Arc::default());
    world.hub.stopped(&home, u64::MAX);
    for _ in 0..256 {
        tokio::task::yield_now().await;
    }
    assert!(world.directory.handle(&home).is_none(), "what was owed to a gone runtime loads no chat");

    world.directory.open_for_record(&home, &CallContext::internal("test")).await.expect("opened");
    let shown = world.directory.member_handoff_questions(&home);
    assert_eq!(shown.iter().map(|question| &question["id"]).collect::<Vec<_>>(), [&id]);
    world.directory.release(&home).await;
    assert!(world.directory.handle(&home).is_some(), "it stays while the question waits");

    let settled = world.settled.notified();
    assert!(answer(&world, &home, id.as_str().expect("an id")).await);
    settled.await;
    world.directory.release(&home).await;
    assert!(world.directory.handle(&home).is_none());
    world.directory.open_for_record(&home, &CallContext::internal("test")).await.expect("opened again");
    assert!(world.directory.member_handoff_questions(&home).is_empty());
}

/// The room shows its members' copies on its own log, so the answer names the log; a member's chat that is not loaded stays so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_question_of_an_unloaded_room_members_task_is_told_to_the_room_and_answered_on_its_log() {
    let world = world();
    let rooms: Arc<dyn super::RoomMemberEvents> = world.rig.room_members.clone();
    assert!(world.host.bind_rooms(&rooms).is_ok());
    let (member, _) = chat(&world, &room_member_session_id("room01", "gh").expect("member id")).await;
    world.directory.release(&member).await;
    assert!(world.directory.handle(&member).is_none());
    let task = start_thread(&world.directory).await;
    world.host.note_handoff(&json!({ "runId": "run-1", "taskSessionId": task.id, "homeSessionId": member, "title": "" }));
    turn(&task, "go", "op-1").await;
    let (moved, changed) = (&world.rig.room_members.moved, &world.rig.room_members.changed);
    eventually_on!(&[changed], || (lock(moved).as_slice() == ["room01"]).then_some(())).await;
    let questions = world.hub.waiting_questions(&member);
    let settled = world.settled.notified();
    assert!(answer(&world, &ThreadId::from("sess_room_room01"), questions[0]["id"].as_str().expect("an id")).await);
    settled.await;
    eventually_on!(&[changed], || (lock(moved).as_slice() == ["room01", "room01"]).then_some(())).await;
    assert!(world.hub.waiting_questions(&member).is_empty());
    assert!(world.directory.handle(&member).is_none());
}
