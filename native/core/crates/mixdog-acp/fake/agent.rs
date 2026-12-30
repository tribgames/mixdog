//! A stdio ACP agent for the integration suite. `--version` prints `FAKE_AGENT_VERSION`; `acp`
//! serves the protocol, and the first word of a prompt chooses what the turn does: `stream`
//! (thought, text, two tool calls, a plan), `permission` (asks before a call), `hang` (works until
//! cancelled), `mute` (answers nothing until cancelled), `hold <name>` (says it works, and answers once the test it tells
//! `hold <name>` lets it go on, while it serves its other sessions), `background` (ends its turn with a call
//! running, then replies on its own), `read <path>` (reads a file through the client), `whoami`
//! (reports how it was started), `meta` (the `_meta` its session was opened with), and `servers`, `tools`,
//! `tool <name> <json>` and `calls` (several such calls in one turn) (what the session's MCP server hands it), `cwd`
//! (the folder the session was opened in), `readas <session id or -> <path>` (a read that names another session, or
//! none) and `askas <session id>` (a question about a call that names another session). It holds any number of
//! sessions, each its own: what it sends of one names that one.
//! Started with `FAKE_AGENT_OFFICIAL` in its environment it is Google's official ACP server instead: no version
//! flag, its version named in `initialize` alone, no `session/close`, an MCP call named under `_meta.mcp` only, a
//! prompt of a session it lost answered with -32002, every session-scoped method logged again with the session's id,
//! its temporary folder logged (and, where it is one of Mixdog's, unpacked into as the server's build unpacks itself), and
//! the end of its input logged before it exits. `FAKE_AGENT_FORGETS` has it refuse to resume a session it does not hold.
//! Its sign-in is the files of its home (`GEMINI_HOME`): `authenticate` names the sign-in page on its stderr and writes
//! them, `logout` removes the credential, and with no credential `session/new` asks for a sign-in in the browser as
//! `authenticate` does, and answers nothing.
#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    clippy::zombie_processes,
    reason = "a plain blocking test process, not a runtime thread: it starts its own children and leaves the one it is asked to leave"
)]

use std::collections::HashMap;
use std::io::BufRead;
use std::io::Write;

use serde_json::Value;
use serde_json::json;

/// What a request of the agent's to the client is.
#[derive(Clone, PartialEq, Eq)]
enum Asked {
    Permission,
    ApprovedThenCompact { used: u64, size: u64 },
    PendingPermComplete { confirm: Option<(u64, u64)> },
    SubagentChildPerm,
    ImageGen { mode: ImageGenMode },
    Read,
    AfterLeftover,
    MidCompactRound1 { used: u64, size: u64, tool1: String, tool2: String },
    MidCompactCall { tool: String },
    RecompactRound1 { used: u64, size: u64 },
    RecompactCall,
    CancelErrorRound1 { used: u64, size: u64 },
    CancelErrorCall,
    SelfCompactRound2 { low_used: u64, size: u64, fast: bool },
    SelfCompactFastRound3,
    KeptRound { kept: String, round: usize, rounds: usize, base_used: u64, step_used: u64, size: u64, repeat_bytes: usize, early: bool },
    KeptRoundFinal,
    OpenOwnUndercountCalls { used: u64, size: u64, bytes1: usize, bytes2: usize },
    OpenOwnUndercountAfterClose,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImageGenMode {
    InlineOk,
    ToolFail,
    FileOnly,
    CancelAfterWrite,
    BadPath,
    OtherTool,
}

#[derive(Default)]
struct Session {
    id: String,
    resumed: bool,
    loaded: bool,
    append: String,
    model: String,
    cwd: String,
    /// The prompt that waits for the client's answer to a request of the agent's.
    asked: Option<Value>,
    /// The prompt that works until it is cancelled.
    hanging: Option<Value>,
    /// The prompt taken and answered nothing until it is cancelled.
    muted: Option<Value>,
    /// A call a turn left running, which ends when the next cancelled prompt is cancelled.
    kept: Option<String>,
    /// The session took a prompt.
    prompted: bool,
    /// The MCP servers the session was opened or reopened with.
    servers: Value,
    /// The `_meta` the session was opened or reopened with.
    meta: Value,
    /// Optional cut-short `stopReason` repeated on subsequent `[mixdog-runtime]` recovery prompts (`remaining` more times).
    remaining_stop: Option<(String, usize)>,
    /// The next `[mixdog-runtime]` recovery prompt is answered with the streamed quota notice and a `refusal`.
    quota_on_recovery: bool,
}

/// The official server's quota notice as its stream splits it, ending on its reset sentence.
const QUOTA_PIECES: [&str; 4] =
    ["Usage Limit", " Reached\n\nYou have reached your current", " quota for this period. Your limit will reset in 2 days,", " 19 hours."];

#[derive(Default)]
struct Agent {
    client: Value,
    sessions: HashMap<String, Session>,
    /// How many sessions it opened: the next one is numbered after them.
    numbered: u64,
    /// How many sessions it reopened.
    reopens: u64,
    /// The session the message being handled is of.
    current: String,
    /// The requests of the agent's the client has not answered, each with its session.
    requests: HashMap<u64, (String, Asked)>,
    next_request: u64,
    /// A permission was asked for with no prompt open, in this session.
    unprompted: Option<String>,
}

/// The official server's mode: set in the environment it is started with alone, so a CLI started in the same folder
/// is no official server.
fn official() -> bool {
    std::env::var_os("FAKE_AGENT_OFFICIAL").is_some()
}

/// How a call `call` of the tool `name` of the session's MCP server is shown, as `sessionUpdate` `update` with `status`.
fn mcp_call(update: &str, call: &str, name: &str, status: &str, arguments: &Value) -> Value {
    let wire = format!("mcp_mixdog_{name}");
    if official() {
        return json!({
            "sessionUpdate": update, "toolCallId": call, "title": format!("mixdog_{name}"), "kind": "other", "status": status,
            "rawInput": { "arguments": arguments }, "_meta": { "mcp": { "server": "mixdog", "tool": name }, "is_mcp_tool_call": true },
        });
    }
    json!({ "sessionUpdate": update, "toolCallId": call, "name": wire, "title": format!("Run {wire}"), "kind": "other", "status": status, "rawInput": arguments })
}

/// One message to the session's first MCP server and its answer: over HTTP where the entry has a `url`, else
/// through the program the entry names, started for the one message.
fn mcp_try(server: &Value, message: &Value) -> Result<Value, String> {
    let answer = if let Some(url) = server["url"].as_str() {
        let port: u16 = url.split(':').nth(2).and_then(|rest| rest.split('/').next()).and_then(|port| port.parse().ok()).ok_or("bad port")?;
        let token = server["headers"][0]["value"].as_str().and_then(|value| value.strip_prefix("Bearer ")).ok_or("missing token")?;
        mixdog_acp::mcp_bridge::post(port, token, &message.to_string()).map_err(|e| e.to_string())?.ok_or("empty mcp response")?
    } else {
        let mut command = std::process::Command::new(server["command"].as_str().ok_or("missing command")?);
        command.args(server["args"].as_array().ok_or("missing args")?.iter().filter_map(Value::as_str));
        for variable in server["env"].as_array().ok_or("missing env")? {
            command.env(variable["name"].as_str().unwrap_or_default(), variable["value"].as_str().unwrap_or_default());
        }
        let mut child = command.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().map_err(|e| e.to_string())?;
        writeln!(child.stdin.take().unwrap(), "{message}").map_err(|e| e.to_string())?;
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).map_err(|e| e.to_string())?;
        let _ = child.wait();
        line
    };
    serde_json::from_str(&answer).map_err(|e| e.to_string())
}

fn mcp(server: &Value, message: &Value) -> Value {
    mcp_try(server, message).unwrap()
}

fn send(message: Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{message}").unwrap();
    out.flush().unwrap();
}

/// A setting of the fake: the environment variable, else its `NAME=value` line in `fake-agent.env` of the
/// folder it was started in (the runs a client starts with no environment of its own).
fn setting(name: &str) -> Option<String> {
    std::env::var(name).ok().or_else(|| {
        let file = std::fs::read_to_string("fake-agent.env").ok()?;
        file.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix('=').map(str::to_owned))
    })
}

/// The line the official server writes on its stderr, the page to sign in on after it, whenever it asks for a sign-in.
const SIGN_IN_LINE: &str = "Open the following link to authenticate the ACP server: https://accounts.google.com/o/oauth2/auth?state=acp";

