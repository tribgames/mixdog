//! Background commands through the exec's own core, composed in process as `mixdogd exec` composes it, on a model this test
//! serves. The exec sets the process's environment, so it runs in a child process of its own.
#![allow(clippy::disallowed_methods, reason = "test setup: the install, the released commands and the child process")]

use mixdog_services::effort_judge::model::OrtRuntime;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use super::*;
use crate::exec::launcher::InProcessLauncher;
use crate::exec::lifecycle::system_clock;

/// Set in the child process that runs the exec: the folder the run works in, and the address of the model.
const CHILD: &str = "EXEC_BACKGROUND_TEST_DIR";
const MODEL_URL: &str = "EXEC_BACKGROUND_TEST_URL";
/// The exec's whole run: the composition, the turns and the commands between them.
const LIMIT: Duration = Duration::from_secs(240);
/// The file, in the run's folder, that the background commands wait for.
const RELEASED: &str = "released";
const CALLS: [&str; 2] = ["call_a", "call_b"];
/// What the model writes ahead of the two calls.
const STARTING: &str = "STARTING";

/// Lets the background commands end once a turn of the run ended, so no completion reaches the turn that started them.
struct ReleaseAtTurnEnd {
    feed: Arc<dyn ThreadReducer>,
    file: PathBuf,
}

impl ThreadReducer for ReleaseAtTurnEnd {
    fn initial(&self, snapshot: &Value) -> Value {
        self.feed.initial(snapshot)
    }
    fn apply(&self, state: &Value, notification: &RpcNotification) -> Value {
        if notification.method == "turn/completed" {
            std::fs::write(&self.file, "").unwrap();
        }
        self.feed.apply(state, notification)
    }
}

struct Releasing {
    core: InProcessLauncher,
    file: PathBuf,
}

#[async_trait]
impl CoreLauncher for Releasing {
    fn agent_presets(&self) -> &[mixdog_acp::preset::AgentPreset] {
        self.core.agent_presets()
    }
    async fn launch(&self, boundary: &Boundary, feed: Arc<dyn ThreadReducer>, interrupt: CancellationToken) -> Result<Arc<dyn CoreSession>, String> {
        self.core.launch(boundary, Arc::new(ReleaseAtTurnEnd { feed, file: self.file.clone() }), interrupt).await
    }
}

/// Not a test of its own: the exec of the test below, its stdout kept in `exec.jsonl`. It does nothing in a normal run.
#[test]
fn background_exec_child() {
    let Some(dir) = std::env::var_os(CHILD).map(PathBuf::from) else { return };
    let js = acp_tests::install(&dir);
    let (ws, tmp, host_data) = (dir.join("ws"), dir.join("tmp"), dir.join("host-data"));
    for folder in [&ws, &tmp, &host_data] {
        std::fs::create_dir_all(folder).unwrap();
    }
    let (executors, tokens) = mixdog_app_server_daemon::boot_executors().expect("the executors");
    let core = InProcessLauncher::new(executors, tokens, js, OrtRuntime::NoBinding, Vec::new(), &host_data);
    let launcher = Releasing { core, file: ws.join(RELEASED) };
    let sink = Arc::new(Out::default());
    let host = Host {
        launcher: &launcher,
        credentials: &Creds,
        host_env: std::env::vars().collect(),
        host_data_dir: host_data,
        agents_dir: dir.join("agents"),
        temp_dir: tmp,
        sink: sink.clone(),
        now: system_clock(),
    };
    let provider = json!({ "custom-test": {
        "type": "custom", "schemaVersion": 2, "name": "test", "protocol": "openai-chat", "baseURL": std::env::var(MODEL_URL).unwrap(),
        "auth": "none", "enabled": true, "modelOverrides": { "test-model": { "manual": true } },
    } });
    let opts = ExecOptions {
        message: "start both builds and report them".into(),
        provider: Some("custom-test".into()),
        model: Some("test-model".into()),
        effort: None,
        fast: false,
        provider_config: Some(provider.to_string()),
        route_profile: None,
        web_search: false,
        json: true,
        cwd: ws,
        usage_log: None,
        tool_mode: ToolMode::Full,
    };
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let code = runtime.block_on(async { tokio::time::timeout(LIMIT, run_exec(opts, host, never())).await }).expect("the exec ended in time");
    std::fs::write(dir.join("exec.jsonl"), sink.stdout().concat()).unwrap();
    assert_eq!(code, 0, "{:?}", sink.stderr());
}

