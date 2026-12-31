#![allow(clippy::disallowed_methods, reason = "test setup: writes the settings a user's setup would have")]

use std::time::Duration;

use mixdog_app_server_client::api::Connector;
use mixdog_app_server_client::api::Target;
use mixdog_app_server_client::api::TransportEvent;
use mixdog_app_server_client::api::TransportHalves;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::ids::ThreadId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;

use super::*;

const FINAL: &str = "The final answer of the sent turn.";
/// Each wait of this test: a composition, a turn, a report.
const LIMIT: Duration = Duration::from_secs(60);

/// What the served model says to a request's body: the assistant delta of its answer.
type Answer = Arc<dyn Fn(&Value) -> Value + Send + Sync>;

/// Whether the request's conversation holds the prompt `sent`.
fn holds_prompt(body: &Value, sent: &str) -> bool {
    body["messages"].as_array().into_iter().flatten().any(|m| m["role"] == "user" && m["content"].to_string().contains(sent))
}

/// The OpenAI chat endpoint the seeded provider calls.
async fn serve(listener: tokio::net::TcpListener, answer: Answer) {
    loop {
        let Ok((mut socket, _)) = listener.accept().await else { return };
        let answer = answer.clone();
        tokio::spawn(async move {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 8192];
            let body_start = loop {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..read]);
                if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    break at + 4;
                }
            };
            let head = String::from_utf8_lossy(&buf[..body_start]).to_lowercase();
            let length: usize = head.lines().find_map(|line| line.strip_prefix("content-length:")).and_then(|n| n.trim().parse().ok()).unwrap_or(0);
            while buf.len() < body_start + length {
                let read = socket.read(&mut chunk).await.unwrap_or(0);
                if read == 0 {
                    return;
                }
                buf.extend_from_slice(&chunk[..read]);
            }
            let body: Value = serde_json::from_slice(&buf[body_start..body_start + length]).unwrap_or(Value::Null);
            let said = answer(&body);
            let finish = if said.get("tool_calls").is_some() { "tool_calls" } else { "stop" };
            let chunk = |delta: Value, finish: Value| json!({ "id": "c1", "object": "chat.completion.chunk", "model": "test-model", "choices": [{ "index": 0, "delta": delta, "finish_reason": finish }] });
            let events = [
                chunk(said, Value::Null),
                chunk(json!({}), json!(finish)),
                json!({ "id": "c1", "object": "chat.completion.chunk", "model": "test-model", "choices": [], "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 } }),
            ];
            let mut sse: String = events.iter().map(|event| format!("data: {event}\n\n")).collect();
            sse.push_str("data: [DONE]\n\n");
            let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}", sse.len());
            let _ = socket.write_all(reply.as_bytes()).await;
        });
    }
}

/// Waits for `runtime`'s next state change, failing with `what` at the deadline or when the runtime goes away.
async fn next_change(changes: &mut tokio::sync::mpsc::UnboundedReceiver<()>, what: &str) {
    match tokio::time::timeout(LIMIT, changes.recv()).await {
        Ok(Some(())) => {}
        Ok(None) => panic!("the runtime closed while waiting for {what}"),
        Err(_) => panic!("timed out after {LIMIT:?} waiting for {what}"),
    }
}

/// The bot's home chat and the session it sends to.
const HOME: &str = "sess_home_ann";
const TARGET: &str = "sess_b";

/// The settings in `dir` of a user signed in to the provider at `base`, with the bot `ann`.
pub(super) fn seed_bot(dir: &Path, base: &str) {
    let bot_id = "ann";
    let data = dir.join("data");
    std::fs::create_dir_all(&data).unwrap();
    // The provider a user signed in, answering here; the bot as its folder holds it.
    crate::compose_test_support::seed_default_model(&data);
    let settings = std::fs::read_to_string(data.join("mixdog-config.json")).unwrap().replace("http://127.0.0.1:9", base);
    std::fs::write(data.join("mixdog-config.json"), settings).unwrap();
    let bot_dir = data.join("agents").join(bot_id);
    std::fs::create_dir_all(&bot_dir).unwrap();
    std::fs::write(bot_dir.join("agent.json"), json!({ "name": "Ann" }).to_string()).unwrap();
    std::fs::write(bot_dir.join("AGENT.md"), "---\nkind: bot\n---\n\nYou help with builds.\n").unwrap();
}

