//! A stdio MCP server for the integration suite. Behaviour is chosen by the tool called:
//! `echo`, `fail` (isError), `big` (3000 lines), `slow` (progress ticks, then a result), `hang`
//! (never answers), `crash` (exits), `elicit` (asks the client to elicit, reports the answer),
//! `grow` (adds the tool `extra` and announces `list_changed`), `cancels` (how many
//! `notifications/cancelled` arrived) and `paced` (one progress for each `step` call, then a result).
#![allow(clippy::disallowed_methods, reason = "a plain blocking test process, not a runtime thread")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::io::BufRead;
use std::io::Write;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;

#[derive(Default)]
struct CancelState {
    cancelled: HashSet<String>,
    waiters: HashMap<String, std::sync::mpsc::Sender<()>>,
    closed: bool,
}

struct Shared {
    out: Mutex<std::io::Stdout>,
    cancels: AtomicUsize,
    cancel_state: Mutex<CancelState>,
    grown: AtomicBool,
    elicit_answer: Mutex<Option<std::sync::mpsc::Sender<Value>>>,
    /// The arguments of the last `describe_emails` call.
    last_describe: Mutex<Value>,
    fixture_calls: AtomicUsize,
    /// The arguments of every fixture call, in order.
    fixture_args: Mutex<Vec<Value>>,
    /// The `capabilities` the client's `initialize` declared.
    client_capabilities: Mutex<Value>,
    /// How many `notifications/roots/list_changed` arrived.
    roots_changes: AtomicUsize,
    /// The `step` calls (their request ids) for the `paced` call to answer.
    steps: (std::sync::mpsc::Sender<Value>, Mutex<std::sync::mpsc::Receiver<Value>>),
}

fn send(shared: &Shared, message: Value) {
    let mut out = shared.out.lock().unwrap();
    writeln!(out, "{message}").unwrap();
    out.flush().unwrap();
}

fn tool(name: &str) -> Value {
    json!({"name": name, "description": format!("{name} tool"), "inputSchema": {"type": "object"},
           "annotations": {"readOnlyHint": name == "echo"}})
}

fn text(text: impl Into<String>) -> Value {
    json!({"content": [{"type": "text", "text": text.into()}]})
}