/// `FAKE_AGENT_NEW_UNTIL` (a session opens), `FAKE_AGENT_RESUME_UNTIL` (a session is reopened),
/// `FAKE_AGENT_LOGOUT_UNTIL` (a sign-out answers): what the setting `name`
/// holds back waits until the file it names is there.
fn wait_for(name: &str) {
    if let Some(file) = setting(name) {
        while !std::path::Path::new(&file).exists() {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

/// Tells the test `line` as it happens, on a connection of its own to the address `FAKE_AGENT_EVENTS` names, and where
/// `held` waits there until the test lets it go on (its word, or the end of the connection): an event the test waits for,
/// never a file either side polls. Nothing is told where nobody listens.
fn told(line: &str, held: bool) {
    let Some(mut stream) = setting("FAKE_AGENT_EVENTS").and_then(|address| std::net::TcpStream::connect(address).ok()) else { return };
    if stream.write_all(format!("{line}\n").as_bytes()).is_ok() && held {
        let _ = std::io::BufReader::new(stream).read_line(&mut String::new());
    }
}

/// Whether this process holds its `nth`-numbered `what` back: `FAKE_AGENT_HOLD_<WHAT>` names which (a number, from 1).
fn holds(what: &str, nth: u64) -> bool {
    setting(&format!("FAKE_AGENT_HOLD_{what}")).and_then(|held| held.parse::<u64>().ok()) == Some(nth)
}

/// A file of the official server's home (`GEMINI_HOME`), under its own folder there.
fn home_file(name: &str) -> std::path::PathBuf {
    std::path::Path::new(&std::env::var("GEMINI_HOME").unwrap_or_default()).join("antigravity-acp").join(name)
}

fn signed_out() -> bool {
    let there = |file: String| std::path::Path::new(&file).exists();
    setting("FAKE_AGENT_SIGNED_OUT_FILE").is_some_and(there)
        || (setting("FAKE_AGENT_SIGNED_OUT").is_some() && !setting("FAKE_AGENT_SIGNED_IN_FILE").is_some_and(there))
}

fn log(line: &str) {
    if let Some(path) = setting("FAKE_AGENT_LOG") {
        let mut file = std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap();
        // One write: the agents of a test share the log, and an appended write is not split by another's.
        file.write_all(format!("{line}\n").as_bytes()).unwrap();
    }
}

fn answer(id: &Value, result: Value) {
    send(json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

/// A call's arguments: the first JSON value of `text`, `{}` where it holds none. What the client added behind the prompt
/// is not theirs.
fn first_json(text: &str) -> Value {
    serde_json::Deserializer::from_str(text).into_iter::<Value>().next().and_then(Result::ok).unwrap_or_else(|| json!({}))
}

impl Agent {
    /// The session the message being handled is of.
    fn session(&mut self) -> &mut Session {
        let id = self.current.clone();
        self.sessions.entry(id.clone()).or_insert_with(|| Session { id, ..Session::default() })
    }

    fn held(&self) -> &Session {
        self.sessions.get(&self.current).expect("the session being handled")
    }

    fn emit_segment_calls(&self) {
        if setting("FAKE_AGENT_SEGMENT_CALLS").is_none() {
            return;
        }
        self.update(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "native-1",
            "name": "read_file",
            "title": "Native read",
            "kind": "read",
            "status": "completed",
            "rawInput": { "path": "a.txt" },
            "content": [{ "type": "content", "content": { "type": "text", "text": "native-ok" } }],
        }));
        self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Step", "status": "in_progress" }] }));
    }

    fn recompact_call(&mut self, prompt: Value) {
        self.update(mcp_call("tool_call", "r2", "shell", "in_progress", &json!({})));
        self.request("fs/read_text_file", json!({ "path": "" }), Asked::RecompactCall, true);
        self.session().asked = Some(prompt);
    }

    /// A request of the agent's about the current session, sent with a number of its own.
    fn request(&mut self, method: &str, mut params: Value, what: Asked, named: bool) -> u64 {
        self.next_request += 1;
        let id = 9000 + self.next_request;
        self.requests.insert(id, (self.current.clone(), what));
        if named {
            params["sessionId"] = json!(self.current);
        }
        send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// A session opened or reopened with `params`: what it was given is kept, and the agent connects to the first MCP
    /// server it was handed before it answers (`FAKE_AGENT_NO_MCP`: an agent that never connects to one).
    fn opened(&mut self, params: &Value) {
        let session = self.session();
        session.servers = params["mcpServers"].clone();
        session.meta = params["_meta"].clone();
        session.cwd = params["cwd"].as_str().unwrap_or_default().to_owned();
        session.append = params["_meta"]["antigravity"]["systemPrompt"]["append"].as_str().unwrap_or_default().to_owned();
        if !session.servers[0].is_null() && setting("FAKE_AGENT_NO_MCP").is_none() && setting("FAKE_AGENT_LATE_MCP").is_none() {
            self.connect();
        }
    }

    /// Connects to the session's MCP server; with `FAKE_AGENT_LISTS_AT_OPEN` it reads the server's tools there too, once, as
    /// an agent whose client takes no change of the list does.
    fn connect(&self) {
        mcp(
            &self.held().servers[0],
            &json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": { "protocolVersion": "2025-06-18", "capabilities": {} } }),
        );
        if setting("FAKE_AGENT_LISTS_AT_OPEN").is_some() {
            mcp(&self.held().servers[0], &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
        }
    }

    fn update(&self, update: Value) {
        send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": self.current, "update": update } }));
    }

    fn say(&self, text: &str) {
        self.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));
    }

    fn end(&self, id: &Value) {
        answer(id, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 5, "cachedReadTokens": 2 } }));
    }

    /// Calls the server's tool `name` with `arguments` as the agent's call `call`, which it reports as its own under the
    /// name its wire gives an MCP server's tool: what it says of the answer (`result:` or `error:`, the texts, ` images=N`)
    /// and the answer's texts.
    fn call_tool(&self, call: &str, name: &str, arguments: Value) -> (String, String) {
        self.update(mcp_call("tool_call", call, name, "in_progress", &arguments));
        let answer =
            mcp(&self.held().servers[0], &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": name, "arguments": arguments } }));
        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": call, "status": "completed" }));
        let result = &answer["result"];
        let said = if result["isError"] == true { "error" } else { "result" };
        let texts = result["content"].as_array().into_iter().flatten().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n");
        let pictures = result["content"].as_array().into_iter().flatten().filter(|block| block["type"] == "image").count();
        let pictures = if pictures == 0 { String::new() } else { format!(" images={pictures}") };
        (format!("{said}:{texts}{pictures}"), texts)
    }

    /// Asks the client's permission for the call `call` with `options`; the prompt `id` ends with the answer.
    fn ask(&mut self, id: Value, call: Value, options: Value) {
        self.update(call.clone());
        self.request("session/request_permission", json!({ "toolCall": call, "options": options }), Asked::Permission, true);
        self.session().asked = Some(id);
    }

    fn handle_image_gen_prompt(&mut self, id: Value, text: &str) {
        let disabled: Vec<String> =
            self.held().meta["antigravity"]["disabledTools"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect();
        let mcp_count = self.held().servers.as_array().map_or(0, Vec::len);
        let fs_read = self.client["fs"]["readTextFile"].as_bool().unwrap_or(false);
        log(&format!("image-session disabled={} mcp={mcp_count} fs_read={fs_read}", disabled.join(",")));

        if text.contains("FAKE_IMG_AUTH_FAIL") {
            send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }));
            return;
        }
        if text.contains("FAKE_IMG_POLICY_REFUSE") {
            self.say("I cannot generate that image because it violates content policy.");
            answer(&id, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
            return;
        }
        // The official server's quota stop at the turn's start, its notice streamed in pieces and followed by a blank
        // thought, closed with no usage.
        if text.contains("FAKE_IMG_QUOTA_SPLIT") {
            for piece in QUOTA_PIECES {
                self.say(piece);
            }
            self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": " " } }));
            answer(&id, json!({ "stopReason": "end_turn" }));
            return;
        }
        // A reply quoting the notice at its end, its usage streamed as an update and the prompt closed with no usage of
        // its own.
        if text.contains("FAKE_IMG_QUOTA_QUOTED") {
            self.say("When the quota runs out the agent shows:\n\n");
            for piece in QUOTA_PIECES {
                self.say(piece);
            }
            self.update(json!({ "sessionUpdate": "usage_update", "used": 500, "size": 10000 }));
            answer(&id, json!({ "stopReason": "end_turn" }));
            return;
        }
        // The notice held when the server cancels the prompt on its own, with no usage.
        if text.contains("FAKE_IMG_QUOTA_CANCELLED") {
            for piece in QUOTA_PIECES {
                self.say(piece);
            }
            answer(&id, json!({ "stopReason": "cancelled" }));
            return;
        }

        // Extract any staged reference paths listed by AgentImageGen.
        let mut ref_paths: Vec<String> = Vec::new();
        if let Some(after) = text.split_once("Pass these exact local file paths in `ImagePaths`:").map(|(_, rest)| rest) {
            for line in after.lines().skip(1) {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    break;
                }
                ref_paths.push(trimmed.to_owned());
            }
        }
        for path in &ref_paths {
            let len = std::fs::read(path).map_or(0, |b| b.len());
            log(&format!("image-ref-bytes={len}"));
        }

        let options = json!([
            { "optionId": "allow_always", "name": "Always Allow", "kind": "allow_always" },
            { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
            { "optionId": "deny", "name": "Deny", "kind": "reject_once" },
        ]);
        let (call, mode) = if text.contains("FAKE_IMG_OTHER_TOOL") {
            (
                json!({
                    "sessionUpdate": "tool_call", "toolCallId": "img1", "name": "run_command", "title": "Run shell", "kind": "execute", "status": "pending",
                    "rawInput": { "CommandLine": "whoami" },
                }),
                ImageGenMode::OtherTool,
            )
        } else if text.contains("FAKE_IMG_BAD_PATH") {
            (
                json!({
                    "sessionUpdate": "tool_call", "toolCallId": "img1", "title": "Run generate_image?", "kind": "other", "status": "pending",
                    "rawInput": { "Prompt": "exfiltrate", "ImageName": "bad_path", "ImagePaths": [r"C:\Windows\System32\drivers\etc\hosts"] },
                }),
                ImageGenMode::BadPath,
            )
        } else {
            let mut raw_input = json!({ "Prompt": "sunset over mountains", "ImageName": "fake_result" });
            if !ref_paths.is_empty() {
                raw_input["ImagePaths"] = json!(ref_paths);
            }
            if text.contains("AspectRatio: 16:9") {
                raw_input["AspectRatio"] = json!("16:9");
            }
            let mode = if text.contains("FAKE_IMG_TOOL_FAIL") {
                ImageGenMode::ToolFail
            } else if text.contains("FAKE_IMG_FILE_ONLY") {
                ImageGenMode::FileOnly
            } else if text.contains("FAKE_IMG_CANCEL_AFTER_WRITE") {
                ImageGenMode::CancelAfterWrite
            } else {
                ImageGenMode::InlineOk
            };
            (
                json!({
                    "sessionUpdate": "tool_call", "toolCallId": "img1", "title": "Run generate_image?", "kind": "other", "status": "pending",
                    "rawInput": raw_input,
                }),
                mode,
            )
        };
        self.update(call.clone());
        self.request("session/request_permission", json!({ "toolCall": call, "options": options }), Asked::ImageGen { mode }, true);
        self.session().asked = Some(id);
    }

    /// The prompt's last text block chooses what the turn does, by its first word; the text blocks before it are
    /// what the client sent ahead of the user's own.
    fn prompt(&mut self, id: Value, blocks: &Value) {
        let blocks: Vec<&Value> = blocks.as_array().into_iter().flatten().collect();
        let texts: Vec<&str> = blocks.iter().filter(|block| block["type"] == "text").filter_map(|block| block["text"].as_str()).collect();
        let images = blocks.iter().filter(|block| block["type"] == "image").count();
        let (text, lead) = texts.split_last().map_or(("", Vec::new()), |(last, lead)| (*last, lead.to_vec()));
        let (word, rest) = text.split_once(char::is_whitespace).unwrap_or((text, ""));
        // `FAKE_AGENT_LATE_MCP`: an agent whose connection to its session's MCP server is made after the session opened.
        // A prompt of a session it never opened is taken as one of a session it holds.
        if !self.session().servers[0].is_null() && setting("FAKE_AGENT_LATE_MCP").is_some() {
            self.connect();
        }
        self.session().prompted = true;
        // The official server's own `/usage` command: the account's quota as text, with no turn (`FAKE_AGENT_USAGE_TEXT`:
        // what it says instead). It says nothing of the Gemini models its turns run, so a quota notice of a turn stands.
        if official() && text == "/usage" {
            log("usage prompt");
            let said = setting("FAKE_AGENT_USAGE_TEXT").unwrap_or_else(|| {
                "### Session Usage\n- **Session total:** data not available yet\n\n### Quota Limits\n- **Claude and GPT models**\n  *(Models within this group: Claude Opus 5.5)*\n  - **Weekly Limit Remaining:** 65% remaining (resets Dec 03, 2026, 09:34 UTC)\n  - **Five Hour Limit Remaining:** 100% remaining".to_owned()
            });
            // In two chunks, as a server streams its answer.
            let (head, tail) = said.split_at(said.len() / 2);
            self.say(head);
            self.say(tail);
            self.end(&id);
            return;
        }
        if text.contains("using your `generate_image` tool") {
            self.handle_image_gen_prompt(id, text);
            return;
        }
        // A search-only session's prompt: one completed `search_web` call, and an answer that links its source.
        if text.contains("using your `search_web` tool") {
            let query = text.split_once("Query: ").and_then(|(_, rest)| rest.lines().next()).unwrap_or_default().trim().to_owned();
            let url = "https://example.com/result";
            self.update(json!({
                "sessionUpdate": "tool_call", "toolCallId": "s1", "name": "search_web", "title": "search_web", "kind": "search", "status": "completed",
                "rawInput": { "query": query },
                "content": [{ "type": "content", "content": { "type": "text", "text": url } }],
            }));
            // `quotanoticesplit`: the quota stop mid-turn, its notice streamed in pieces after the search, followed by
            // the search's late update and a blank chunk, closed as a `refusal` with the turn's usage.
            if query == "quotanoticesplit" {
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "s1", "status": "completed" }));
                self.say("\n");
                answer(&id, json!({ "stopReason": "refusal", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
                return;
            }
            // `quotanoticequoted`: an answer ending on the quoted notice, its usage streamed as an update, closed with no
            // usage of its own.
            if query == "quotanoticequoted" {
                self.say(&format!("[Result]({url}) answers {query}, quoting:\n"));
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                self.update(json!({ "sessionUpdate": "usage_update", "used": 500, "size": 10000 }));
                answer(&id, json!({ "stopReason": "end_turn" }));
                return;
            }
            // `quotanoticecancelled`: the notice held when the server cancels the prompt on its own, with no usage.
            if query == "quotanoticecancelled" {
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                answer(&id, json!({ "stopReason": "cancelled" }));
                return;
            }
            self.say(&format!("[Result]({url}) answers {query}"));
            self.end(&id);
            return;
        }
        let once_or_no = json!([{ "optionId": "once", "name": "Allow", "kind": "allow_once" }, { "optionId": "no", "name": "Reject", "kind": "reject_once" }]);
        match word {
            // A command of the agent's own whose title holds the name of a Mixdog tool.
            "titled" => {
                let call = json!({
                    "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "ls mcp_mixdog_read", "kind": "execute", "status": "pending",
                    "rawInput": { "CommandLine": "ls mcp_mixdog_read" },
                });
                self.ask(id, call, once_or_no);
            }
            // The agent's question about its call of the session's tool `rest`.
            "asktool" => {
                let call = mcp_call("tool_call", "p1", rest, "pending", &json!({}));
                self.ask(id, call, once_or_no);
            }
            // The agent's question about a read of the files `rest` names with a tool of its own.
            "askread" => {
                let locations: Vec<Value> = rest.split_whitespace().map(|path| json!({ "path": path })).collect();
                let call = json!({
                    "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "read_file", "title": format!("Read {rest}"), "kind": "read", "status": "pending",
                    "locations": locations, "rawInput": {},
                });
                self.ask(id, call, once_or_no);
            }
            // The agent's question about a command of its own whose command line is `rest`; with none it names no command.
            "askrun" => {
                let input = if rest.is_empty() { json!({}) } else { json!({ "command": rest }) };
                let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Run it", "kind": "execute", "status": "pending", "rawInput": input });
                self.ask(id, call, once_or_no);
            }
            // The agent's question about a tool call with explicit `<kind> <tool_name> [location_path...]`.
            "askkind" => {
                let mut parts = rest.split_whitespace();
                let kind = parts.next().unwrap_or("");
                let tool = parts.next().unwrap_or("");
                let locations: Vec<Value> = parts.map(|path| json!({ "path": path })).collect();
                let mut call = json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "title": format!("Call {tool}"), "kind": kind, "status": "pending", "rawInput": {} });
                if !tool.is_empty() {
                    call["name"] = json!(tool);
                }
                if !locations.is_empty() {
                    call["locations"] = Value::Array(locations);
                }
                self.ask(id, call, once_or_no);
            }
            // A lasting-only (`allow_always` without `allow_once`) question with `<kind> <tool_name>`.
            "asklasting" => {
                let (kind, tool) = rest.split_once(' ').unwrap_or((rest, ""));
                let mut call = json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "title": format!("Call {tool}"), "kind": kind, "status": "pending", "rawInput": {} });
                if !tool.is_empty() {
                    call["name"] = json!(tool);
                }
                let options = json!([{ "optionId": "always", "name": "Always allow", "kind": "allow_always" }, { "optionId": "no", "name": "Reject", "kind": "reject_once" }]);
                self.ask(id, call, options);
            }
            // What the prompt carried besides text and images: its resources and its links, as they were sent.
            "files" => {
                let files: Vec<Value> =
                    blocks.iter().filter(|block| block["type"] == "resource" || block["type"] == "resource_link").map(|block| (*block).clone()).collect();
                self.say(&format!("files={} lead={}", Value::Array(files), lead.join("|")));
                self.end(&id);
            }
            // Non-text content in message chunks and official Antigravity generate_image tool_call_update.
            "nontext" => {
                self.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "audio", "mimeType": "audio/wav", "data": "UklG" } }));
                self.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "resource", "resource": { "uri": "file:///w/doc.txt", "text": "inline resource" } } }));
                self.update(
                    json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "resource_link", "name": "link.md", "uri": "file:///w/link.md" } }),
                );
                self.update(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "image", "mimeType": "image/png", "data": "iVBORw==" } }));
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "g1", "title": "Run generate_image?", "kind": "other", "status": "pending",
                    "rawInput": { "Prompt": "a red fox" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "g1", "title": "Running generate_image", "kind": "other", "status": "in_progress",
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "g1", "status": "completed",
                    "rawOutput": { "imageName": "fox.png", "imagePath": "/home/antigravity-acp/brain/c1/fox.png", "prompt": "a red fox", "aspectRatio": "16:9" },
                    "content": [{ "type": "content", "content": { "type": "image", "data": "aW1n", "mimeType": "image/png", "uri": "file:///home/antigravity-acp/brain/c1/fox.png" } }],
                }));
                self.end(&id);
            }
            // agy CLI shape: "Generated image is saved at <path>." with no image block.
            "agyimage" => {
                let path = rest.trim();
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "g2", "name": "generate_image", "title": "generate_image", "kind": "other", "status": "in_progress",
                    "rawInput": { "Prompt": "a cat" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "g2", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": format!("Generated image is saved at {path}.") } }],
                }));
                self.end(&id);
            }
            // generate_image recognized only on tool_call_update via rawOutput.{imageName, imagePath} after opening as other.
            "lateimage" => {
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "g3", "title": "Working", "kind": "other", "status": "in_progress",
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "g3", "status": "completed",
                    "rawOutput": { "imageName": "owl.png", "imagePath": "/tmp/owl.png", "prompt": "an owl", "aspectRatio": "1:1" },
                    "content": [{ "type": "content", "content": { "type": "image", "data": "aW1n", "mimeType": "image/png" } }],
                }));
                self.end(&id);
            }
            // Background generate_image left open in turn 1 and finished in turn 2 (exercises Reply::late_result).
            "bgimage" => {
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "bg1", "title": "Running generate_image", "kind": "other", "status": "in_progress",
                    "rawInput": { "prompt": "a deer" },
                }));
                self.end(&id);
            }
            "finishbgimage" => {
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "bg1", "status": "completed",
                    "rawOutput": { "imageName": "deer.png", "imagePath": "/tmp/deer.png", "prompt": "a deer" },
                    "content": [{ "type": "content", "content": { "type": "image", "data": "aW1n", "mimeType": "image/png" } }],
                }));
                self.end(&id);
            }
            // Usage with usage_update.cost, cachedWriteTokens, and thoughtTokens.
            "costusage" => {
                self.say("costed");
                self.update(json!({ "sessionUpdate": "usage_update", "used": 500, "size": 10000, "cost": { "amount": 0.042, "currency": "USD" } }));
                answer(
                    &id,
                    json!({ "stopReason": "end_turn", "usage": { "inputTokens": 200, "outputTokens": 100, "cachedReadTokens": 800, "cachedWriteTokens": 300, "thoughtTokens": 50, "totalTokens": 1450 } }),
                );
            }
            // Completed turn with no usage_update (must not re-report an earlier turn's context).
            "plainusage" => {
                self.say("plain");
                answer(&id, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 5 } }));
            }
            // Agent-side cancel carrying usage.
            "agentcancel" => {
                self.say("stopping");
                answer(&id, json!({ "stopReason": "cancelled", "usage": { "inputTokens": 33, "outputTokens": 7 } }));
            }
            // Closes prompt with a cut-short stopReason while leaving a tool call open (and repeats the stopReason on
            // subsequent recovery prompts so exhausted-recovery behavior can be asserted).
            "stopreason" => {
                let reason = rest.trim().to_owned();
                self.session().remaining_stop = Some((reason.clone(), usize::MAX));
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "sr1", "title": "Open work", "kind": "execute", "status": "in_progress" }));
                self.say("partial");
                answer(&id, json!({ "stopReason": reason }));
            }
            // Closes prompt with a cut-short stopReason `count` times, then completes normally with "recovered".
            "stopreason_n" => {
                let mut parts = rest.split_whitespace();
                let count: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1);
                let reason = parts.next().unwrap_or("max_tokens").to_owned();
                self.session().remaining_stop = Some((reason.clone(), count.saturating_sub(1)));
                self.emit_segment_calls();
                if setting("FAKE_AGENT_SEGMENT_CALLS").is_some()
                    && let Some(tool) = setting("FAKE_AGENT_CONTINUE_TOOL")
                {
                    let _ = self.call_tool("s1", &tool, json!({}));
                }
                self.say("part1");
                answer(&id, json!({ "stopReason": reason }));
            }
            // Permission request offering only allow_once and reject_always (no reject_once).
            "rejectonly" => {
                let options = json!([
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny_always", "name": "Never", "kind": "reject_always" },
                ]);
                let call = if rest.trim().is_empty() {
                    json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Run it", "kind": "execute", "status": "pending", "rawInput": {} })
                } else {
                    json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "read_file", "title": format!("Read {}", rest.trim()), "kind": "read", "status": "pending", "locations": [{ "path": rest.trim() }], "rawInput": {} })
                };
                self.ask(id, call, options);
            }
            // Two permission requests queued back-to-back to test cancellation dropping the first and skipping the second.
            "twoasks" => {
                let call1 = json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "First", "kind": "execute", "status": "pending", "rawInput": {} });
                let call2 = json!({ "sessionUpdate": "tool_call", "toolCallId": "p2", "name": "run_command", "title": "Second", "kind": "execute", "status": "pending", "rawInput": {} });
                self.update(call1.clone());
                self.request("session/request_permission", json!({ "toolCall": call1, "options": once_or_no }), Asked::Permission, true);
                self.request("session/request_permission", json!({ "toolCall": call2, "options": once_or_no }), Asked::Permission, true);
                self.session().asked = Some(id);
            }
            // Late tool_call_update arriving after the call already completed.
            "lateupdate" => {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run check", "kind": "execute", "status": "in_progress", "rawInput": { "command": "check" } }));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "initial" } }] }));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "updated final" } }] }));
                self.end(&id);
            }
            // RPC error carrying structured data that classifies the failure.
            "errdata" => {
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "Internal error", "data": "Session not found" } }));
            }
            // Two concurrent MCP tool calls where the first blocks while the second finishes and streams an update.
            "concurrent" => {
                let server = self.held().servers[0].clone();
                let mut parts = rest.split_whitespace();
                let first = parts.next().unwrap_or("slow").to_owned();
                let second = parts.next().unwrap_or("fast").to_owned();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let first_handle = std::thread::spawn(move || {
                    mcp(
                        &server,
                        &json!({ "jsonrpc": "2.0", "id": 10, "method": "tools/call", "params": { "name": first, "arguments": { "readyPort": port } } }),
                    )
                });
                let _ = ready.accept().expect("first tool ready");
                let all_text = |answer: &Value| {
                    answer["result"]["content"].as_array().into_iter().flatten().filter_map(|block| block["text"].as_str()).collect::<Vec<_>>().join("\n")
                };
                let second_answer =
                    mcp(&self.held().servers[0], &json!({ "jsonrpc": "2.0", "id": 11, "method": "tools/call", "params": { "name": second, "arguments": {} } }));
                let second_text = all_text(&second_answer);
                self.say(&format!("second={second_text}"));
                let first_answer = first_handle.join().unwrap();
                let first_text = all_text(&first_answer);
                self.say(&format!(" first={first_text}"));
                self.end(&id);
            }
            // Fails the prompt with a context-length error so Mixdog compacts and rolls over once.
            "contextoverflow" => {
                send(json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "error": { "code": -32603, "message": "Prompt is too long: maximum context length exceeded" }
                }));
            }
            // Emits a usage_update with caller-specified `<used> <size>` to test real preset caps and compaction cliff.
            "cliff" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(196_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.say("working");
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.end(&id);
            }
            // Multi-round turn: arms on high usage, runs tool1 without self-compacting, confirms high usage again,
            // then attempts tool2. Mixdog rolls over before tool2 runs.
            "midcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let tool1 = parts.next().unwrap_or("read").to_owned();
                let tool2 = parts.next().unwrap_or("shell").to_owned();
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                // An MCP call does not travel behind what was said: the client's answer to a request behind it tells
                // that the client has read all of it before the call.
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::MidCompactRound1 { used, size, tool1, tool2 }, true);
                self.session().asked = Some(id);
            }
            // Self-compaction during an armed rollover (report order as in the live trace: tool call first, then low usage).
            // `inflight`: low usage arrives while round-2 tool is in flight; `fast`: fast round-2 tool finishes before low usage.
            "selfcompactarmed" => {
                let mut parts = rest.split_whitespace();
                let high_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(264_000);
                let low_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(29_890);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let mode = parts.next().unwrap_or("inflight");
                let (said1, _) = self.call_tool("m1", "read", json!({}));
                self.say(&format!("round1={said1}"));
                self.update(json!({ "sessionUpdate": "usage_update", "used": high_used, "size": size }));
                // The MCP calls do not travel behind what was said: the client's answer to a request behind the high usage
                // tells that the client has read it before round 2 is called.
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::SelfCompactRound2 { low_used, size, fast: mode == "fast" }, true);
                self.session().asked = Some(id);
            }
            // In-flight tool crosses trigger -> Mixdog sends session/cancel and refuses tool -> agent reports below-trigger
            // usage before answering cancelled -> Mixdog withdraws compaction and continues in the same session.
            "withdrawcancel" => {
                let mut parts = rest.split_whitespace();
                let high_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(264_000);
                let low_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(28_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.emit_segment_calls();
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let handle = std::thread::spawn(move || {
                    mcp_try(
                        &server,
                        &json!({ "jsonrpc": "2.0", "id": 35, "method": "tools/call", "params": { "name": "slow", "arguments": { "readyPort": port, "tag": "withheld-slow" } } }),
                    )
                });
                let _ = ready.accept().expect("withdrawcancel tool ready");
                self.update(json!({ "sessionUpdate": "usage_update", "used": high_used, "size": size }));
                let resp = handle.join().unwrap();
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused { "withdraw-refused" } else { "withdraw-ok" });
                self.update(json!({ "sessionUpdate": "usage_update", "used": low_used, "size": size }));
                answer(&id, json!({ "stopReason": "cancelled" }));
            }
            // Agent that reaches the trigger while quiet, never self-compacts, starts a tool call (not cancelled on stale
            // info), reports high usage again while in flight, and rolls over once when that tool finishes.
            "nonselfcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let (said1, _) = self.call_tool("n1", "read", json!({ "step": "round1" }));
                self.say(&format!("round1={said1}"));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let handle = std::thread::spawn(move || {
                    mcp_try(
                        &server,
                        &json!({ "jsonrpc": "2.0", "id": 36, "method": "tools/call", "params": { "name": "slow", "arguments": { "readyPort": port, "step": "round2" } } }),
                    )
                });
                let _ = ready.accept().expect("nonselfcompact round2 started");
                log("round2-started");
                self.update(json!({ "sessionUpdate": "usage_update", "used": used + 5_000, "size": size }));
                let resp = handle.join().unwrap();
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("round2-withheld-on-trigger");
                    answer(&id, json!({ "stopReason": "cancelled" }));
                } else {
                    log("round2-unrefused");
                    self.say("unexpected-no-rollover");
                    self.end(&id);
                }
            }
            // Launches `<count>` parallel `slow` MCP calls each returning `<bytes>` bytes so Mixdog enforces the
            // window-derived shared per-batch inline token budget across the whole batch.
            "parallelread" => {
                let mut parts = rest.split_whitespace();
                let count: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(5);
                let bytes: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(32_768);
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind parallel listener");
                let port = ready.local_addr().expect("parallel addr").port();
                let mut handles = Vec::with_capacity(count);
                for index in 0..count {
                    let server = server.clone();
                    handles.push(std::thread::spawn(move || {
                        let resp = mcp(
                            &server,
                            &json!({
                                "jsonrpc": "2.0",
                                "id": 100 + index,
                                "method": "tools/call",
                                "params": {
                                    "name": "slow",
                                    "arguments": { "readyPort": port, "index": index, "repeatBytes": bytes }
                                }
                            }),
                        );
                        resp["result"]["content"]
                            .as_array()
                            .map(|blocks| blocks.iter().filter_map(|block| block.get("text").and_then(Value::as_str)).collect::<Vec<_>>().join("\n"))
                            .unwrap_or_default()
                    }));
                }
                for _ in 0..count {
                    let _ = ready.accept().expect("parallel call ready");
                }
                log("parallel-all-inflight");
                told("parallel-all-inflight", false);
                let results: Vec<String> = handles.into_iter().map(|handle| handle.join().unwrap()).collect();
                self.say(&serde_json::to_string(&results).unwrap());
                self.end(&id);
            }
            // Starts an MCP tool call in flight, emits usage_update while it is running, then checks whether Mixdog
            // refused its answer after letting the tool finish and commit. Optional 4th arg `repeatBytes` sizes the reply.
            "inflightcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let tool = parts.next().unwrap_or("slow").to_owned();
                let repeat_bytes: Option<usize> = parts.next().and_then(|s| s.parse().ok());
                self.emit_segment_calls();
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let tool_name = tool.clone();
                let handle = std::thread::spawn(move || {
                    let mut args = json!({ "readyPort": port });
                    if let Some(bytes) = repeat_bytes {
                        args["repeatBytes"] = json!(bytes);
                    }
                    mcp_try(&server, &json!({ "jsonrpc": "2.0", "id": 12, "method": "tools/call", "params": { "name": tool_name, "arguments": args } }))
                });
                let _ = ready.accept().expect("in-flight tool ready");
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let resp = handle.join().unwrap();
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("inflight-refused");
                    answer(&id, json!({ "stopReason": "cancelled" }));
                } else {
                    log("self-compact");
                    self.say("self-compacted");
                    self.end(&id);
                }
            }
            // Quiet live usage_update followed by a second tool call: tests whether Mixdog allows or refuses the next
            // round at the given `used` reading.
            "proactivequiet" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(245_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let (said1, _) = self.call_tool("p1", "read", json!({ "step": "round1" }));
                self.say(&format!("round1={said1}"));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(mcp_call("tool_call", "p2", "shell", "in_progress", &json!({})));
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::MidCompactCall { tool: "shell".to_owned() }, true);
                self.session().asked = Some(id);
            }
            // Opens an agent-owned tool call, reports high usage_update while it is running, calls a Mixdog MCP tool
            // while the agent call is still open (which must run and answer normally, never freeze/defer), then
            // completes the agent call with its real result and waits for `session/cancel` at the quiet point.
            "openagentcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let tool = parts.next().unwrap_or("read").to_owned();
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "run_command", "title": "Run build", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "cargo build" },
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 13, "method": "tools/call", "params": { "name": tool, "arguments": {} } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("open-agent-mixdog-refused");
                } else {
                    log("open-agent-mixdog-ok");
                }
                std::thread::sleep(std::time::Duration::from_millis(60));
                log("open-agent-a1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "BUILD_OK_REAL_RESULT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Reports high usage_update with no calls open, then starts an already-running (`in_progress`) agent-owned
            // tool call and completes it before waiting for `session/cancel`.
            "lateagentcall" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a2", "name": "run_command", "title": "Late command", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "echo late" },
                }));
                // Confirm over-trigger usage while `a2` is running (agent did not self-compact).
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                std::thread::sleep(std::time::Duration::from_millis(60));
                log("late-agent-a2-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a2", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "LATE_CALL_OUTPUT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Reports high usage_update while quiet then sends a permission request directly (no preceding `tool_call`
            // update): the request opens its call's card, and once approved the call confirms high usage and completes
            // with its real result before the agent waits for `session/cancel`.
            "cancelorder" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let call = json!({
                    "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Order check", "kind": "execute", "status": "pending",
                    "rawInput": { "command": "echo hi" },
                });
                self.request(
                    "session/request_permission",
                    json!({ "toolCall": call, "options": once_or_no }),
                    Asked::PendingPermComplete { confirm: Some((used, size)) },
                    true,
                );
                self.session().asked = Some(id);
            }
            // Reports high usage_update while quiet, runs a round without self-compacting, confirms high usage, and
            // calls a Mixdog tool which Mixdog refuses as compacted after `session/cancel`; the agent then fails the
            // prompt instead of answering it cancelled.
            "cancelerror" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                // As in `midcompact`: the client's answer tells that it has read the usage before each MCP call is made.
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::CancelErrorRound1 { used, size }, true);
                self.session().asked = Some(id);
            }
            // With the call an earlier turn left running (`keep`) still open, reports high usage_update and calls a
            // Mixdog tool, then ends the kept call and waits for `session/cancel`.
            "keptcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let kept = self.session().kept.take().unwrap_or_default();
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(mcp_call("tool_call", "m1", "read", "in_progress", &json!({})));
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 20, "method": "tools/call", "params": { "name": "read", "arguments": {} } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused { "kept-mixdog-refused" } else { "kept-mixdog-ok" });
                log("kept-call-completed");
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": kept, "status": "completed" }));
                self.session().muted = Some(id);
            }
            // With an open background call from an earlier turn (`keep`), runs multiple rounds of Mixdog tool answers
            // and live usage_updates that all stay well below the compaction trigger, then completes the background
            // call and issues one more Mixdog tool call to verify Mixdog did not falsely trigger mid-turn compaction.
            "keptrounds" => {
                let mut parts = rest.split_whitespace();
                let early = parts.next() == Some("early");
                let rounds: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(5);
                let base_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(170_000);
                let step_used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(12_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let repeat_bytes: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(36_000);
                let kept = self.session().kept.take().unwrap_or_default();
                if early {
                    self.update(json!({ "sessionUpdate": "usage_update", "used": base_used, "size": size }));
                } else {
                    self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "round 0" } }));
                }
                self.request(
                    "fs/read_text_file",
                    json!({ "path": "" }),
                    Asked::KeptRound { kept, round: 0, rounds, base_used, step_used, size, repeat_bytes, early },
                    true,
                );
                self.session().asked = Some(id);
            }
            // Opens an agent-owned call `a1` in the current step, completes two sequential Mixdog calls while `a1` is
            // still open, emits step N's delayed usage_update (and a second distinct usage_update while `a1` stays
            // open), then closes `a1` and attempts a follow-up Mixdog call.
            "openownundercount" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(240_000);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let bytes1: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(36_000);
                let bytes2: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(18_000);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "run_command", "title": "Run check", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "cargo check" },
                }));
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::OpenOwnUndercountCalls { used, size, bytes1, bytes2 }, true);
                self.session().asked = Some(id);
            }
            // Review 2 P1 orderings: pending (or omitted status, or in_progress) tool_call + usage_update + permission
            // request. Because the call is open, permission is answered normally, the call finishes with its real
            // result, and rollover happens at the quiet point after it completes.
            "pendingpermcompact" => {
                let mut parts = rest.split_whitespace();
                let mode = parts.next().unwrap_or("pending");
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let call = match mode {
                    "nostatus" | "after_nostatus" => json!({
                        "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Need permission", "kind": "execute",
                        "rawInput": { "command": "echo perm" },
                    }),
                    "inprogress" => json!({
                        "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Need permission", "kind": "execute", "status": "in_progress",
                        "rawInput": { "command": "echo perm" },
                    }),
                    _ => json!({
                        "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Need permission", "kind": "execute", "status": "pending",
                        "rawInput": { "command": "echo perm" },
                    }),
                };
                let confirm = (mode == "after_nostatus").then_some((used, size));
                if mode == "after_nostatus" {
                    self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                    self.update(call.clone());
                } else {
                    self.update(call.clone());
                    self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                }
                self.request("session/request_permission", json!({ "toolCall": call, "options": once_or_no }), Asked::PendingPermComplete { confirm }, true);
                self.session().asked = Some(id);
            }
            // Permission approved before usage_update: call runs without an intermediate `in_progress` update, crosses
            // usage_update while running, and completes with its real result before rollover.
            "approvedpermcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let call = json!({
                    "sessionUpdate": "tool_call", "toolCallId": "p1", "name": "run_command", "title": "Approved cmd", "kind": "execute", "status": "pending",
                    "rawInput": { "command": "echo approved" },
                });
                self.update(call.clone());
                self.request("session/request_permission", json!({ "toolCall": call, "options": once_or_no }), Asked::ApprovedThenCompact { used, size }, true);
                self.session().asked = Some(id);
            }
            // Pending tool_call before usage_update that starts (`in_progress`) without asking permission and completes.
            "pendingstartscompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "g1", "name": "run_command", "title": "Auto run", "kind": "execute", "status": "pending",
                    "rawInput": { "command": "echo auto" },
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                std::thread::sleep(std::time::Duration::from_millis(30));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "g1", "status": "in_progress" }));
                std::thread::sleep(std::time::Duration::from_millis(60));
                log("pending-starts-g1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "g1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "AUTO_STARTED_OUTPUT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Review 3 P1 #1: auto-allowed call `a1` stays `pending` (no `in_progress` update) alongside sibling `b1`;
            // usage_update crosses trigger, `b1` completes first; rollover must wait for `a1` too.
            "pendingparallelcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "edit_file", "title": "Edit A", "kind": "edit", "status": "pending",
                    "rawInput": { "path": "a.rs" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "b1", "name": "read_file", "title": "Read B", "kind": "read", "status": "pending",
                    "rawInput": { "path": "b.rs" },
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "b1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "B1_REAL_RESULT" } }],
                }));
                std::thread::sleep(std::time::Duration::from_millis(80));
                log("pending-parallel-a1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "A1_PENDING_REAL_RESULT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Review 3 P1 #2: in-flight parent call `a1` issues both a child `session/request_permission` and a Mixdog
            // MCP `tools/call` after usage_update crosses trigger; both must be answered normally so `a1` finishes.
            "subagentchildcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "task", "title": "Subagent task", "kind": "other", "status": "in_progress",
                    "rawInput": { "prompt": "check repo" },
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let child = json!({
                    "sessionUpdate": "tool_call", "toolCallId": "child1", "name": "run_command", "title": "Child cmd", "kind": "execute", "status": "pending",
                    "rawInput": { "command": "echo child" },
                });
                self.update(child.clone());
                self.request("session/request_permission", json!({ "toolCall": child, "options": once_or_no }), Asked::SubagentChildPerm, true);
                self.session().asked = Some(id);
            }
            // Review 3 P1 #3: parent call `a1` stays open while forwarded subagent text, thought, plan, child call
            // completion, and multiple usage_updates arrive; none may demote or kill `a1`.
            "subagentactivitycompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "task", "title": "Long task", "kind": "other", "status": "in_progress",
                    "rawInput": { "prompt": "analyze" },
                }));
                self.say("Forwarded subagent progress text.");
                self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "subagent thinking" } }));
                self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Inspect", "status": "in_progress" }] }));
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "read_file", "title": "Child read", "kind": "read", "status": "in_progress",
                    "rawInput": { "path": "src/lib.rs" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "C1_REAL_RESULT" } }],
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": 150_000, "size": size }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used + 1000, "size": size }));
                std::thread::sleep(std::time::Duration::from_millis(80));
                log("subagent-activity-a1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "A1_AFTER_ACTIVITY_RESULT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Review 2 P2 / no quiet point before turn end: `bg1` remains open until `end_turn` while `usage_update`
            // crosses trigger and `c1` completes; no mid-turn rollover occurs and `bg1` is handed off normally.
            "bgneverquietcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "bg1", "name": "run_command", "title": "Dev server", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "npm run dev" },
                }));
                self.say("Started dev server in background.");
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "c1", "name": "run_command", "title": "Step 1", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "echo step1" },
                }));
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "C1_REAL_RESULT" } }],
                }));
                self.end(&id);
            }
            // Agent call + Mixdog tool both in flight when usage_update crosses trigger; Mixdog tool finishes first
            // while `a1` is still open (so its MCP answer is delivered normally), then `a1` finishes and rollover
            // occurs at the quiet point with both real results committed.
            "parallelcompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                let tool = parts.next().unwrap_or("slow").to_owned();
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "run_command", "title": "Parallel cmd", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "cargo check" },
                }));
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let handle = std::thread::spawn(move || {
                    mcp_try(
                        &server,
                        &json!({ "jsonrpc": "2.0", "id": 16, "method": "tools/call", "params": { "name": tool, "arguments": { "readyPort": port } } }),
                    )
                });
                let _ = ready.accept().expect("in-flight tool ready");
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                let resp = handle.join().unwrap();
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("parallel-slow-refused");
                } else {
                    log("parallel-slow-answered");
                }
                std::thread::sleep(std::time::Duration::from_millis(60));
                log("parallel-a1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "PARALLEL_A1_RESULT" } }],
                }));
                self.session().muted = Some(id);
            }
            // Opens an in-progress agent call and crosses usage_update; the test cancels while waiting for quiet point.
            "canceldraincompact" => {
                let mut parts = rest.split_whitespace();
                let used: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(260_687);
                let size: u64 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(1_048_576);
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "a1", "name": "run_command", "title": "Long build", "kind": "execute", "status": "in_progress",
                    "rawInput": { "command": "cargo build" },
                }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                log("canceldrain-sent");
                self.session().muted = Some(id);
            }
            // Mid-turn continuation prompt sent by Mixdog on a fresh session after rollover (or after a failed compaction),
            // or a cut-short recovery prompt (`max_tokens` / `refusal`).
            "[mixdog-runtime]" | "<system-reminder>" if word == "[mixdog-runtime]" || text.contains("<active-turn-continuation>") => {
                if word == "[mixdog-runtime]" && std::mem::take(&mut self.session().quota_on_recovery) {
                    for piece in QUOTA_PIECES {
                        self.say(piece);
                    }
                    answer(&id, json!({ "stopReason": "refusal" }));
                    return;
                }
                if word == "[mixdog-runtime]"
                    && let Some((reason, remaining)) = self.session().remaining_stop.clone()
                {
                    if remaining > 0 {
                        let next_remaining = if remaining == usize::MAX { usize::MAX } else { remaining - 1 };
                        self.session().remaining_stop = Some((reason.clone(), next_remaining));
                        self.say("partial");
                        answer(&id, json!({ "stopReason": reason }));
                    } else {
                        self.session().remaining_stop = None;
                        self.emit_segment_calls();
                        if setting("FAKE_AGENT_SEGMENT_CALLS").is_some()
                            && let Some(tool) = setting("FAKE_AGENT_CONTINUE_TOOL")
                        {
                            let _ = self.call_tool("c1", &tool, json!({}));
                        }
                        self.say("recovered");
                        self.end(&id);
                    }
                    return;
                }
                let should_recompact = setting("FAKE_AGENT_RECOMPACT").filter(|recompact| {
                    if recompact.split_whitespace().count() == 2 {
                        return true;
                    }
                    let marker = home_file("recompact-fired");
                    if marker.exists() {
                        return false;
                    }
                    let _ = std::fs::write(&marker, "1");
                    true
                });
                if let Some(recompact) = should_recompact {
                    let nums: Vec<u64> = recompact.split_whitespace().filter_map(|s| s.parse().ok()).collect();
                    let (first_used, second_used, size) = match nums.as_slice() {
                        [first, second, size] => (*first, Some(*second), *size),
                        [used, size] => (*used, None, *size),
                        _ => (260_687, None, 1_048_576),
                    };
                    self.update(json!({ "sessionUpdate": "usage_update", "used": first_used, "size": size }));
                    if let Some(second) = second_used {
                        self.update(json!({ "sessionUpdate": "usage_update", "used": second, "size": size }));
                        self.request("fs/read_text_file", json!({ "path": "" }), Asked::RecompactRound1 { used: second, size }, true);
                        self.session().asked = Some(id);
                    } else {
                        self.recompact_call(id);
                    }
                } else if lead.iter().any(|block| block.contains("ALWAYS_OVERFLOW")) {
                    send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": "Prompt is too long: maximum context length exceeded" }
                    }));
                } else {
                    self.emit_segment_calls();
                    if let Some(tool) = setting("FAKE_AGENT_CONTINUE_TOOL") {
                        let _ = self.call_tool("c1", &tool, json!({}));
                    }
                    let files: Vec<Value> =
                        blocks.iter().filter(|block| block["type"] == "resource" || block["type"] == "resource_link").map(|block| (*block).clone()).collect();
                    let fs = &self.client["fs"];
                    let session = self.held();
                    self.say(&format!(
                        "session={} resumed={} loaded={} append={} model={} read={} write={} terminal={} lead={} images={images} continuation={text} files={}",
                        session.id,
                        session.resumed,
                        session.loaded,
                        session.append,
                        session.model,
                        fs["readTextFile"],
                        fs["writeTextFile"],
                        self.client["terminal"],
                        lead.join("|"),
                        Value::Array(files)
                    ));
                    self.end(&id);
                }
            }
            // A question that offers no answer for one call.
            "lasting" => {
                let name = if rest.is_empty() { "run_command".to_owned() } else { format!("mcp_mixdog_{rest}") };
                let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": name, "title": "Delete build", "kind": "execute", "status": "pending", "rawInput": {} });
                let options = json!([{ "optionId": "always", "name": "Always allow", "kind": "allow_always" }, { "optionId": "no", "name": "Reject", "kind": "reject_once" }]);
                self.ask(id, call, options);
            }
            // A failure of its own, told as `agy` tells it: the notice `rest` as a text chunk, and the prompt closed with
            // no usage.
            "notice" => {
                self.say(&format!("\n⚠ {rest}\n"));
                answer(&id, json!({ "stopReason": "end_turn" }));
            }
            // A chunk in the form of its own notice of a failure, and the reply going on after it.
            "warnfirst" => {
                self.say("\n⚠ Model produced invalid output.\n");
                self.say("four");
                self.end(&id);
            }
            // A reply that ends on a warning in the form of its own notice of a failure, answered with usage.
            "warnlast" => {
                self.say("Done.");
                self.say("\n⚠ Warning: the tests were skipped.\n");
                self.end(&id);
            }
            // A reply that ends on a warning in the form of its own notice of a failure, answered with `"usage": null`.
            "warnlastnull" => {
                self.say("Done.");
                self.say("\n⚠ Warning: the tests were skipped.\n");
                answer(&id, json!({ "stopReason": "end_turn", "usage": null }));
            }
            // Official server's CCPA quota-exhausted notice at turn start: one plain text chunk and `end_turn` with no usage.
            "quotanotice" => {
                let text = if rest.is_empty() {
                    "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours."
                } else {
                    rest
                };
                self.say(text);
                answer(&id, json!({ "stopReason": "end_turn" }));
            }
            // Official server's CCPA quota-exhausted notice followed by trailing whitespace-only message and thought chunks.
            "quotanoticews" => {
                self.say("Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.");
                self.say(" \n");
                self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "\n\t " } }));
                answer(&id, json!({ "stopReason": "end_turn" }));
            }
            // Official server's CCPA quota-exhausted notice mid-turn: earlier output + usage already accrued in the turn, the
            // prompt closed as the server closes a quota stop mid-turn, as a `refusal`.
            "quotanoticemid" => {
                self.say("Working on it.");
                self.say("Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days, 8 hours.");
                answer(&id, json!({ "stopReason": "refusal", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
            }
            // A normal answer that quotes the quota notice at its end, streamed in the server's pieces or as one chunk.
            "quotanoticequoted" | "quotanoticequotedwhole" => {
                self.say("When the quota runs out the agent shows:\n\n");
                if word == "quotanoticequoted" {
                    for piece in QUOTA_PIECES {
                        self.say(piece);
                    }
                } else {
                    self.say(&QUOTA_PIECES.concat());
                }
                answer(&id, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
            }
            // A normal answer that quotes the quota notice at its end, its usage streamed as an update and the prompt
            // closed with no usage of its own.
            "quotanoticequotedstreamed" => {
                self.say("When the quota runs out the agent shows:\n\n");
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                self.update(json!({ "sessionUpdate": "usage_update", "used": 500, "size": 10000 }));
                answer(&id, json!({ "stopReason": "end_turn" }));
            }
            // A quota stop mid-turn while a call of the agent's own is still running: the call never reports its end.
            "quotanoticeopen" => {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run migration", "kind": "execute", "status": "in_progress", "rawInput": { "command": "migrate" } }));
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                answer(&id, json!({ "stopReason": "refusal", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
            }
            // A chunk that may open the quota notice, then the agent cancels its prompt itself.
            "heldagentcancel" => {
                self.say("Working.");
                self.say("Usage Limit");
                answer(&id, json!({ "stopReason": "cancelled" }));
            }
            // The quota notice mid-turn as the server streams it: after a call of its own, in pieces, followed by the late
            // update of that call and a blank chunk, closed as a `refusal` with the turn's usage.
            "quotanoticesplit" => {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run check", "kind": "execute", "status": "in_progress", "rawInput": { "command": "check" } }));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "checked" } }] }));
                self.say("Working on it.");
                for piece in QUOTA_PIECES {
                    self.say(piece);
                }
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed" }));
                self.say("\n");
                answer(&id, json!({ "stopReason": "refusal", "usage": { "inputTokens": 50, "outputTokens": 12 } }));
            }
            // A refusal with no notice, whose recovery prompt is then answered with the streamed quota notice.
            "refusalthenquota" => {
                self.session().quota_on_recovery = true;
                self.say("partial");
                answer(&id, json!({ "stopReason": "refusal" }));
            }
            // A chunk in the form of the official quota notice followed by more reply text.
            "quotanoticefirst" => {
                self.say("Usage Limit Reached\n\nYou have reached your current quota for this period.");
                self.say("\nActually continuing.");
                self.end(&id);
            }
            // A prompt of a session it no longer holds, answered as `agy` answers one.
            "lost" => {
                let (code, message) = if official() { (-32002, "Resource not found") } else { (-32602, "Session not found") };
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": format!("{message}: {}", self.current) } }));
            }
            "meta" => {
                self.say(&format!("meta={}", self.held().meta));
                self.end(&id);
            }
            "cwd" => {
                self.say(&format!("cwd={}", self.held().cwd));
                self.end(&id);
            }
            // The whole reply of an account that may not use the agent.
            "suspended" => {
                self.say("This service has been disabled in this account for violation of Terms of Service.");
                self.end(&id);
            }
            "stream" => {
                self.update(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }));
                self.say("Hello");
                self.say(" world");
                self.update(
                    json!({ "sessionUpdate": "tool_call", "toolCallId": "t1", "title": "Run tests", "kind": "execute", "status": "in_progress", "rawInput": { "command": "npm test" } }),
                );
                self.update(
                    json!({ "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed", "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }] }),
                );
                self.update(json!({
                    "sessionUpdate": "tool_call", "toolCallId": "t2", "title": "Edit a.txt", "kind": "edit", "status": "completed",
                    "content": [{ "type": "diff", "path": "a.txt", "oldText": "one\n", "newText": "two\n" }],
                }));
                self.update(json!({
                    "sessionUpdate": "plan",
                    "entries": [{ "content": "first", "priority": "high", "status": "completed" }, { "content": "second", "priority": "low", "status": "in_progress" }],
                }));
                self.say("Done.");
                self.update(json!({ "sessionUpdate": "usage_update", "used": 100, "size": 1000 }));
                self.end(&id);
            }
            // Asks about a call of its own tool `rest` (`run_command` when the prompt names none); `delete_file` is a deletion.
            "permission" => {
                // What the client added behind the prompt is no tool's name.
                let name = rest.split_whitespace().next().filter(|word| word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')).unwrap_or("run_command");
                let kind = if name == "delete_file" { "delete" } else { "execute" };
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "p1", "name": name, "title": "Delete build", "kind": kind, "status": "pending", "rawInput": { "command": "rm -rf build" } }));
                let options = json!([
                    { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "always", "name": "Always allow", "kind": "allow_always" },
                    { "optionId": "no", "name": "Reject", "kind": "reject_once" },
                ]);
                self.request("session/request_permission", json!({ "toolCall": { "toolCallId": "p1" }, "options": options }), Asked::Permission, true);
                self.session().asked = Some(id);
            }
            // A report, then a last call of the agent's own, and the turn's end with no text after it.
            "report" => {
                self.say("The report.");
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "r1", "title": "Save notes", "kind": "edit", "status": "completed" }));
                self.end(&id);
            }
            "mute" => self.session().muted = Some(id),
            // A model at work for as long as it takes: the turn says it works, tells the test `hold <rest>` and answers once
            // the test lets it go on, while the agent goes on serving its other sessions.
            "hold" => {
                self.say("working");
                let (session, name) = (self.current.clone(), rest.lines().next().unwrap_or_default().trim().to_owned());
                std::thread::spawn(move || {
                    told(&format!("hold {name}"), true);
                    let done = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": " done" } });
                    send(json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": session, "update": done } }));
                    answer(&id, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 5, "cachedReadTokens": 2 } }));
                });
            }
            // A turn that ends with a call left running, which ends when a muted prompt is cancelled.
            "keep" => {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "k1", "title": "Watch", "kind": "execute", "status": "in_progress" }));
                self.say("kept");
                self.end(&id);
                self.session().kept = Some("k1".to_owned());
            }
            // An error answered to no request, as an agent answers a line it could not parse, and the turn going on.
            "nullerror" => {
                send(json!({ "jsonrpc": "2.0", "id": null, "error": { "code": -32700, "message": "Parse error" } }));
                self.say("fine");
                self.end(&id);
            }
            // The process's last words on both its outputs, with no end of line after them, and its exit.
            "lastword" => {
                eprint!("the last stderr words");
                std::io::stderr().flush().unwrap();
                print!("{}", json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "out of words" } }));
                std::io::stdout().flush().unwrap();
                std::process::exit(1);
            }
            // A stderr line far longer than any the client tells whole.
            "noisy" => {
                eprintln!("{}", "x".repeat(100_000));
                self.say("noisy");
                self.end(&id);
            }
            // A report of its context made after the prompt's answer.
            "latereport" => {
                self.say("done");
                self.end(&id);
                self.update(json!({ "sessionUpdate": "usage_update", "used": 300, "size": 2000 }));
            }
            // The agent puts itself on the model `<model>` (at `<level>`), and tells its config options.
            "switch" => {
                let (model, level) = rest.split_once(' ').map_or((rest, None), |(model, level)| (model, Some(level)));
                self.session().model = level.map_or_else(|| model.to_owned(), |level| format!("{model}-{level}"));
                let mut options = vec![json!({ "id": "model", "category": "model", "type": "select", "currentValue": model, "options": [{ "value": model }] })];
                if let Some(level) = level {
                    options.push(
                        json!({ "id": "thought_level", "category": "thought_level", "type": "select", "currentValue": level, "options": [{ "value": level }] }),
                    );
                }
                self.update(json!({ "sessionUpdate": "config_option_update", "configOptions": options }));
                self.say("switched");
                self.end(&id);
            }
            "hang" => {
                self.say("working");
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "h1", "title": "Long build", "kind": "execute", "status": "in_progress" }));
                self.session().hanging = Some(id);
            }
            "background" => {
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "b1", "title": "Dev build", "kind": "execute", "status": "in_progress" }));
                self.say("started");
                self.end(&id);
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "b1", "status": "completed" }));
                self.say("woke");
                self.update(json!({ "sessionUpdate": "usage_update", "used": 120, "size": 1000 }));
            }
            // The process ends in the middle of a turn, a call open.
            "die" => {
                self.say("going");
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "d1", "title": "Half done", "kind": "execute", "status": "in_progress" }));
                std::process::exit(1);
            }
            // A line that is no message, among the ones that are.
            "garbage" => {
                println!("warning: this line is not JSON");
                self.say("fine");
                self.end(&id);
            }
            // Ends its turn, then asks for a permission on its own and goes on once it is answered.
            "selfask" => {
                self.say("asked");
                self.end(&id);
                self.unprompted = Some(self.current.clone());
                self.update(json!({ "sessionUpdate": "tool_call", "toolCallId": "s1", "title": "Clean up", "kind": "execute", "status": "pending" }));
                let params = json!({ "toolCall": { "toolCallId": "s1" }, "options": [{ "optionId": "once", "name": "Allow", "kind": "allow_once" }] });
                self.request("session/request_permission", params, Asked::Permission, true);
            }
            // What the session was handed: its MCP servers, the tools the first one lists, and a call of one.
            "servers" => {
                self.say(&format!("servers={}", self.held().servers));
                self.end(&id);
            }
            // The agent definition the CLI finds in the folder it was started in.
            "definition" => {
                let text = std::fs::read_to_string(".agents/agents/mixdog/agent.md").unwrap_or_default();
                self.say(&format!("definition={text}"));
                self.end(&id);
            }
            "tools" => {
                let listed = mcp(&self.held().servers[0], &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }));
                let names: Vec<&str> = listed["result"]["tools"].as_array().into_iter().flatten().filter_map(|tool| tool["name"].as_str()).collect();
                self.say(&format!("tools={}", names.join(",")));
                self.end(&id);
            }
            "tool" => {
                let (name, arguments) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let (said, _) = self.call_tool("m1", name, first_json(arguments));
                self.say(&said);
                self.end(&id);
            }
            // A plan, then what `tool` does once the test lets it go on (`planned`), with nothing sent between: the
            // agent's work from its plan to its call.
            "plantool" => {
                self.update(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Read the file", "priority": "high", "status": "in_progress" }] }));
                told("planned", true);
                let (name, arguments) = rest.split_once(' ').unwrap_or((rest, "{}"));
                let (said, _) = self.call_tool("m1", name, first_json(arguments));
                self.say(&said);
                self.end(&id);
            }
            // Calls of the server's tools made one after another in one turn, `<name> <json>` each, separated by ` ;; `:
            // `$TASK` in a call's arguments is the task the answer before it named. Says what `tool` says of each, one
            // per line.
            "calls" => {
                let (mut said, mut task) = (Vec::new(), String::new());
                for (n, call) in rest.split(" ;; ").enumerate() {
                    let call = call.replace("$TASK", &task);
                    let (name, arguments) = call.split_once(' ').unwrap_or((call.as_str(), "{}"));
                    let (line, texts) = self.call_tool(&format!("m{}", n + 1), name, first_json(arguments));
                    if let Some(named) = texts.lines().find_map(|line| Some(line.strip_prefix("task ")?.split_once(':')?.0)) {
                        task = named.to_owned();
                    }
                    said.push(line);
                }
                self.say(&said.join("\n"));
                self.end(&id);
            }
            "read" => {
                self.request("fs/read_text_file", json!({ "path": rest }), Asked::Read, true);
                self.session().asked = Some(id);
            }
            // A question about a call that names the session `<id>`.
            "askas" => {
                self.request(
                    "session/request_permission",
                    json!({ "sessionId": rest, "toolCall": { "toolCallId": "p1" }, "options": once_or_no }),
                    Asked::Permission,
                    false,
                );
                self.session().asked = Some(id);
            }
            // A read that names the session `<id>`, or none for `-`.
            "readas" => {
                let (named, path) = rest.split_once(' ').unwrap_or((rest, ""));
                let params = if named == "-" { json!({ "path": path }) } else { json!({ "sessionId": named, "path": path }) };
                self.request("fs/read_text_file", params, Asked::Read, false);
                self.session().asked = Some(id);
            }
            _ => {
                if text.contains("ALWAYS_OVERFLOW") {
                    send(json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": { "code": -32603, "message": "Prompt is too long: maximum context length exceeded" }
                    }));
                    return;
                }
                let fs = &self.client["fs"];
                let session = self.held();
                self.say(&format!(
                    "session={} resumed={} loaded={} append={} model={} read={} write={} terminal={} lead={} images={images}",
                    session.id,
                    session.resumed,
                    session.loaded,
                    session.append,
                    session.model,
                    fs["readTextFile"],
                    fs["writeTextFile"],
                    self.client["terminal"],
                    lead.join("|")
                ));
                self.end(&id);
            }
        }
    }

    /// The client's answer to a request of the agent's.
    fn answered(&mut self, id: u64, message: &Value) {
        let Some((session, what)) = self.requests.remove(&id) else { return };
        if let Some(unprompted) = self.unprompted.take() {
            self.current = unprompted;
            self.say("leftover");
            self.update(json!({ "sessionUpdate": "usage_update", "used": 130, "size": 1000 }));
            // A request behind what it said: the client's answer to it tells that the client has read all of the above.
            self.request("fs/read_text_file", json!({ "path": "" }), Asked::AfterLeftover, true);
            return;
        }
        if what == Asked::AfterLeftover {
            log("leftover read");
            return;
        }
        self.current = session;
        if matches!(what, Asked::Permission | Asked::ApprovedThenCompact { .. } | Asked::PendingPermComplete { .. } | Asked::SubagentChildPerm) {
            let outcome = &message["result"]["outcome"];
            let answered = format!("permission answered {} {}", self.current, outcome["outcome"].as_str().unwrap_or_default());
            log(&answered);
            told(&answered, false);
        }
        let Some(prompt) = self.session().asked.take() else { return };
        match what {
            Asked::Permission => {
                let outcome = &message["result"]["outcome"];
                let selected = outcome["outcome"] == "selected";
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": if selected { "completed" } else { "failed" } }));
                self.say(&if selected { format!("option:{}", outcome["optionId"].as_str().unwrap_or_default()) } else { "cancelled".to_owned() });
            }
            Asked::PendingPermComplete { confirm } => {
                let outcome = &message["result"]["outcome"];
                if outcome["outcome"] == "selected" {
                    if let Some((used, size)) = confirm {
                        self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    log("pending-perm-p1-completed");
                    self.update(json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": "completed",
                        "content": [{ "type": "content", "content": { "type": "text", "text": "P1_APPROVED_RESULT" } }],
                    }));
                    self.session().muted = Some(prompt);
                    return;
                }
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": "failed" }));
                answer(&prompt, json!({ "stopReason": "cancelled" }));
                return;
            }
            Asked::SubagentChildPerm => {
                let outcome = &message["result"]["outcome"];
                if outcome["outcome"] == "selected" {
                    self.update(json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "child1", "status": "completed",
                        "content": [{ "type": "content", "content": { "type": "text", "text": "CHILD1_REAL_RESULT" } }],
                    }));
                    let resp = mcp_try(
                        &self.held().servers[0],
                        &json!({ "jsonrpc": "2.0", "id": 18, "method": "tools/call", "params": { "name": "read", "arguments": {} } }),
                    );
                    let refused = match &resp {
                        Err(_) => true,
                        Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                    };
                    if refused {
                        log("subagent-read-refused");
                    } else {
                        log("subagent-read-ok");
                    }
                    std::thread::sleep(std::time::Duration::from_millis(40));
                    log("parent-a1-completed");
                    self.update(json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                        "content": [{ "type": "content", "content": { "type": "text", "text": "PARENT_A1_REAL_RESULT" } }],
                    }));
                    self.session().muted = Some(prompt);
                    return;
                }
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "child1", "status": "failed" }));
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "failed" }));
                answer(&prompt, json!({ "stopReason": "cancelled" }));
                return;
            }
            Asked::MidCompactRound1 { used, size, tool1, tool2 } => {
                let (said1, _) = self.call_tool("m1", &tool1, json!({}));
                self.say(&format!("round1={said1}"));
                // The native call follows the first MCP result, before the asynchronous plan can hold the quiet point.
                self.emit_segment_calls();
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(mcp_call("tool_call", "m2", &tool2, "in_progress", &json!({})));
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::MidCompactCall { tool: tool2 }, true);
                self.session().asked = Some(prompt);
                return;
            }
            Asked::MidCompactCall { tool } => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": tool, "arguments": {} } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("round2-refused");
                    log(&format!("round2-refusal={resp:?}"));
                    // As the official server answers a cancel: in the agent's own voice, before the prompt closes.
                    self.say("The request was cancelled by the client.");
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                    return;
                }
                log("self-compact");
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "m2", "status": "completed" }));
                self.say("self-compacted");
            }
            Asked::SelfCompactRound2 { low_used, size, fast: true } => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 31, "method": "tools/call", "params": { "name": "read", "arguments": { "step": "round2" } } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused { "round2-refused" } else { "round2-ok" });
                self.update(json!({ "sessionUpdate": "usage_update", "used": low_used, "size": size }));
                // The client's answer tells that it has read the low usage before round 3 is called.
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::SelfCompactFastRound3, true);
                self.session().asked = Some(prompt);
                return;
            }
            Asked::SelfCompactRound2 { low_used, size, fast: false } => {
                let server = self.held().servers[0].clone();
                let ready = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ready listener");
                let port = ready.local_addr().expect("ready addr").port();
                let handle = std::thread::spawn(move || {
                    mcp_try(
                        &server,
                        &json!({ "jsonrpc": "2.0", "id": 31, "method": "tools/call", "params": { "name": "slow", "arguments": { "readyPort": port, "step": "round2" } } }),
                    )
                });
                let _ = ready.accept().expect("round2 tool started");
                self.update(json!({ "sessionUpdate": "usage_update", "used": low_used, "size": size }));
                let resp = handle.join().unwrap();
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused { "round2-refused" } else { "round2-ok" });
                let (said3, _) = self.call_tool("m3", "read", json!({ "step": "round3" }));
                log(&format!("round3-ok={said3}"));
                let session = self.held().id.clone();
                self.say(&format!("session={session} self-compacted-inflight"));
            }
            Asked::SelfCompactFastRound3 => {
                let resp3 = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 32, "method": "tools/call", "params": { "name": "read", "arguments": { "step": "round3" } } }),
                );
                let refused3 = match &resp3 {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused3 { "round3-refused" } else { "round3-ok" });
                let session = self.held().id.clone();
                self.say(&format!("session={session} self-compacted-fast"));
            }
            Asked::KeptRound { kept, round, rounds, base_used, step_used, size, repeat_bytes, early } => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({
                        "jsonrpc": "2.0",
                        "id": 40 + round as u64,
                        "method": "tools/call",
                        "params": { "name": "slow", "arguments": { "repeatBytes": repeat_bytes, "index": round } },
                    }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log(&format!("keptrounds-round{round}-refused"));
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                    return;
                }
                let next_round = round + 1;
                if early {
                    let used = base_used + (next_round as u64) * step_used;
                    self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                } else {
                    let used = base_used + (round as u64) * step_used;
                    self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                }
                if next_round < rounds {
                    if !early {
                        self.update(json!({
                            "sessionUpdate": "agent_thought_chunk",
                            "content": { "type": "text", "text": format!("round {next_round}") },
                        }));
                    }
                    self.request(
                        "fs/read_text_file",
                        json!({ "path": "" }),
                        Asked::KeptRound { kept, round: next_round, rounds, base_used, step_used, size, repeat_bytes, early },
                        true,
                    );
                } else {
                    log("keptrounds-bg-completed");
                    self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": kept, "status": "completed" }));
                    self.request("fs/read_text_file", json!({ "path": "" }), Asked::KeptRoundFinal, true);
                }
                self.session().asked = Some(prompt);
                return;
            }
            Asked::KeptRoundFinal => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 49, "method": "tools/call", "params": { "name": "read", "arguments": { "step": "after-kept" } } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("keptrounds-after-refused");
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                    return;
                }
                log("keptrounds-after-ok");
                self.say("keptrounds-done");
            }
            Asked::OpenOwnUndercountCalls { used, size, bytes1, bytes2 } => {
                for (idx, bytes, tag) in [(1usize, bytes1, "openown-m1"), (2usize, bytes2, "openown-m2")] {
                    let resp = mcp_try(
                        &self.held().servers[0],
                        &json!({
                            "jsonrpc": "2.0",
                            "id": 50 + idx as u64,
                            "method": "tools/call",
                            "params": { "name": "slow", "arguments": { "repeatBytes": bytes, "index": idx } },
                        }),
                    );
                    let refused = match &resp {
                        Err(_) => true,
                        Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                    };
                    if refused {
                        log(&format!("{tag}-refused"));
                        answer(&prompt, json!({ "stopReason": "cancelled" }));
                        return;
                    }
                    log(&format!("{tag}-ok"));
                }
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used + 1_000, "size": size }));
                log("openown-a1-completed");
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "a1", "status": "completed",
                    "content": [{ "type": "content", "content": { "type": "text", "text": "A1_DONE" } }],
                }));
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::OpenOwnUndercountAfterClose, true);
                self.session().asked = Some(prompt);
                return;
            }
            Asked::OpenOwnUndercountAfterClose => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 59, "method": "tools/call", "params": { "name": "read", "arguments": { "step": "after-a1" } } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("openown-after-refused");
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                    return;
                }
                log("openown-after-ok");
                self.say("openown-no-compact");
            }
            Asked::CancelErrorRound1 { used, size } => {
                let _ = self.call_tool("e0", "read", json!({}));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.update(mcp_call("tool_call", "e1", "read", "in_progress", &json!({})));
                self.request("fs/read_text_file", json!({ "path": "" }), Asked::CancelErrorCall, true);
                self.session().asked = Some(prompt);
                return;
            }
            Asked::CancelErrorCall => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 19, "method": "tools/call", "params": { "name": "read", "arguments": {} } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                log(if refused { "cancel-error-refused" } else { "cancel-error-ok" });
                send(json!({ "jsonrpc": "2.0", "id": prompt, "error": { "code": -32603, "message": "Internal error" } }));
                return;
            }
            Asked::RecompactRound1 { used, size } => {
                let _ = self.call_tool("r1", "read", json!({}));
                self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                self.recompact_call(prompt);
                return;
            }
            Asked::RecompactCall => {
                let resp = mcp_try(
                    &self.held().servers[0],
                    &json!({ "jsonrpc": "2.0", "id": 19, "method": "tools/call", "params": { "name": "shell", "arguments": {} } }),
                );
                let refused = match &resp {
                    Err(_) => true,
                    Ok(resp) => resp.get("error").is_some() || resp["result"]["isError"] == true,
                };
                if refused {
                    log("recompact-refused");
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                    return;
                }
                log("recompact-continued");
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "r2", "status": "completed" }));
                let session = self.held().id.clone();
                self.say(&format!("session={session} continued-after-guard"));
            }
            Asked::ImageGen { mode } => {
                let outcome = &message["result"]["outcome"];
                let selected = outcome["outcome"] == "selected" && outcome["optionId"] == "allow";
                log(&format!("image-perm={}", if selected { "allowed" } else { "denied" }));
                if !selected {
                    self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "img1", "status": "failed" }));
                    self.say("Permission denied for tool call.");
                    answer(&prompt, json!({ "stopReason": "end_turn", "usage": { "inputTokens": 40, "outputTokens": 10 } }));
                    return;
                }
                self.update(json!({
                    "sessionUpdate": "tool_call_update", "toolCallId": "img1", "title": "Running generate_image", "kind": "other", "status": "in_progress",
                }));
                match mode {
                    ImageGenMode::InlineOk => {
                        let out_path = home_file(&format!("brain/{}/result.jpg", self.current));
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&out_path, b"fake-jpeg-on-disk");
                        self.update(json!({
                            "sessionUpdate": "tool_call_update", "toolCallId": "img1", "status": "completed",
                            "rawOutput": {
                                "imageName": "fake_result",
                                "imagePath": out_path.to_string_lossy(),
                                "prompt": "refined sunset over mountains",
                                "aspectRatio": "16:9",
                            },
                            "content": [{
                                "type": "content",
                                "content": {
                                    "type": "image",
                                    "data": "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAAgGBgcGBQgHBwcJCQgKDBQNDAsLDBkSEw8UHRofHh0aHBwgJC4nICIsIxwcKDcpLDAxNDQ0Hyc5PTgyPC4zNDL/wAALCAABAAEBAREA/8QAFAABAAAAAAAAAAAAAAAAAAAACf/EABQQAQAAAAAAAAAAAAAAAAAAAAD/2gAIAQEAAD8AVN//2Q==",
                                    "mimeType": "image/jpeg",
                                    "uri": format!("file://{}", out_path.to_string_lossy().replace('\\', "/")),
                                }
                            }],
                        }));
                        self.say("Generated your image.");
                    }
                    ImageGenMode::ToolFail => {
                        let partial = home_file(&format!("brain/{}/partial.jpg", self.current));
                        if let Some(parent) = partial.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&partial, b"partial-failed-bytes");
                        self.update(json!({
                            "sessionUpdate": "tool_call_update", "toolCallId": "img1", "status": "failed",
                            "rawOutput": "Could not read input image.",
                        }));
                        self.say("Could not read input image.");
                    }
                    ImageGenMode::FileOnly => {
                        // Outside the session's own brain folder: only its reported path tells where it is.
                        let out_path = std::path::Path::new(&std::env::var("GEMINI_HOME").unwrap_or_default()).join("brain/fake-file-only/saved.png");
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&out_path, b"\x89PNG\r\n\x1a\nfile-only-bytes");
                        self.update(json!({
                            "sessionUpdate": "tool_call_update", "toolCallId": "img1", "status": "completed",
                            "rawOutput": {
                                "imageName": "saved",
                                "imagePath": out_path.to_string_lossy(),
                                "prompt": "file only prompt",
                            },
                            "content": [],
                        }));
                        self.say("Saved image to disk.");
                    }
                    ImageGenMode::CancelAfterWrite => {
                        let out_path = home_file(&format!("brain/{}/in-flight.jpg", self.current));
                        if let Some(parent) = out_path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        let _ = std::fs::write(&out_path, b"in-flight-cancelled-bytes");
                        log("image-cancel-wrote");
                        self.session().hanging = Some(prompt);
                        return;
                    }
                    ImageGenMode::BadPath | ImageGenMode::OtherTool => {}
                }
                answer(
                    &prompt,
                    json!({ "stopReason": "end_turn", "usage": { "inputTokens": 120, "outputTokens": 25, "thoughtTokens": 10, "cachedReadTokens": 40 } }),
                );
                return;
            }
            Asked::ApprovedThenCompact { used, size } => {
                let outcome = &message["result"]["outcome"];
                if outcome["outcome"] == "selected" {
                    self.update(json!({ "sessionUpdate": "usage_update", "used": used, "size": size }));
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    log("approved-perm-p1-completed");
                    self.update(json!({
                        "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": "completed",
                        "content": [{ "type": "content", "content": { "type": "text", "text": "APPROVED_CMD_OUTPUT" } }],
                    }));
                    self.session().muted = Some(prompt);
                    return;
                }
                self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "p1", "status": "failed" }));
                self.say("cancelled");
            }
            _ => match message.get("error") {
                Some(error) => self.say(&format!("error:{}", error["message"].as_str().unwrap_or_default())),
                None => self.say(&format!("read:{}", message["result"]["content"].as_str().unwrap_or_default())),
            },
        }
        self.end(&prompt);
    }

    fn handle(&mut self, message: &Value) {
        let id = message.get("id").cloned().unwrap_or(Value::Null);
        let params = &message["params"];
        let Some(method) = message.get("method").and_then(Value::as_str) else {
            if let Some(id) = id.as_u64() {
                self.answered(id, message);
            }
            return;
        };
        log(method);
        if let Some(session) = params.get("sessionId").and_then(Value::as_str) {
            self.current = session.to_owned();
            if official() {
                log(&format!("{method} {session}"));
            }
        }
        match method {
            // `FAKE_AGENT_SILENT_INIT`: an agent that reads its input and never answers `initialize`.
            "initialize" if setting("FAKE_AGENT_SILENT_INIT").is_some() => {}
            "initialize" => {
                wait_for("FAKE_AGENT_INIT_UNTIL");
                self.client = params["clientCapabilities"].clone();
                let initialized = json!({
                    "protocolVersion": 1,
                    "agentCapabilities": {
                        "loadSession": true,
                        // `FAKE_AGENT_STDIO_MCP`: an agent that starts its MCP servers as programs only.
                        "mcpCapabilities": { "http": setting("FAKE_AGENT_STDIO_MCP").is_none() },
                        // `FAKE_AGENT_EMBEDDED`: an agent that takes a file's text as an embedded resource.
                        "promptCapabilities": { "image": setting("FAKE_AGENT_NO_IMAGES").is_none(), "embeddedContext": setting("FAKE_AGENT_EMBEDDED").is_some() },
                        // `FAKE_AGENT_CLOSE_NULL`: an agent that states the close it does not offer as `null`.
                        "sessionCapabilities": if setting("FAKE_AGENT_CLOSE_NULL").is_some() {
                            json!({ "resume": {}, "close": null })
                        } else if official() {
                            json!({ "resume": {} })
                        } else {
                            json!({ "resume": {}, "close": {} })
                        },
                        // `FAKE_AGENT_NO_LOGOUT`: an agent that cannot be signed out through the protocol.
                        "auth": if setting("FAKE_AGENT_NO_LOGOUT").is_some() { json!({}) } else { json!({ "logout": {} }) },
                        // `FAKE_AGENT_NO_APPEND`: an agent whose system prompt takes nothing from its client.
                        "_meta": { "antigravity": { "systemPrompt": { "append": setting("FAKE_AGENT_NO_APPEND").is_none() } } },
                    },
                    "agentInfo": { "name": "fake", "version": version() },
                    "authMethods": if official() {
                        json!([{ "id": "oauth-personal", "name": "Sign in with Google" }, { "id": "gemini-api-key", "name": "Use a Gemini API key" }])
                    } else {
                        json!([])
                    },
                });
                // `FAKE_AGENT_HOLD_INIT=1`: `initialize` is answered once the test lets it go on, while the agent reads on.
                if holds("INIT", 1) {
                    std::thread::spawn(move || {
                        told("held initialize", true);
                        answer(&id, initialized);
                    });
                } else {
                    answer(&id, initialized);
                }
            }
            // The official server's sign-in: it names the page on its stderr and answers once the user signed in there
            // (`FAKE_AGENT_AUTH_HANGS`: never; `FAKE_AGENT_AUTH_FAILS`: with that error), its sign-in kept in its home.
            "authenticate" if official() => {
                log(&format!(
                    "authenticate {} GEMINI_HOME={}",
                    params["methodId"].as_str().unwrap_or_default(),
                    std::env::var("GEMINI_HOME").unwrap_or_default()
                ));
                // `FAKE_AGENT_AUTH_PAGE`: the page it names in place of its own.
                match setting("FAKE_AGENT_AUTH_PAGE") {
                    Some(page) => eprintln!("Open the following link to authenticate the ACP server: {page}"),
                    None => eprintln!("{SIGN_IN_LINE}"),
                }
                if setting("FAKE_AGENT_AUTH_HANGS").is_some() {
                    return;
                }
                // `FAKE_AGENT_AUTH_UNTIL`: the user signs in on the page once that file is there.
                if let Some(file) = setting("FAKE_AGENT_AUTH_UNTIL") {
                    while !std::path::Path::new(&file).exists() {
                        std::thread::sleep(std::time::Duration::from_millis(20));
                    }
                }
                if let Some(why) = setting("FAKE_AGENT_AUTH_FAILS") {
                    send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": why } }));
                    return;
                }
                std::fs::create_dir_all(home_file("settings.json").parent().unwrap()).unwrap();
                std::fs::write(home_file("settings.json"), r#"{"auth":{"type":"oauth-personal"}}"#).unwrap();
                // `FAKE_AGENT_AUTH_NO_TOKEN`: a sign-in that leaves its settings and no credential.
                if setting("FAKE_AGENT_AUTH_NO_TOKEN").is_none() {
                    std::fs::write(home_file("acp_token.json"), setting("FAKE_AGENT_ACCOUNT").unwrap_or_else(|| "token".into())).unwrap();
                }
                answer(&id, json!({ "_meta": { "antigravity": { "tier": { "name": "Google AI Ultra" } } } }));
            }
            // With no credential in its home the official server asks for a sign-in in the browser where its settings name
            // the way to sign in, and refuses the session where they name none.
            // A credential `expired` is one the server no longer takes.
            "session/new" if official() && !std::fs::read_to_string(home_file("acp_token.json")).is_ok_and(|token| token != "expired") => {
                wait_for("FAKE_AGENT_NEW_UNTIL");
                if home_file("settings.json").exists() {
                    log("browser sign-in");
                    eprintln!("{SIGN_IN_LINE}");
                } else {
                    send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }));
                }
            }
            "session/new" if signed_out() => {
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }));
            }
            // A CLI that hangs: the request is never answered.
            "session/new" if setting("FAKE_AGENT_SILENT_NEW").is_some() => {}
            // `FAKE_AGENT_FAIL_NEW`: fails `session/new` with an RPC error.
            "session/new" if setting("FAKE_AGENT_FAIL_NEW").is_some() => {
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": "session/new failed" } }));
            }
            // `FAKE_AGENT_SILENT_CLOSE`: a close of a session that took a prompt is never answered.
            "session/close" if setting("FAKE_AGENT_SILENT_CLOSE").is_some() && self.session().prompted => {}
            // `FAKE_AGENT_HOLDS_CLOSE` (a prompt appendix): a close of a session opened with that appendix is never answered.
            "session/close" if setting("FAKE_AGENT_HOLDS_CLOSE").is_some_and(|append| append == self.session().append) => {
                log("held session/close");
            }
            "session/close" => {
                told(&format!("session/close {}", self.current), false);
                answer(&id, json!({}));
            }
            // The protocol's sign-out: the CLI forgets its own sign-in (`FAKE_AGENT_SIGNED_OUT_FILE` says it did).
            "logout" => {
                wait_for("FAKE_AGENT_LOGOUT_UNTIL");
                if let Some(file) = setting("FAKE_AGENT_SIGNED_OUT_FILE") {
                    std::fs::write(file, "signed out").unwrap();
                }
                // The official server forgets the credential of its home.
                if official() {
                    let _ = std::fs::remove_file(home_file("acp_token.json"));
                }
                answer(&id, json!({}));
            }
            "session/new" => {
                wait_for("FAKE_AGENT_NEW_UNTIL");
                self.numbered += 1;
                self.current = if setting("FAKE_AGENT_UNIQUE_SESSION_ID").is_some() {
                    format!("sess-{}-{}", std::process::id(), self.numbered)
                } else {
                    format!("sess-{}", self.numbered)
                };
                self.session().model = "m1".to_owned();
                self.opened(params);
                // `FAKE_AGENT_EARLY_UPDATE`: the new session's first report, sent ahead of the answer that names it.
                if setting("FAKE_AGENT_EARLY_UPDATE").is_some() {
                    self.update(json!({ "sessionUpdate": "usage_update", "used": 7, "size": 700 }));
                }
                let opened = json!({
                    "sessionId": self.current,
                    // `FAKE_AGENT_MODELS`: the models listed (a JSON array of `{modelId, name}`) in place of the two,
                    // or of the official server's one Gemini model.
                    // `FAKE_AGENT_PLAN`: the plan the signed-in account is on.
                    "_meta": { "antigravity": { "tier": setting("FAKE_AGENT_PLAN").map_or(Value::Null, |name| json!({ "name": name, "id": "a-tier" })) } },
                    "models": { "currentModelId": "m1", "availableModels": setting("FAKE_AGENT_MODELS").and_then(|listed| serde_json::from_str::<Value>(&listed).ok()).unwrap_or_else(|| if official() { json!([{ "modelId": "gemini-a", "name": "Gemini A" }]) } else { json!([{ "modelId": "m1", "name": "Model One" }, { "modelId": "m2", "name": "Model Two" }]) }) },
                });
                // `FAKE_AGENT_HOLD_NEW` (a number): the session the process opens that many-th is answered once the test
                // lets it go on, while the agent reads on and serves its other sessions.
                if holds("NEW", self.numbered) {
                    log(&format!("held session/new {id}"));
                    std::thread::spawn(move || {
                        told(&format!("held session/new {id}"), true);
                        answer(&id, opened);
                        told(&format!("answered session/new {id}"), false);
                    });
                } else {
                    answer(&id, opened);
                    // The official server lists its own commands once the session is open, `usage` among them
                    // (`FAKE_AGENT_NO_USAGE_COMMAND`: a build that has none).
                    if official() {
                        let mut commands = vec![json!({ "name": "plan", "description": "Plan before executing a task." })];
                        if setting("FAKE_AGENT_NO_USAGE_COMMAND").is_none() {
                            commands.push(json!({ "name": "usage", "description": "Show model token usage and quota limits." }));
                        }
                        self.update(json!({ "sessionUpdate": "available_commands_update", "availableCommands": commands }));
                    }
                }
            }
            // A request it is told its client gave up, by the request's id: this agent answers it all the same.
            "$/cancel_request" => {
                log(&format!("$/cancel_request {}", params["requestId"]));
                told(&format!("$/cancel_request {}", params["requestId"]), false);
            }
            // `FAKE_AGENT_FORGETS`: a server that kept nothing of the sessions an earlier process of it held, and never gives
            // a new session the id of one it was asked for.
            "session/resume" if official() && setting("FAKE_AGENT_FORGETS").is_some() && !self.sessions.contains_key(&self.current) => {
                let asked = self.current.strip_prefix("sess-").and_then(|number| number.parse().ok()).unwrap_or(0);
                self.numbered = self.numbered.max(asked);
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32002, "message": format!("Resource not found: {}", self.current) } }));
            }
            // `FAKE_AGENT_RESUME_AUTH`: a resume refused for a sign-in that no longer holds, while a new session opens.
            "session/resume" if setting("FAKE_AGENT_RESUME_AUTH").is_some() => {
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32000, "message": "Authentication required" } }));
            }
            // `FAKE_AGENT_LOAD_FAILS`: a load that replays a part of the session, then fails.
            "session/load" if setting("FAKE_AGENT_LOAD_FAILS").is_some() => {
                self.say("replayed");
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32002, "message": format!("Resource not found: {}", self.current) } }));
            }
            "session/resume" | "session/load" => {
                wait_for("FAKE_AGENT_RESUME_UNTIL");
                self.opened(params);
                let session = self.session();
                session.resumed = method == "session/resume";
                session.loaded = method == "session/load";
                self.reopens += 1;
                // `FAKE_AGENT_HOLD_REOPEN` (a number): the process's reopen that many-th is answered once the test lets it
                // go on, while the agent reads on.
                if holds("REOPEN", self.reopens) {
                    let held = format!("held {method} {} {id}", self.current);
                    std::thread::spawn(move || {
                        told(&held, true);
                        answer(&id, json!({}));
                        told(&held.replacen("held", "answered", 1), false);
                    });
                } else {
                    answer(&id, json!({}));
                }
            }
            // A model request that is never answered.
            "session/set_model" if setting("FAKE_AGENT_SILENT_MODEL").is_some() => {}
            // A model it does not have, refused as `agy` refuses one.
            "session/set_model" if params["modelId"] == "refused" => {
                send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32602, "message": "Unknown model ID: refused" } }));
            }
            "session/set_model" => {
                self.session().model = params["modelId"].as_str().unwrap_or_default().to_owned();
                answer(&id, json!({}));
            }
            "session/prompt" => self.prompt(id, &params["prompt"]),
            // `FAKE_AGENT_DEAF`: an agent that never closes a cancelled prompt.
            "session/cancel" if setting("FAKE_AGENT_DEAF").is_some() => {}
            // Only the session it names is cancelled.
            "session/cancel" if setting("FAKE_AGENT_SILENT_CANCEL").is_some() => {}
            "session/cancel" => {
                if let Some(prompt) = self.session().hanging.take() {
                    self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": "h1", "status": "failed" }));
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                }
                if let Some(prompt) = self.session().muted.take() {
                    // The call an earlier turn left running ends before the cancelled prompt is closed.
                    if let Some(kept) = self.session().kept.take() {
                        self.update(json!({ "sessionUpdate": "tool_call_update", "toolCallId": kept, "status": "completed" }));
                    }
                    answer(&prompt, json!({ "stopReason": "cancelled" }));
                }
            }
            _ if !id.is_null() => send(json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "method not found" } })),
            _ => {}
        }
    }
}