/// One HTTP request's body, `None` for a request without one.
async fn body_of(socket: &mut TcpStream) -> Option<Value> {
    let mut read = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let count = socket.read(&mut chunk).await.ok().filter(|count| *count > 0)?;
        read.extend_from_slice(&chunk[..count]);
        let Some(end) = read.windows(4).position(|window| window == b"\r\n\r\n").map(|at| at + 4) else { continue };
        let head = String::from_utf8_lossy(&read[..end]).to_lowercase();
        let length: usize = head.lines().find_map(|line| line.strip_prefix("content-length:")).map_or(0, |length| length.trim().parse().unwrap());
        if read.len() >= end + length {
            return serde_json::from_slice(&read[end..end + length]).ok();
        }
    }
}

/// The texts of a message's content, written as one string or as parts.
fn texts(content: &Value) -> Vec<&str> {
    match content {
        Value::String(text) => vec![text],
        parts => parts.as_array().into_iter().flatten().filter_map(|part| part["text"].as_str()).collect(),
    }
}

/// How often each background command's completion was delivered to the model by the messages of `body`.
fn delivered(body: &Value) -> [usize; 2] {
    let users: Vec<&str> =
        body["messages"].as_array().into_iter().flatten().filter(|message| message["role"] == "user").flat_map(|message| texts(&message["content"])).collect();
    CALLS.map(|call| {
        let note = format!("<task id=\"{}\"", mixdog_protocol::short_note::short_id(&format!("task-{call}")));
        users.iter().map(|text| text.matches(&note).count()).sum()
    })
}

/// What the model writes to a request that delivered `seen`, once its commands started.
fn answer(seen: [usize; 2]) -> String {
    if seen == [0, 0] { "WAITING".to_owned() } else { format!("REPORT {seen:?}") }
}