fn call(shared: &Arc<Shared>, id: Value, params: &Value) {
    let name = params["name"].as_str().unwrap_or_default();
    let token = params["_meta"]["progressToken"].clone();
    let result = match name {
        "echo" => text(params["arguments"]["text"].as_str().unwrap_or_default()),
        "fail" => json!({"isError": true, "content": [{"type": "text", "text": "boom"}]}),
        "big" => text((1..=3000).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n")),
        "slow" => {
            for tick in 1..=5 {
                std::thread::sleep(Duration::from_millis(100));
                send(
                    shared,
                    json!({"jsonrpc": "2.0", "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": tick}}),
                );
            }
            text("slow done")
        }
        // Each `step` is answered after the progress it asked for: whoever reads the answer has read the progress.
        "paced" => {
            let steps = shared.steps.1.lock().unwrap();
            for step in 1..=params["arguments"]["steps"].as_u64().unwrap() {
                let asked = steps.recv().unwrap();
                send(
                    shared,
                    json!({"jsonrpc": "2.0", "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": step}}),
                );
                send(shared, json!({"jsonrpc": "2.0", "id": asked, "result": text("stepped")}));
            }
            text("paced done")
        }
        // Never listed.
        "step" => {
            shared.steps.0.send(id).unwrap();
            return;
        }
        "progress" => {
            let key = id.to_string();
            let (tx, rx) = std::sync::mpsc::channel();
            {
                let mut state = shared.cancel_state.lock().unwrap();
                if state.closed || state.cancelled.remove(&key) {
                    return;
                }
                state.waiters.insert(key.clone(), tx);
            }
            let mut tick = 0u64;
            while matches!(rx.recv_timeout(Duration::from_millis(100)), Err(std::sync::mpsc::RecvTimeoutError::Timeout)) {
                tick += 1;
                send(
                    shared,
                    json!({"jsonrpc": "2.0", "method": "notifications/progress",
                                    "params": {"progressToken": token, "progress": tick}}),
                );
            }
            shared.cancel_state.lock().unwrap().waiters.remove(&key);
            return;
        }
        "hang" => return,
        "crash" => {
            eprintln!("crashing on purpose");
            std::process::exit(3);
        }
        // Never listed: answers, then ends the process while no call is in flight.
        "die_soon" => {
            send(shared, json!({"jsonrpc": "2.0", "id": id, "result": text("dying")}));
            std::thread::sleep(Duration::from_millis(100));
            eprintln!("dying on purpose");
            std::process::exit(3);
        }
        "elicit" => {
            let (tx, rx) = std::sync::mpsc::channel();
            *shared.elicit_answer.lock().unwrap() = Some(tx);
            send(
                shared,
                json!({"jsonrpc": "2.0", "id": "e1", "method": "elicitation/create",
                                "params": {"message": "name?"}}),
            );
            let answer = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(Value::Null);
            text(answer["error"]["message"].as_str().unwrap_or("no answer"))
        }
        "grow" => {
            shared.grown.store(true, Ordering::SeqCst);
            send(shared, json!({"jsonrpc": "2.0", "id": id, "result": text("grown")}));
            send(shared, json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
            return;
        }
        "cancels" => text(shared.cancels.load(Ordering::SeqCst).to_string()),
        // Never listed: what the client declared, the roots it answers `roots/list` with (the whole reply), and how
        // many times it announced a change of them.
        "client_capabilities" => text(shared.client_capabilities.lock().unwrap().to_string()),
        "roots_changes" => text(shared.roots_changes.load(Ordering::SeqCst).to_string()),
        "roots" => {
            let (tx, rx) = std::sync::mpsc::channel();
            *shared.elicit_answer.lock().unwrap() = Some(tx);
            send(shared, json!({"jsonrpc": "2.0", "id": "e1", "method": "roots/list"}));
            let answer = rx.recv_timeout(Duration::from_secs(5)).unwrap_or(Value::Null);
            text(json!({"result": answer["result"], "error": answer["error"]["code"]}).to_string())
        }
        // Never listed (like the Gmail connector's): answers the result in `MOCK_DESCRIBE_RESULT`.
        "describe_emails" => {
            *shared.last_describe.lock().unwrap() = params["arguments"].clone();
            match std::env::var("MOCK_DESCRIBE_RESULT") {
                Ok(raw) => serde_json::from_str(&raw).unwrap(),
                Err(_) => {
                    send(shared, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "unknown tool"}}));
                    return;
                }
            }
        }
        "describe_args" => text(shared.last_describe.lock().unwrap().to_string()),
        // Hook fixtures: `fixture_<n>` answers the n-th entry of `MOCK_FIXTURES` (a JSON array of
        // strings; an `{"error": …}` entry is a tool error); `fixture_count` counts the calls.
        "fixture_count" => text(shared.fixture_calls.load(Ordering::SeqCst).to_string()),
        // The arguments the fixtures were called with, as a JSON array.
        "fixture_args" => text(Value::Array(shared.fixture_args.lock().unwrap().clone()).to_string()),
        fixture if fixture.starts_with("fixture_") => {
            shared.fixture_calls.fetch_add(1, Ordering::SeqCst);
            shared.fixture_args.lock().unwrap().push(params["arguments"].clone());
            let fixtures: Vec<Value> = serde_json::from_str(&std::env::var("MOCK_FIXTURES").unwrap_or_default()).unwrap_or_default();
            match fixtures.get(fixture["fixture_".len()..].parse::<usize>().unwrap_or(usize::MAX)) {
                Some(Value::String(output)) => text(output.clone()),
                Some(entry) => json!({"isError": true, "content": [{"type": "text", "text": entry["error"].as_str().unwrap_or_default()}]}),
                None => json!({"isError": true, "content": [{"type": "text", "text": "no such fixture"}]}),
            }
        }
        _ => {
            send(shared, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": "unknown tool"}}));
            return;
        }
    };
    send(shared, json!({"jsonrpc": "2.0", "id": id, "result": result}));
}