pub(super) async fn composed(dir: &Path) -> (ComposedCore, Arc<mixdog_app_server::Outgoing>) {
    let data = dir.join("data");
    let tokens = mixdog_rt::testing::tokens();
    let stop = mixdog_rt::CancellationToken::new();
    let config = tests::config_without_postgres(
        &data,
        dir,
        crate::daemon_log::DaemonLog::new(data.join("daemon.log"), tokens.maintenance_io, stop.clone()),
        stop,
        "the send test installs no PostgreSQL",
    );
    let outgoing = config.outgoing.clone();
    let core = tokio::time::timeout(LIMIT, compose(&tokens, config)).await.expect("the core composed within the limit").expect("the core composes");
    (core, outgoing)
}

/// A chat on the seeded route.
pub(super) async fn create_chat(core: &ComposedCore, dir: &Path, id: &str) {
    let mut header = Map::new();
    if id != TARGET {
        header.insert("sourceType".into(), json!("exec"));
    }
    header.insert("title".into(), json!(if id == TARGET { "Title sess_b" } else { "" }));
    header.insert("provider".into(), json!("custom-test"));
    header.insert("model".into(), json!("test-model"));
    header.insert("cwd".into(), json!(dir.to_string_lossy()));
    core.real.directory.create_with_id(ThreadId::from(id), header, json!({})).await.unwrap_or_else(|e| panic!("create {id}: {e:?}"));
}