/// The model: it starts both commands in the background, waits for them (`task await`), ends the turn, then reports the
/// completions it was given. `asked` keeps
/// what each request of the run's turns delivered; a title request, which carries no tools, is none.
async fn serve(listener: TcpListener, asked: Arc<Mutex<Vec<[usize; 2]>>>) {
    let command = if cfg!(windows) {
        format!("while (-not (Test-Path {RELEASED})) {{ Start-Sleep -Milliseconds 50 }}; echo built")
    } else {
        format!("while [ ! -e {RELEASED} ]; do sleep 0.05; done; echo built")
    };
    while let Ok((mut socket, _)) = listener.accept().await {
        let Some(body) = body_of(&mut socket).await else {
            let _ = socket.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
            continue;
        };
        let turns = body["tools"].as_array().is_some_and(|tools| !tools.is_empty());
        let results = body["messages"].as_array().into_iter().flatten().filter(|message| message["role"] == "tool").count();
        let seen = delivered(&body);
        if turns {
            asked.lock().unwrap().push(seen);
        }
        let (deltas, finish) = if turns && results == CALLS.len() {
            let ids = CALLS.map(|call| mixdog_protocol::short_note::short_id(&format!("task-{call}"))).join(" ");
            let arguments = json!({ "action": "await", "task_id": ids }).to_string();
            let call = json!([{ "index": 0, "id": "call_await", "type": "function", "function": { "name": "task", "arguments": arguments } }]);
            (vec![json!({ "role": "assistant", "tool_calls": call })], "tool_calls")
        } else if turns && results == 0 {
            let arguments = json!({ "command": command, "background": true }).to_string();
            let calls: Vec<Value> = CALLS
                .iter()
                .enumerate()
                .map(|(index, call)| json!({ "index": index, "id": call, "type": "function", "function": { "name": "shell", "arguments": arguments } }))
                .collect();
            (vec![json!({ "role": "assistant", "content": STARTING }), json!({ "tool_calls": calls })], "tool_calls")
        } else {
            (vec![json!({ "role": "assistant", "content": answer(seen) })], "stop")
        };
        let event = |choices: Value| json!({ "id": "c1", "object": "chat.completion.chunk", "model": "test-model", "choices": choices, "usage": { "prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15 } });
        let mut events: Vec<Value> = deltas.into_iter().map(|delta| event(json!([{ "index": 0, "delta": delta, "finish_reason": null }]))).collect();
        events.push(event(json!([{ "index": 0, "delta": {}, "finish_reason": finish }])));
        let sse: String = events.iter().map(|event| format!("data: {event}\n\n")).chain(["data: [DONE]\n\n".to_owned()]).collect();
        let reply = format!("HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}", sse.len());
        let _ = socket.write_all(reply.as_bytes()).await;
    }
}

/// `mixdog exec --json` whose turn ends while the background commands it waits for run: each completion is delivered to the model once, in
/// a turn that has one to report, and the last such turn's text is the run's result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_awaited_command_that_ends_after_the_turn_is_reported_by_a_follow_up_turn() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let asked: Arc<Mutex<Vec<[usize; 2]>>> = Arc::default();
    let server = tokio::spawn(serve(listener, asked.clone()));
    let mut child = std::process::Command::new(std::env::current_exe().expect("the test binary"));
    child
        .args(["--exact", "exec::tests::background_tests::background_exec_child", "--nocapture"])
        .env(CHILD, dir.path())
        .env(MODEL_URL, url)
        .env("MIXDOG_DISABLE_MODEL_CATALOG_WARMUP", "1")
        .env("MIXDOG_DISABLE_MODEL_PREFETCH", "1")
        .env("MIXDOG_DISABLE_PROVIDER_WARMUP", "1");
    let ran = tokio::task::spawn_blocking(move || child.output()).await.unwrap().expect("the child runs");
    server.abort();

    let shown = format!("{}{}", String::from_utf8_lossy(&ran.stdout), String::from_utf8_lossy(&ran.stderr));
    assert!(ran.status.success(), "{shown}");
    let lines = std::fs::read_to_string(dir.path().join("exec.jsonl")).unwrap_or_else(|_| panic!("the child ran no exec: {shown}"));
    let events: Vec<Value> = lines.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
    let asked = asked.lock().unwrap().clone();
    assert_eq!(types(&ends(&events)), ["turn.completed", "result"], "{lines}");
    let result = events.last().unwrap();
    assert_eq!((&result["subtype"], &result["result"]), (&json!("success"), &json!("REPORT [1, 1]")), "asked {asked:?}: {lines}");
    assert_eq!(asked[..3], [[0, 0]; 3], "the turn that started the commands and marked them waited for");
    assert!(asked[2..].windows(2).all(|pair| pair[0] != pair[1]), "a follow-up request with nothing new to report: {asked:?}");
    assert_eq!(result["provider_requests"], json!(asked.len()), "{lines}");
    assert_eq!(result["tool_calls"], json!(CALLS.len() + 1), "a completion's card is no call: {lines}");
    let messages: Vec<&str> =
        events.iter().filter(|event| event["item"]["type"] == "agent_message").map(|event| event["item"]["text"].as_str().unwrap()).collect();
    let written: Vec<String> = std::iter::once(STARTING.to_owned()).chain(asked[2..].iter().map(|seen| answer(*seen))).collect();
    assert_eq!(messages, written, "each message once, in order: {lines}");
}