fn main() {
    if let Some(path) = std::env::var_os("MOCK_REQUIRE_STOPPED") {
        assert!(std::path::Path::new(&path).is_file(), "predecessor still owns its resources");
    }
    // `MOCK_STARTS`: a file that gets one line per start. `MOCK_DOWN_WHILE`: while that file
    // exists, the server exits at once (a start that fails with an unchanged configuration).
    if let Ok(starts) = std::env::var("MOCK_STARTS") {
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(starts).unwrap();
        writeln!(file, "start").unwrap();
    }
    if std::env::var("MOCK_DOWN_WHILE").is_ok_and(|path| std::path::Path::new(&path).exists()) {
        eprintln!("down on purpose");
        std::process::exit(1);
    }
    let shared = Arc::new(Shared {
        out: Mutex::new(std::io::stdout()),
        cancels: AtomicUsize::new(0),
        cancel_state: Mutex::new(CancelState::default()),
        grown: AtomicBool::new(false),
        elicit_answer: Mutex::new(None),
        last_describe: Mutex::new(Value::Null),
        fixture_calls: AtomicUsize::new(0),
        fixture_args: Mutex::new(Vec::new()),
        client_capabilities: Mutex::new(Value::Null),
        roots_changes: AtomicUsize::new(0),
        steps: {
            let (asked, steps) = std::sync::mpsc::channel();
            (asked, Mutex::new(steps))
        },
    });
    // `MOCK_SCENARIO`: `{tools, results}` — lists `tools` and answers `tools/call {name, {i}}`
    // with `results[name][i]` (a recorded case of `record-mcp-output-schema.mjs`). `MOCK_SCENARIO_FILE`: the same, in a
    // file (a scenario larger than an environment variable holds).
    let scenario: Option<Value> = std::env::var("MOCK_SCENARIO")
        .ok()
        .or_else(|| std::env::var("MOCK_SCENARIO_FILE").ok().map(|path| std::fs::read_to_string(path).unwrap()))
        .map(|raw| serde_json::from_str(&raw).unwrap());
    // `phases` in the scenario (a recorded case of `record-mcp-list-shape.mjs`): `tools/list` answers `phases[n][cursor]`
    // (`""` for the first page) verbatim, n being how many times the tool `poke` was called; a `poke` answers, then
    // announces `list_changed`.
    let mut phase = 0usize;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else { continue };
        let method = message["method"].as_str().map(str::to_owned);
        let id = message.get("id").cloned();
        if let Some(phases) = scenario.as_ref().and_then(|s| s["phases"].as_array()) {
            match (method.as_deref(), id.clone()) {
                (Some("tools/list"), Some(id)) => {
                    let cursor = message["params"]["cursor"].as_str().unwrap_or_default();
                    let reply = match phases[phase.min(phases.len() - 1)].get(cursor) {
                        Some(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
                        None => json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32602, "message": format!("no such cursor {cursor}")}}),
                    };
                    send(&shared, reply);
                    continue;
                }
                (Some("tools/call"), Some(id)) if message["params"]["name"] == "poke" => {
                    send(&shared, json!({"jsonrpc": "2.0", "id": id, "result": text("poked")}));
                    phase += 1;
                    send(&shared, json!({"jsonrpc": "2.0", "method": "notifications/tools/list_changed"}));
                    continue;
                }
                _ => {}
            }
        }
        match (method.as_deref(), id) {
            (Some("tools/list"), Some(id)) if scenario.is_some() => {
                let tools = scenario.as_ref().map(|s| s["tools"].clone()).unwrap_or_default();
                send(&shared, json!({"jsonrpc": "2.0", "id": id, "result": {"tools": tools}}));
            }
            (Some("tools/call"), Some(id)) if scenario.is_some() => {
                let params = &message["params"];
                let index = params["arguments"]["i"].as_u64().unwrap_or_default() as usize;
                let result = scenario.as_ref().map(|s| s["results"][params["name"].as_str().unwrap_or_default()][index].clone());
                send(&shared, json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            (Some("initialize"), Some(id)) => {
                if std::env::var_os("MOCK_HANG_INITIALIZE").is_some() {
                    continue;
                }
                *shared.client_capabilities.lock().unwrap() = message["params"]["capabilities"].clone();
                // `MOCK_CAPABILITIES`: what the server advertises (JSON); by default it announces changes of its tools.
                let capabilities = std::env::var("MOCK_CAPABILITIES")
                    .ok()
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                    .unwrap_or_else(|| json!({"tools": {"listChanged": true}}));
                send(
                    &shared,
                    json!({"jsonrpc": "2.0", "id": id, "result": {
                    "protocolVersion": "2025-06-18",
                    "capabilities": capabilities,
                    "serverInfo": {"name": "mock", "version": "0"},
                    "instructions": "mock instructions"}}),
                );
            }
            (Some("notifications/roots/list_changed"), None) => {
                shared.roots_changes.fetch_add(1, Ordering::SeqCst);
            }
            (Some("tools/list"), Some(id)) => {
                let cursor = message["params"]["cursor"].as_str();
                // `MOCK_TOOLS` (a JSON list of names): exactly those tools, in one page.
                let named: Option<Vec<String>> = std::env::var("MOCK_TOOLS").ok().and_then(|raw| serde_json::from_str(&raw).ok());
                let result = match (named, cursor) {
                    (Some(names), _) => json!({"tools": names.iter().map(|name| json!({"name": name, "inputSchema": {"type": "object"}})).collect::<Vec<_>>()}),
                    (None, None) => json!({"tools": [tool("echo"), tool("slow")], "nextCursor": "p2"}),
                    (None, Some(_)) => {
                        let mut tools = vec![tool("big"), tool("fail"), tool("hang"), tool("crash"), tool("elicit"), tool("grow"), tool("cancels")];
                        if shared.grown.load(Ordering::SeqCst) {
                            tools.push(tool("extra"));
                        }
                        let fixtures: Vec<Value> = serde_json::from_str(&std::env::var("MOCK_FIXTURES").unwrap_or_default()).unwrap_or_default();
                        tools.extend((0..fixtures.len()).map(|n| tool(&format!("fixture_{n}"))));
                        json!({"tools": tools})
                    }
                };
                send(&shared, json!({"jsonrpc": "2.0", "id": id, "result": result}));
            }
            (Some("tools/call"), Some(id)) => {
                let shared = Arc::clone(&shared);
                let params = message["params"].clone();
                std::thread::spawn(move || call(&shared, id, &params));
            }
            (Some("notifications/cancelled"), None) => {
                shared.cancels.fetch_add(1, Ordering::SeqCst);
                if let Some(req_id) = message["params"].get("requestId") {
                    let key = req_id.to_string();
                    let mut state = shared.cancel_state.lock().unwrap();
                    if let Some(tx) = state.waiters.remove(&key) {
                        let _ = tx.send(());
                    } else {
                        state.cancelled.insert(key);
                    }
                }
            }
            (None, Some(id)) if id == json!("e1") => {
                if let Some(tx) = shared.elicit_answer.lock().unwrap().take() {
                    let _ = tx.send(message.clone());
                }
            }
            (Some(_), Some(id)) => {
                send(&shared, json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "method not found"}}));
            }
            _ => {}
        }
    }
    {
        let mut state = shared.cancel_state.lock().unwrap();
        state.closed = true;
        state.waiters.clear();
    }
    if let Some(path) = std::env::var_os("MOCK_STOPPED") {
        std::fs::write(path, b"closed stdin").unwrap();
    }
}