/// The bot sends `prompt` to session `target` from its chat `from`; the tool's answer.
async fn send_from(core: &ComposedCore, dir: &Path, from: &str, target: &str, prompt: &str) -> String {
    let tokens = mixdog_rt::testing::tokens();
    let tool = core.real.tool_pool.iter().find(|tool| tool.spec().name == "session").expect("the composed core has the session tool");
    let ctx = ToolContext {
        call_id: mixdog_protocol::ToolCallId::from("call-1"),
        thread_id: ThreadId::from(from),
        turn_id: mixdog_protocol::TurnId::from("r"),
        tool: "session".into(),
        cwd: mixdog_core_api::domain::common::AbsPath::new(dir.to_owned()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: mixdog_rt::CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: core.file_service.clone(),
        processes: Arc::new(core.local_processes().clone()),
        options: Default::default(),
        review: Some(core.real.turn_review.clone()),
    };
    let out = tool.call(&ctx, json!({ "action": "send", "session_id": target, "prompt": prompt })).await.expect("the send is accepted");
    let [ToolPart::Text(text)] = &out.parts[..] else { panic!("one text part: {:?}", out.parts) };
    text.clone()
}

#[test]
fn a_bots_send_through_the_composed_core_reports_the_final_answer_to_its_home() {
    crate::compose_test_support::on_marked_runtime(the_send_reports_home());
}

async fn the_send_reports_home() {
    let final_text = FINAL.to_owned();
    let (caller, target) = (ThreadId::from(HOME), ThreadId::from(TARGET));
    let prompt = "Please check the build.";
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    // The sent turn (its input carries the sent prompt) answers the final text; any other turn (the bot's own, woken by the report)
    // answers something else, so the final text in the bot's chat is the report's.
    let answer: Answer = Arc::new(move |body| json!({ "role": "assistant", "content": if holds_prompt(body, prompt) { FINAL } else { "Noted." } }));
    let server = tokio::spawn(serve(listener, answer));
    seed_bot(dir.path(), &base);
    let (core, _) = composed(dir.path()).await;
    create_chat(&core, dir.path(), HOME).await;
    create_chat(&core, dir.path(), TARGET).await;

    let outcome = async {
        let directory = core.real.directory.clone();
        let (sent_runtime, home_runtime) =
            (directory.report_runtime(&target).await.expect("the target's runtime"), directory.report_runtime(&caller).await.expect("the home's runtime"));
        let (mut sent_changes, mut home_changes) = (sent_runtime.subscribe(), home_runtime.subscribe());
        let opened = mixdog_core_api::call::CallContext::internal("test");
        let target_handle = directory.open_handle(&target, &opened).await.expect("the target");
        let home_handle = directory.open_handle(&caller, &opened).await.expect("the home");

        let text = send_from(&core, dir.path(), HOME, TARGET, prompt).await;
        // The send's id is minted per call.
        let send_id = serde_json::from_str::<Value>(&text).unwrap()["sendId"].as_str().expect("a send id").to_owned();
        assert_eq!(text.replace(&send_id, "<send>"), r#"{"sessionId":"sess_b","accepted":true,"sendId":"<send>","reportsBack":true,"hop":1}"#);

        // The sent turn runs to its end, on its final answer.
        loop {
            let messages = target_handle.model_messages(None).await.unwrap();
            if !sent_runtime.busy() && messages.iter().any(|m| m["role"] == "assistant" && m["content"].to_string().contains(&final_text)) {
                break;
            }
            let what = format!("the sent turn to end on its final answer (busy: {}, messages: {messages:?})", sent_runtime.busy());
            next_change(&mut sent_changes, &what).await;
        }
        // Its report reaches the bot's home chat, carrying that final answer (the bot's own reply to it says something else).
        loop {
            let home = home_handle.model_messages(None).await.unwrap();
            if home.iter().any(|m| m["content"].to_string().contains(&final_text)) {
                break;
            }
            next_change(&mut home_changes, &format!("the report to reach the bot's home chat (messages: {home:?})")).await;
        }
    };
    use futures::FutureExt;
    let result = std::panic::AssertUnwindSafe(outcome).catch_unwind().await;
    let stuck = diagnosed_stop(&core).await;
    server.abort();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
    assert!(stuck.is_empty(), "the stop phases that did not end within {STEP_LIMIT:?}: {stuck:?}");
}

#[test]
fn a_question_a_room_shows_is_answered_there_after_the_member_that_handed_the_work_out_went_idle() {
    crate::compose_test_support::on_marked_runtime(the_room_answers_the_question());
}

/// The person's desktop, connected to a composed core: it watches no chat until it asks for one.
struct Desktop {
    halves: TransportHalves,
    calls: u64,
}

impl Desktop {
    async fn connect(server: &Arc<dyn Connector>) -> Self {
        let halves = server.open(&Target { id: "in-process".into() }).await.expect("a connection");
        let mut desktop = Self { halves, calls: 0 };
        let info = json!({ "name": "desktop", "version": mixdog_rt::app_version(), "kind": "desktop" });
        desktop.call("initialize", json!({ "clientInfo": info, "capabilities": { "approvalsInbox": true } })).await;
        desktop
    }

    /// The next frame `wanted` takes.
    async fn frame(&mut self, what: &str, wanted: impl Fn(&Value) -> bool) -> Value {
        let read = async {
            loop {
                let TransportEvent::Frame(text) = self.halves.reader.recv().await else { panic!("the server closed before {what}") };
                let frame: Value = serde_json::from_str(&text).expect("a frame");
                if wanted(&frame) {
                    return frame;
                }
            }
        };
        tokio::time::timeout(LIMIT, read).await.unwrap_or_else(|_| panic!("{what} did not come within {LIMIT:?}"))
    }

    async fn call(&mut self, method: &str, params: Value) -> Value {
        self.calls += 1;
        let id = self.calls;
        self.halves.writer.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string()).await.expect("send");
        let reply = self.frame(method, |frame| frame["id"] == id && frame.get("method").is_none()).await;
        assert!(reply.get("result").is_some(), "{method}: {reply}");
        reply["result"].clone()
    }

    /// The id of the first question the view of room log `log` shows.
    async fn room_question(&mut self, log: &str) -> Value {
        const QUESTION: &str = "/params/value/handoffQuestions/0/id";
        let shown = |frame: &Value| frame["method"] == "thread/roomView/updated" && frame["params"]["threadId"] == log && frame.pointer(QUESTION).is_some();
        self.frame("a question in the room", shown).await.pointer(QUESTION).cloned().expect("just seen")
    }
}

/// A room's member sends work to a session, whose turn asks a question. The person watches the room's log; the member's own chat is
/// watched by nobody.
async fn the_room_answers_the_question() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let options = json!([{ "label": "Yes", "description": "Push it" }, { "label": "No", "description": "Hold it" }]);
    let arguments = json!({ "questions": [{ "question": "Push?", "header": "Push", "options": options }] }).to_string();
    // The turn that takes a prompt in and has the tool asks the question; what follows an answer ends the turn.
    let answer: Answer = Arc::new(move |body| {
        let asks = body["tools"].as_array().into_iter().flatten().any(|tool| tool["function"]["name"] == "ask_user");
        let last = body["messages"].as_array().and_then(|messages| messages.last()).map(|message| message["role"].clone());
        if !asks || last != Some(json!("user")) {
            return json!({ "role": "assistant", "content": "Noted." });
        }
        json!({ "role": "assistant", "tool_calls": [{ "index": 0, "id": "call-ask", "type": "function", "function": { "name": "ask_user", "arguments": arguments } }] })
    });
    let server = tokio::spawn(serve(listener, answer));
    seed_bot(dir.path(), &base);
    let (core, outgoing) = composed(dir.path()).await;
    let core = Arc::new(core);
    let (connector, shutdown) = crate::server::serve_in_process(core.clone(), outgoing).expect("the in-process server");
    let outcome = async {
        let mut desktop = Desktop::connect(&connector).await;
        let config = json!({ "name": "Release", "members": ["lead", "ann"] });
        let room = desktop.call("room/create", json!({ "opId": "01900000-0000-7000-8000-000000000001", "input": config })).await;
        let log = room["sessionId"].as_str().expect("the room's log").to_owned();
        desktop.call("thread/resume", json!({ "threadId": log, "window": { "lastItems": 10 } })).await;
        let member = mixdog_core_base::rooms::ids::room_member_session_id(room["roomId"].as_str().expect("its id"), "ann").expect("the member's chat");
        create_chat(&core, dir.path(), &member).await;
        // The asking session is started as the app starts one, so it has its tools.
        let draft = json!({ "route": { "provider": "custom-test", "model": "test-model" } });
        let start = json!({ "opId": "01900000-0000-7000-8000-000000000002", "kind": "project", "projectPath": dir.path(), "draft": draft });
        let asking = desktop.call("thread/start", start).await["thread"]["id"].as_str().expect("its id").to_owned();
        send_from(&core, dir.path(), &member, &asking, "Please push the build.").await;
        let question = desktop.room_question(&log).await;

        // What the idle clock does with the member's chat.
        core.real.directory.release(&ThreadId::from(member.as_str())).await;
        let yes = json!({ "approved": true, "answers": [{ "selected": ["Yes"] }] });
        let answered = desktop.call("thread/approval/answer", json!({ "threadId": log, "approvalId": question, "result": yes })).await;
        assert_eq!(answered["accepted"], true, "the room's answer reaches the asking session");
    };
    use futures::FutureExt;
    let result = std::panic::AssertUnwindSafe(outcome).catch_unwind().await;
    shutdown.run().await;
    server.abort();
    if let Err(panic) = result {
        std::panic::resume_unwind(panic);
    }
}