/// The version an `update` left, else the one the fake was set to.
fn version() -> String {
    let updated = setting("FAKE_AGENT_VERSION_FILE").and_then(|file| std::fs::read_to_string(file).ok());
    let shipped = if official() { "1.5.2" } else { "1.5.1" };
    updated.or_else(|| setting("FAKE_AGENT_VERSION")).unwrap_or_else(|| shipped.to_owned()).trim().to_owned()
}

/// `update`: moves to `FAKE_AGENT_UPDATE_TO`, fails as `FAKE_AGENT_UPDATE_FAILS` says, or never ends.
fn update() {
    log("update");
    if setting("FAKE_AGENT_UPDATE_HANGS").is_some() {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    if let Some(why) = setting("FAKE_AGENT_UPDATE_FAILS") {
        eprintln!("{why}");
        std::process::exit(3);
    }
    if let (Some(to), Some(file)) = (setting("FAKE_AGENT_UPDATE_TO"), setting("FAKE_AGENT_VERSION_FILE")) {
        std::fs::write(file, to).unwrap();
    }
}

/// `install-into <file>`: the installer, which puts this program at `<file>`.
fn install(file: &str) {
    log("install");
    // An installer that never ends.
    if setting("FAKE_AGENT_INSTALL_HANGS").is_some() {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
    if let Some(why) = setting("FAKE_AGENT_INSTALL_FAILS") {
        eprintln!("{why}");
        std::process::exit(1);
    }
    let file = std::path::Path::new(file);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::copy(std::env::current_exe().unwrap(), file).unwrap();
}

/// `acp --login`: prints the page to open, reads the code it shows and signs in with the right one.
fn login() {
    log("login");
    println!("Open the following link to sign in:");
    println!("\u{1b}[1mhttps://accounts.example/o/oauth2/auth?state=fake\u{1b}[0m");
    print!("Enter the authorization code: ");
    std::io::stdout().flush().unwrap();
    let mut code = String::new();
    std::io::stdin().lock().read_line(&mut code).unwrap();
    if code.trim() != "good-code" {
        eprintln!("The code was not accepted.");
        std::process::exit(1);
    }
    if let Some(file) = setting("FAKE_AGENT_SIGNED_IN_FILE") {
        std::fs::write(file, "signed in").unwrap();
    }
    if let Some(file) = setting("FAKE_AGENT_SIGNED_OUT_FILE") {
        let _ = std::fs::remove_file(file);
    }
}

/// How much of one line the agent reads before `FAKE_AGENT_HOLD_LONG` holds it: more than any line of its client's but a
/// prompt or a file that long.
const LONG_LINE: usize = 64 * 1024;

/// The next line of the agent's input, `None` at its end. Where `holds`, the first line longer than [`LONG_LINE`] is held
/// once that much of it is read, the rest left in the input, until the test lets the agent read on.
fn next_line(input: &mut impl BufRead, holds: &mut bool) -> Option<Vec<u8>> {
    let mut line = Vec::new();
    loop {
        let read = input.fill_buf().ok()?;
        if read.is_empty() {
            return (!line.is_empty()).then_some(line);
        }
        let (taken, ends) = match read.iter().position(|&byte| byte == b'\n') {
            Some(end) => (end + 1, true),
            None => (read.len(), false),
        };
        line.extend_from_slice(&read[..taken]);
        input.consume(taken);
        if ends {
            return Some(line);
        }
        if *holds && line.len() > LONG_LINE {
            *holds = false;
            told("a long line arrives", true);
        }
    }
}

/// The program, given its arguments: a test binary that is its own fake agent runs it on the arguments it was started with.
pub fn run(args: Vec<String>) {
    // The official server has no version flag: it refuses one it does not know.
    if official() && args.iter().any(|arg| arg == "--version") {
        log("version");
        eprintln!("unknown flag: --version");
        std::process::exit(1);
    }
    if official() {
        let variable = |name: &str| std::env::var(name).unwrap_or_default();
        log(&format!(
            "official args={} GEMINI_HOME={} AGY_ACP_FORCE_FILE_STORAGE={}",
            args.join(" "),
            variable("GEMINI_HOME"),
            variable("AGY_ACP_FORCE_FILE_STORAGE")
        ));
        // What its `webbrowser` would run in place of the system's browser.
        log(&format!("official browser={}", variable("BROWSER")));
    }
    if args.iter().any(|arg| arg == "--version") {
        log("version");
        println!("{}", version());
        // `FAKE_AGENT_VERSION_FAILS`: a version run that prints its version and still fails, saying why on stderr.
        if let Some(why) = setting("FAKE_AGENT_VERSION_FAILS") {
            eprintln!("{why}");
            std::process::exit(2);
        }
        return;
    }
    // The `/usage` command in print mode: the account's quota (`FAKE_AGENT_USAGE`: the report's `command.data`), or
    // the command's failure (`FAKE_AGENT_USAGE_FAILS`).
    if args.iter().any(|arg| arg == "/usage") {
        log("usage");
        if let Some(why) = setting("FAKE_AGENT_USAGE_FAILS") {
            println!("{}", json!({ "status": "ERROR", "error": why }));
            std::process::exit(1);
        }
        let data: Value = setting("FAKE_AGENT_USAGE").and_then(|data| serde_json::from_str(&data).ok()).unwrap_or_else(|| {
            json!({ "groups": [{ "name": "Gemini Models", "buckets": [
                { "id": "gemini-weekly", "name": "Weekly Limit Remaining", "window": "weekly", "remaining_fraction": 0.75, "reset_time": "2030-01-08T00:00:00Z" },
                { "id": "gemini-5h", "name": "Five Hour Limit Remaining", "window": "5h", "remaining_fraction": 0.5, "reset_time": "2030-01-01T05:00:00Z" },
            ] }] })
        });
        println!("{}", json!({ "conversation_id": "", "status": "SUCCESS", "num_turns": 0, "command": { "name": "usage", "data": data } }));
        return;
    }
    match args.first().map(String::as_str) {
        // A child of the agent: it does nothing until its process tree is ended.
        Some("idle") => {
            let _lock = acquire_helper_lock_and_signal_ready();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        // A helper child that holds an unpacked file open and outlives the parent server after EOF.
        Some("idle-hold") => {
            let hold_path = args.get(1).expect("hold path");
            let eof_marker = args.get(2).expect("eof marker");
            let mode = args.get(3).map(String::as_str).unwrap_or("hang");
            let _held = std::fs::File::open(hold_path).ok();
            let _lock = acquire_helper_lock_and_signal_ready();
            while !std::path::Path::new(eof_marker).exists() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            if let Some(gate) = mode.strip_prefix("until:") {
                while !std::path::Path::new(gate).exists() {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
                return;
            }
            loop {
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        }
        // The stdio end of a session's tool server, as the daemon's own program runs it.
        Some("mcp-bridge") => return mixdog_acp::mcp_bridge::run().unwrap(),
        Some("update") => return update(),
        Some("install-into") => return install(&args[1]),
        Some("acp") if args.iter().any(|arg| arg == "--login") => return login(),
        _ => {}
    }
    log("start acp");
    // The official server's build unpacks itself into its temporary folder, and leaves what it unpacked when it is ended
    // by force. Only a folder of Mixdog's own is unpacked into: a check runs the server in the system's.
    let mut unpacked_file = None;
    let mut eof_marker = None;
    if official() {
        let temp = std::env::var("TEMP").unwrap_or_default();
        log(&format!("official temp={temp}"));
        let temp = std::path::Path::new(&temp);
        if temp.file_name().and_then(|name| name.to_str()).is_some_and(|name| name.starts_with("pid-")) {
            std::fs::create_dir_all(temp.join("_MEIfake")).unwrap();
            let packed = temp.join("_MEIfake").join("base_library.zip");
            std::fs::write(&packed, "unpacked").unwrap();
            unpacked_file = Some(packed);
            eof_marker = Some(temp.join("_eof_marker"));
        }
    }
    // `FAKE_AGENT_CHILD_PID_FILE`: the agent has a child of its own, which holds an exclusive lock on `<file>.lock`
    // and whose pid it writes to `<file>` once locked.
    if let Some(file) = setting("FAKE_AGENT_CHILD_PID_FILE") {
        let lock = format!("{file}.lock");
        let mut child = std::process::Command::new(std::env::current_exe().unwrap())
            .env("FAKE_AGENT_HELPER_LOCK", &lock)
            .stdout(std::process::Stdio::piped())
            .arg("idle")
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().expect("helper stdout piped");
        let mut ready = String::new();
        std::io::BufReader::new(stdout).read_line(&mut ready).expect("read helper readiness");
        assert_eq!(ready.trim(), "ready", "helper must report lock readiness before publishing pid");
        std::fs::write(file, child.id().to_string()).unwrap();
    }
    // `FAKE_AGENT_CHILD_PID_DIR`: each server process spawns an idle helper child (like `localharness_external.exe`),
    // holds an exclusive lock on `<dir>/<stem>.server.lock` while its helper locks `<dir>/<stem>.helper.lock`, writes
    // `<server_pid>:<child_pid>` into `<dir>/<stem>.pid`, and reaps the helper on clean stdin EOF exit unless
    // `FAKE_AGENT_ORPHAN_HELPER` asks the root to exit leaving the helper alive holding its unpacked file.
    let orphan_mode = setting("FAKE_AGENT_ORPHAN_HELPER");
    let mut _server_lock = None;
    let mut managed_helper = setting("FAKE_AGENT_CHILD_PID_DIR").map(|dir| {
        let dir = std::path::Path::new(&dir);
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        let stem = format!("{}-{nanos}", std::process::id());
        _server_lock = Some(lock_file(&dir.join(format!("{stem}.server.lock"))));
        let helper_lock = dir.join(format!("{stem}.helper.lock"));
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.env("FAKE_AGENT_HELPER_LOCK", &helper_lock).stdout(std::process::Stdio::piped());
        if let (Some(mode), Some(packed), Some(marker)) = (orphan_mode.as_deref(), unpacked_file.as_ref(), eof_marker.as_ref()) {
            cmd.arg("idle-hold").arg(packed).arg(marker).arg(mode);
        } else {
            cmd.arg("idle");
        }
        let mut child = cmd.spawn().unwrap();
        let stdout = child.stdout.take().expect("helper stdout piped");
        let mut ready = String::new();
        std::io::BufReader::new(stdout).read_line(&mut ready).expect("read helper readiness");
        assert_eq!(ready.trim(), "ready", "helper must report lock readiness before publishing pid");
        let path = dir.join(format!("{stem}.pid"));
        std::fs::write(path, format!("{}:{}", std::process::id(), child.id())).unwrap();
        child
    });
    let mut agent = Agent::default();
    let mut input = std::io::stdin().lock();
    let mut holds_long = setting("FAKE_AGENT_HOLD_LONG").is_some();
    while let Some(line) = next_line(&mut input, &mut holds_long) {
        if let Ok(message) = serde_json::from_slice::<Value>(&line) {
            agent.handle(&message);
        }
    }
    if official() {
        log("eof");
        if setting("FAKE_AGENT_HOLD_EOF").is_some() {
            told(&format!("held eof {}", std::process::id()), true);
        }
        // `FAKE_AGENT_LINGERS`: a server that goes on for a while after the end of its input.
        if setting("FAKE_AGENT_LINGERS").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(30));
        }
    }
    if orphan_mode.is_some() {
        if let Some(marker) = eof_marker {
            let _ = std::fs::write(marker, "eof");
        }
        // Intentionally leave the helper child running after the root exits so tests cover post-root tree reaping.
        let _ = managed_helper.take();
    } else if let Some(mut helper) = managed_helper.take() {
        let _ = helper.kill();
        let _ = helper.wait();
    }
}

fn lock_file(path: &std::path::Path) -> std::fs::File {
    let file = std::fs::OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).unwrap();
    file.lock().unwrap();
    file
}

fn acquire_helper_lock_and_signal_ready() -> Option<std::fs::File> {
    let path = setting("FAKE_AGENT_HELPER_LOCK")?;
    let lock = lock_file(std::path::Path::new(&path));
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "ready");
    let _ = out.flush();
    Some(lock)
}
