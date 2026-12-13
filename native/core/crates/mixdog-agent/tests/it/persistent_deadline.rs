//! Persistent reasoning's deadline through the agent loop and the product's OpenAI adapter: a turn that reached its
//! deadline sends nothing more, only a refusal of late tool results is renewed, once, and a reminder after the results
//! changes neither.

use mixdog_agent::todo::TodoGuards;
use mixdog_agent::todo::TodoPhase;
use mixdog_agent::todo::TodoStatus;
use mixdog_agent::todo::TodoTask;
use mixdog_agent::todo::TodoView;
use mixdog_ai::catalog::ListingLookup;
use mixdog_ai::providers::openai::adapter::AdapterLinks;
use mixdog_ai::providers::openai::adapter::Attempt as Login;
use mixdog_ai::providers::openai::adapter::Credential;
use mixdog_ai::providers::openai::adapter::CredentialSource;
use mixdog_ai::providers::openai::adapter::OpenAiAdapter;
use mixdog_ai::providers::openai::adapter::SessionContext;
use mixdog_ai::providers::openai::codec::OpenAiCodec;
use mixdog_ai::providers::openai::config::ModelFacts;
use mixdog_ai::providers::openai::config::ModelFactsSource;
use mixdog_ai::providers::openai::config::OpenAiConfig;
use mixdog_ai::providers::openai::config::REPLAY_OWNER;
use mixdog_ai::providers::openai::persistent::DEADLINE_REACHED;
use mixdog_ai::providers::openai::scripted::Dialed;
use mixdog_ai::providers::openai::scripted::ScriptedDial;
use mixdog_ai::providers::openai::scripted::ScriptedHttp as Api;
use mixdog_ai::providers::openai::scripted::Wire as SocketWire;
use mixdog_ai::providers::openai::switch::TransportMode;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::ProviderReplay;

use super::*;

const DEADLINE_AT: &str = "2026-12-08T14:00:00Z";
const HOUR_MS: u64 = 60 * 60 * 1000;
const LATE: &str = "The reasoning deadline has passed.";

fn deadline_ms() -> u64 {
    mixdog_js::time::date_parse(DEADLINE_AT) as u64
}

struct Persistent;

impl ModelFactsSource for Persistent {
    fn facts(&self, _: &str) -> ModelFacts {
        ModelFacts { reasoning: Some(true), persistent_reasoning: true, ..ModelFacts::default() }
    }
}

struct Key;

#[async_trait]
impl CredentialSource for Key {
    async fn current(&self) -> Result<Login, ProviderError> {
        Ok(Credential { bearer: "fixture-key".into(), account_id: None }.into())
    }
    async fn after_rejection(&self, _: &Login) -> Result<Option<Login>, ProviderError> {
        Ok(None)
    }
}

/// The public API's adapter for a model that takes persistent reasoning, its clock at `now_ms`, over `api` or `dial`.
fn adapter(now_ms: u64, api: Arc<Api>, dial: Option<Arc<ScriptedDial>>) -> Arc<dyn ProviderAdapter> {
    let context = Arc::new(SessionContext::with_sources(move || now_ms, || "request-id".into()));
    let transport = if dial.is_some() { TransportKind::WebSocket } else { TransportKind::Http1 };
    let mode = if dial.is_some() { TransportMode::WsDelta } else { TransportMode::Auto };
    Arc::new(
        OpenAiAdapter::new(
            ProviderId::from("openai"),
            OpenAiCodec::new(OpenAiConfig::api_key(true, Arc::new(Persistent), context.clone()), transport),
            AdapterLinks {
                http: api,
                dial: dial.unwrap_or_else(|| ScriptedDial::with(Vec::new())),
                compress_lane: mixdog_rt::testing::tokens().cpu_bulk,
                credentials: Arc::new(Key),
                context,
                listing: ListingLookup::new(),
            },
        )
        .with_mode(mode),
    )
}

fn persistent() -> RunConfig {
    let mut config = config();
    config.options.effort = Some("persistent".into());
    config
}

fn sse(records: &[String]) -> (u16, String) {
    (200, records.iter().map(|record| format!("data: {record}\n\n")).collect())
}

fn refusal(message: &str, param: Option<&str>) -> String {
    json!({"type": "invalid_request_error", "message": message, "param": param}).to_string()
}