/// Diagnostic bound of each phase of [`diagnosed_stop`].
const STEP_LIMIT: Duration = Duration::from_secs(10);

async fn timed(name: &'static str, step: impl std::future::Future<Output = ()>, stuck: &mut Vec<&'static str>) {
    let began = std::time::Instant::now();
    match tokio::time::timeout(STEP_LIMIT, step).await {
        Ok(()) => eprintln!("[stop-diag] `{name}` ended in {:?}", began.elapsed()),
        Err(_) => {
            eprintln!("[stop-diag] `{name}` did not end within {STEP_LIMIT:?}");
            stuck.push(name);
        }
    }
}

/// Diagnostic: `ComposedCore::stop` phase by phase and step by step, each timed on stderr under [`STEP_LIMIT`], so the one that does
/// not end is named. It takes the registered steps and runs them itself, where the core's stop runs them through `StopSteps::run`:
/// a step over its limit is given up here, and a stop that overlaps this one finds no steps and does not wait for these.
pub(super) async fn diagnosed_stop(core: &ComposedCore) -> Vec<&'static str> {
    let mut stuck = Vec::new();
    core.set_stop_reason("session send test");
    core.run_final_barriers();
    timed("close_ext_host", core.close_ext_host(), &mut stuck).await;
    let steps = std::mem::take(&mut *core.stop_steps.steps.lock().unwrap());
    for (name, step) in steps {
        timed(name, step, &mut stuck).await;
    }
    timed(
        "managed process drain",
        async {
            let outcome = core.local_processes.shutdown().await;
            eprintln!("[stop-diag] managed process drain: {outcome:?}");
        },
        &mut stuck,
    )
    .await;
    timed("flush at exit", flush_at_exit(&core.log, &core.real.gateway_usage), &mut stuck).await;
    core.stop.cancel();
    stuck
}