fn refused(message: &str, param: Option<&str>) -> (u16, String) {
    (400, format!(r#"{{"error":{}}}"#, refusal(message, param)))
}

fn created() -> String {
    r#"{"type":"response.created","response":{"id":"r","model":"m"}}"#.into()
}

fn said(text: &str) -> String {
    json!({"type": "response.output_text.delta", "item_id": "msg", "delta": text}).to_string()
}

fn done() -> String {
    r#"{"type":"response.completed","response":{"id":"r","status":"completed","output":[]}}"#.into()
}

fn out_of_time() -> String {
    r#"{"type":"response.incomplete","response":{"id":"r","status":"incomplete","incomplete_details":{"reason":"reasoning_deadline_exceeded"},"output":[]}}"#
        .into()
}

fn item(item: JsonValue) -> String {
    json!({"type": "response.output_item.done", "item": item}).to_string()
}

fn echo_call(n: usize) -> String {
    item(
        json!({"type": "function_call", "id": format!("fc_{n}"), "call_id": format!("c{n}"), "name": "echo", "arguments": format!(r#"{{"n":{n}}}"#), "status": "completed"}),
    )
}

fn reasoning_deadline() -> JsonValue {
    json!({"type": "reasoning_deadline", "id": "rd_1", "deadline": DEADLINE_AT, "reason": "turn_start"})
}

fn answer(text: &str) -> (u16, String) {
    sse(&[created(), said(text), done()])
}

/// The history of a turn whose model called `echo` and got its result; `deadline` adds the cutoff its response reported.
fn after_a_call(deadline: bool) -> Vec<AgentMessage> {
    let call = ToolCall { id: "c1".into(), name: "echo".into(), arguments: json!({}), native_type: None };
    let mut assistant = AgentMessage::assistant("", vec![call]);
    let mut items: Vec<JsonValue> = deadline.then(reasoning_deadline).into_iter().collect();
    items.push(json!({"type": "function_call", "id": "fc_1", "call_id": "c1", "name": "echo", "arguments": "{}"}));
    assistant.message.push_replay(ProviderReplay { owner: ProviderId::from(REPLAY_OWNER), items: JsonValue::Array(items) });
    vec![AgentMessage::user("migrate the schema"), assistant, AgentMessage::tool_text("c1", "42", ToolKind::Normal)]
}

fn kinds(body: &JsonValue) -> Vec<String> {
    body["input"].as_array().unwrap().iter().map(|item| item["role"].as_str().or(item["type"].as_str()).unwrap_or_default().to_owned()).collect()
}

fn renewal() -> JsonValue {
    json!({"type": "configuration_update", "reasoning": {"experimental": {"persistent": {"deadline": "24h"}}}})
}

/// A todo list with an open item; every `echo` call changes something.
struct OpenList;

#[async_trait]
impl TodoView for OpenList {
    async fn phases(&self) -> Vec<TodoPhase> {
        vec![TodoPhase { tasks: vec![TodoTask { content: "Migrate".into(), status: TodoStatus::InProgress }] }]
    }
    async fn goal_active(&self) -> bool {
        false
    }
    async fn awaiting_background_work(&self) -> bool {
        false
    }
    async fn user_waiting(&self) -> bool {
        false
    }
    fn is_mutation(&self, call: &ToolCall) -> bool {
        call.name == "echo"
    }
    async fn genuine_prompt(&self) {}
}

/// A todo list with an open item that a `todo` call closes; every `echo` call changes something.
struct ClosableList(Mutex<bool>);

#[async_trait]
impl TodoView for ClosableList {
    async fn phases(&self) -> Vec<TodoPhase> {
        let status = if *self.0.lock().unwrap() { TodoStatus::InProgress } else { TodoStatus::Completed };
        vec![TodoPhase { tasks: vec![TodoTask { content: "Migrate".into(), status }] }]
    }
    async fn goal_active(&self) -> bool {
        false
    }
    async fn awaiting_background_work(&self) -> bool {
        false
    }
    async fn user_waiting(&self) -> bool {
        false
    }
    fn is_mutation(&self, call: &ToolCall) -> bool {
        call.name == "echo"
    }
    async fn genuine_prompt(&self) {}
}

/// `todo`, closing the list.
struct Settle(Arc<dyn Tool>, Arc<ClosableList>);

#[async_trait]
impl Tool for Settle {
    fn spec(&self) -> &ToolSpec {
        self.0.spec()
    }
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        *self.1.0.lock().unwrap() = false;
        self.0.call(ctx, args).await
    }
}

/// The run of `h` with `view`'s todo list guarding its end; `delegated` for an agent whose owner receives its report.
async fn guarded(h: &Harness, view: Arc<dyn TodoView>, delegated: bool, tools: Vec<Arc<dyn Tool>>, messages: Vec<AgentMessage>) -> Run {
    let guards = TodoGuards::new(view, false).delegated(delegated);
    guards.start_turn(true).await;
    let mut env = h.run_env();
    env.guards = Arc::new(guards);
    let (provider, _) = h.real.clone().expect("the product's adapter");
    let names = tools.iter().map(|tool| tool.spec().name.clone()).collect();
    Run::new(
        env,
        h.cancel.clone(),
        provider,
        ToolSet::with_builtins(tools, names).for_agent(delegated),
        h.tool_env(),
        persistent(),
        messages,
        RunCarry::default(),
    )
}

/// The run of `h` with an open todo list guarding its end.
async fn with_open_todo(h: &Harness, messages: Vec<AgentMessage>) -> Run {
    guarded(h, Arc::new(OpenList), false, vec![Echo::tool()], messages).await
}

/// The deadline ends a turn its todo list would continue: the statement is its answer and no reminder is sent.
#[tokio::test]
async fn a_turn_at_its_deadline_ends_with_an_open_todo_and_sends_nothing_more() {
    let api = Api::with(vec![sse(&[created(), said("Half migrated."), out_of_time()]), answer("more")]);
    let h = Harness::with_adapter(adapter(deadline_ms(), api.clone(), None));
    let output = finish(with_open_todo(&h, vec![AgentMessage::user("migrate the schema")]).await).await;
    assert_eq!(api.requests().len(), 1, "no completion reminder went out");
    assert_eq!(output.response.content, format!("Half migrated.\n\n{DEADLINE_REACHED}"));
    assert_eq!(output.termination, None);
    assert!(output.transcript.iter().all(|m| !m.text().contains("open todo")), "{:?}", dump(&output.transcript));
}

/// A refusal the deadline response carries does not outrank the deadline: its recovery would be a request.
#[tokio::test]
async fn a_refusal_at_the_deadline_sends_nothing_more() {
    let refusal = item(json!({"type": "message", "id": "msg_1", "role": "assistant", "content": [{"type": "refusal", "refusal": "I can't continue."}]}));
    let api = Api::with(vec![sse(&[created(), refusal, out_of_time()]), answer("retried")]);
    let h = Harness::with_adapter(adapter(deadline_ms(), api.clone(), None));
    let output = finish(h.run(persistent(), vec![], vec![AgentMessage::user("migrate the schema")])).await;
    assert_eq!(api.requests().len(), 1, "no refusal recovery went out");
    assert_eq!(output.response.stop, Some(StopReason::Other("reasoning_deadline_exceeded".into())));
    assert_eq!(output.response.content, DEADLINE_REACHED);
}

/// Calls the deadline response made are the step the deadline let finish: they run and their results stay in the
/// transcript, then the turn ends saying so; nothing is sent with them, and the statement comes after they ran. The host
/// commits the statement as the turn's answer (`run_host/factory/drive.rs`): the next turn sends each call once, its
/// result, the renewal right after the results, and the statement as the assistant's text.
#[tokio::test]
async fn calls_of_the_deadline_response_run_and_the_next_turn_sends_them_once_renewed() {
    let api =
        Api::with(vec![sse(&[created(), item(reasoning_deadline()), said("Checking."), echo_call(1), out_of_time()]), answer("continued"), answer("more")]);
    let h = Harness::with_adapter(adapter(deadline_ms(), api.clone(), None));
    let output = finish(h.run(persistent(), vec![Echo::tool()], vec![AgentMessage::user("migrate the schema")])).await;
    assert_eq!(api.requests().len(), 1, "the results wait for the next turn");
    assert_eq!(output.response.content, DEADLINE_REACHED);
    assert!(output.response.tool_calls.is_empty());
    assert_eq!(dump(&output.transcript), ["user:migrate the schema", "assistant[echo#c1]:Checking.", "tool#c1(Normal):echo:{\"n\":1}"]);

    // The host's terminal commit: `historyContent ?? content` as an intermediate message.
    let mut terminal = output.response.clone();
    if let Some(segment) = &output.response.history_content {
        terminal.content.clone_from(segment);
    }
    let mut history = output.transcript.clone();
    history.extend(mixdog_agent::response::intermediate_message(&terminal));
    history.push(AgentMessage::user("go on"));
    finish(h.run(persistent(), vec![Echo::tool()], history)).await;
    let requests = api.requests();
    let body = &requests[1];
    assert_eq!(kinds(body), ["user", "reasoning_deadline", "function_call", "function_call_output", "configuration_update", "assistant", "user"], "{body}");
    assert_eq!(body["input"][4], renewal());
    assert_eq!(body["input"][5]["content"][0]["text"], DEADLINE_REACHED);
}

/// A delegated agent's report that a completion reminder cut short stands when the turn then reaches its deadline with no
/// text of the model's, whether the deadline ends the response that settles its todos or the one after: the statement
/// follows the report and does not replace it.
#[tokio::test]
async fn a_delegated_report_stands_before_the_deadline_statement() {
    let todo_call = || item(json!({"type": "function_call", "id": "fc_t", "call_id": "t1", "name": "todo", "arguments": "{}", "status": "completed"}));
    for (name, script) in [
        (
            "after the settle",
            vec![answer("Status: done. Report A."), sse(&[created(), said("Closing todos."), todo_call(), done()]), sse(&[created(), out_of_time()])],
        ),
        ("on the settle", vec![answer("Status: done. Report A."), sse(&[created(), said("Closing todos."), todo_call(), out_of_time()])]),
    ] {
        let sent = script.len();
        let api = Api::with(script);
        let h = Harness::with_adapter(adapter(deadline_ms(), api.clone(), None));
        let list = Arc::new(ClosableList(Mutex::new(true)));
        let output = finish(guarded(&h, list.clone(), true, vec![Arc::new(Settle(Echo::named("todo"), list))], vec![AgentMessage::user("go")]).await).await;
        assert_eq!(api.requests().len(), sent, "{name}");
        let report = output.response.report_content.as_deref().unwrap_or(&output.response.content);
        assert_eq!(report, format!("Status: done. Report A.\n\nClosing todos.\n\n{DEADLINE_REACHED}"), "{name}");
        assert_eq!(output.termination, None, "{name}");
    }
}

/// An unrelated refusal of tool results is the error it is, before any renewal and after one (the request's own, or the
/// one a late refusal made): it is never sent again with a renewal, nor called a deadline the turn reached.
#[tokio::test]
async fn an_unrelated_refusal_of_tool_results_surfaces_before_and_after_a_renewal() {
    // Names the deadline, and an item of the request that is no tool result.
    let bad_item = "Item 'fc_1' was provided after its reasoning_deadline item.";
    for (name, known, replies, sent, surfaced) in [
        ("no signal", false, vec![refused("Invalid request.", None), refused("Invalid request.", None)], 1, "Invalid request."),
        ("another item", false, vec![refused(bad_item, Some("input[1]")), refused(bad_item, Some("input[1]"))], 1, bad_item),
        ("renewed from half way", true, vec![refused("Invalid request.", None), answer("more")], 1, "Invalid request."),
        ("renewed after a late refusal", false, vec![refused(LATE, None), refused("Invalid request.", None), answer("more")], 2, "Invalid request."),
    ] {
        let api = Api::with(replies);
        let h = Harness::with_adapter(adapter(deadline_ms() - HOUR_MS, api.clone(), None));
        let failure = h.run(persistent(), vec![Echo::tool()], after_a_call(known)).run().await.expect_err(name);
        let AgentError::Provider(error) = failure.error else { panic!("{name}: a provider failure") };
        assert_eq!((error.status, error.kind), (Some(400), ErrorKind::InvalidRequest), "{name}");
        assert!(error.message.ends_with(surfaced), "{name}: {}", error.message);
        let requests = api.requests();
        assert_eq!(requests.len(), sent, "{name}");
        let renewals = |body: &JsonValue| kinds(body).iter().filter(|kind| *kind == "configuration_update").count();
        assert_eq!(renewals(&requests[0]), usize::from(known), "{name}: the request renews only a known cutoff half spent");
        assert!(requests.iter().all(|body| renewals(body) <= 1), "{name}");
    }
}

/// On the WebSocket, a refusal of the renewed request that names the renewal is that request's answer: not a refused
/// effort update, which would send the request once more without it.
#[tokio::test]
async fn a_refusal_naming_the_renewal_on_the_websocket_surfaces_after_one_renewal() {
    let socket = |frames: Vec<String>| Dialed::Socket { frames, close: (1000, String::new()) };
    let error_frame = |message: &str, param: Option<&str>| format!(r#"{{"type":"error","status":400,"error":{}}}"#, refusal(message, param));
    let named = "Unsupported configuration_update item.";
    let dial = ScriptedDial::with(vec![
        socket(vec![error_frame(LATE, None)]),
        socket(vec![error_frame(named, Some("input[3]"))]),
        socket(vec![created(), said("more"), done()]),
    ]);
    let h = Harness::with_adapter(adapter(deadline_ms() + HOUR_MS, Api::with(Vec::new()), Some(dial.clone())));
    let failure = h.run(persistent(), vec![Echo::tool()], after_a_call(false)).run().await.expect_err("the second refusal surfaces");
    let AgentError::Provider(error) = failure.error else { panic!("a provider failure") };
    assert_eq!(error.status, Some(400));
    assert!(error.message.contains(named), "{}", error.message);
    let wire = dial.wire();
    assert_eq!(wire.iter().filter(|event| matches!(event, SocketWire::Upgrade { .. })).count(), 2, "one renewal, then nothing");
    let frames: Vec<JsonValue> = wire
        .iter()
        .filter_map(|event| match event {
            SocketWire::Frame(text) => Some(serde_json::from_str(text).unwrap()),
            SocketWire::Upgrade { .. } => None,
        })
        .collect();
    assert_eq!(frames.len(), 2);
    assert_eq!(kinds(&frames[1]), ["user", "function_call", "function_call_output", "configuration_update"]);
    assert_eq!(frames[1]["input"][3], renewal());
}

/// A runtime reminder after the tool results leaves them a continuation of the turn: the renewal goes right after the
/// results, from half way through the deadline and after a refusal of late results alike.
#[tokio::test]
async fn a_reminder_after_the_results_keeps_the_renewal_after_them() {
    let calls = |deadline: bool| {
        let mut records = vec![created()];
        records.extend(deadline.then(|| item(reasoning_deadline())));
        records.extend((1..=todo_stale()).map(echo_call));
        records.push(done());
        sse(&records)
    };
    for (name, deadline, now, replies, renewed_at) in [
        ("half way", true, deadline_ms() - 11 * HOUR_MS, vec![calls(true), answer("done"), answer("done")], 1),
        ("late refusal", false, deadline_ms() + HOUR_MS, vec![calls(false), refused(LATE, None), answer("done"), answer("done")], 2),
    ] {
        let api = Api::with(replies);
        let h = Harness::with_adapter(adapter(now, api.clone(), None));
        finish(with_open_todo(&h, vec![AgentMessage::user("migrate the schema")]).await).await;
        let requests = api.requests();
        let body = &requests[renewed_at];
        let input = body["input"].as_array().unwrap();
        let results = input.iter().rposition(|item| item["type"] == "function_call_output").expect("the results");
        assert_eq!(input[results + 1], renewal(), "{name}: {:?}", kinds(body));
        assert!(input[results + 2]["content"].to_string().contains("todo list has not moved"), "{name}: {:?}", kinds(body));
        assert_eq!(input.len(), results + 3, "{name}");
        assert_eq!(input.iter().filter(|item| **item == renewal()).count(), 1, "{name}");
        if !deadline {
            let mut first = requests[1]["input"].as_array().unwrap().clone();
            first.insert(results + 1, renewal());
            assert_eq!(&first, input, "{name}: the refused request again, renewed and otherwise unchanged");
        }
    }
}

fn todo_stale() -> usize {
    mixdog_agent::todo::STALE_MUTATIONS as usize
}
