//! One user's machine for the restart tests: the built `mixdogd` in the folders `server-ensure` lays out, started on them as
//! often as a test wants, each ended by the system's kill; and the conversations its client reads.

use std::path::Path;
use std::path::PathBuf;
use std::process::Child;
use std::process::Command;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use base64::Engine;
use mixdog_app_server_client::CallOptions;
use mixdog_app_server_client::ConnectOptions;
use mixdog_app_server_client::ProtocolClient;
use mixdog_app_server_client::ResumeWindow;
use mixdog_app_server_client::RpcNotification;
use mixdog_app_server_client::Target;
use mixdog_app_server_client::ThreadId;
use mixdog_app_server_client::ThreadReducer;
use mixdog_app_server_client::connect;
use mixdog_app_server_client::ws::DiscoveryResolver;
use mixdog_app_server_client::ws::WsConnector;
use mixdog_daemon_lifecycle::program_folder::ProgramFolder;
use mixdog_daemon_lifecycle::server_ensure::BINARY_NAME;
use mixdog_daemon_lifecycle::server_ensure::RemotePaths;
use mixdog_store::framing;
use mixdog_store::schema::frame::ORDINAL_DIGITS;
use serde_json::Value;
use serde_json::json;

use super::model::Ask;
use super::model::Model;
use super::model::Reply;

/// Only ends a wait whose state never comes; none is waited out in a run that passes.
const NEVER: Duration = Duration::from_secs(90);
/// How often a state that sends no event is looked at.
const LOOK: Duration = Duration::from_millis(20);

pub const PROVIDER: &str = "anthropic";
pub const MODEL: &str = "claude-sonnet-4-6";

/// The feed of a conversation as it came, for what a client was shown.
struct Feed;

impl ThreadReducer for Feed {
    fn initial(&self, snapshot: &Value) -> Value {
        json!([snapshot.to_string()])
    }

    fn apply(&self, state: &Value, notification: &RpcNotification) -> Value {
        let mut seen = state.as_array().cloned().unwrap_or_default();
        seen.push(Value::from(format!("{notification:?}")));
        Value::from(seen)
    }
}

/// What `look` finds, looked for until it is there.
pub async fn until<T>(what: &str, mut look: impl AsyncFnMut() -> Option<T>) -> T {
    let began = Instant::now();
    loop {
        if let Some(found) = look().await {
            return found;
        }
        assert!(began.elapsed() < NEVER, "never came: {what}");
        tokio::time::sleep(LOOK).await;
    }
}

pub struct Machine {
    pub model: Model,
    pub project: PathBuf,
    pub paths: RemotePaths,
    // Last: what runs from the folder is ended, then the folder goes.
    home: ProgramFolder,
}

impl Machine {
    /// `settings` are merged into the config's `agent` part.
    pub fn new(settings: Value, answers: impl Fn(&Ask) -> Reply + Send + Sync + 'static) -> Self {
        let home = ProgramFolder::new(&mixdog_testkit::target_tmpdir!(), "core-restarts-");
        let paths = RemotePaths::new(home.path());
        let project = home.path().join("project");
        for dir in [&paths.data_dir, &paths.runtime_root, &project] {
            std::fs::create_dir_all(dir).expect("a folder of the machine");
        }
        let model = Model::start(answers);
        let route = json!({ "provider": PROVIDER, "model": MODEL });
        let mut agent = json!({
            "builtins": {},
            "providers": { PROVIDER: { "enabled": true, "baseURL": model.base_url() } },
            "presets": [{ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": PROVIDER, "model": MODEL }],
            "default": "workflow-lead",
            "enabledAgents": ["worker", "explore"],
            "agents": { "worker": route, "explore": route },
            "mcpServers": {},
            "onboarding": { "completed": true, "version": 1, "completedAt": "2026-01-01T00:00:00.000Z" },
        });
        agent.as_object_mut().expect("an object").extend(settings.as_object().expect("the settings").clone());
        std::fs::write(paths.data_dir.join("mixdog-config.json"), json!({ "defaultsVersion": 3, "agent": agent }).to_string()).expect("the config");
        let machine = Self { model, project, paths, home };
        machine.install("one");
        machine
    }

    fn install_id(build: &str) -> String {
        format!("{}-{build}", mixdog_cli::VERSION)
    }

    /// The program as an installer leaves it for `build`.
    pub fn install(&self, build: &str) {
        let dir = self.paths.versions.join(Self::install_id(build));
        std::fs::create_dir_all(&dir).expect("the version's folder");
        self.home.place(&PathBuf::from(mixdog_testkit::bin_exe!("mixdogd")), &dir.join(BINARY_NAME).to_string_lossy());
        let package = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../..").canonicalize().expect("the package root");
        std::fs::write(dir.join("js-runtime.json"), json!({ "program": "node", "packageRoot": package }).to_string()).expect("js-runtime.json");
        let marker = json!({ "version": mixdog_cli::VERSION, "build": build, "sha256": "", "installedAt": 0 });
        std::fs::write(dir.join(".install-complete"), marker.to_string()).expect("the marker");
    }

    /// `mixdogd` of `build` with this machine's folders, none of the user's own settings or keys, and no way to the network.
    fn program(&self, build: &str) -> Command {
        let mut command = Command::new(self.paths.versions.join(Self::install_id(build)).join(BINARY_NAME));
        for (name, _) in std::env::vars_os() {
            let text = name.to_string_lossy().to_uppercase();
            if text.starts_with("MIXDOG_") || text.ends_with("_API_KEY") || text.ends_with("_PROXY") {
                command.env_remove(&name);
            }
        }
        let home = self.home.path();
        let log = std::fs::OpenOptions::new().create(true).append(true).open(self.log()).expect("the log");
        command
            .current_dir(home)
            .envs([
                ("MIXDOG_RUNTIME_ROOT", self.paths.runtime_root.as_path()),
                ("MIXDOG_HOME", self.paths.mixdog_home.as_path()),
                ("MIXDOG_CONFIG_DIR", self.paths.mixdog_home.as_path()),
                ("MIXDOG_DATA_DIR", self.paths.data_dir.as_path()),
                ("HOME", home),
                ("USERPROFILE", home),
            ])
            .envs([
                ("ANTHROPIC_API_KEY", "a-key"),
                ("HTTP_PROXY", "http://127.0.0.1:1"),
                ("HTTPS_PROXY", "http://127.0.0.1:1"),
                ("NO_PROXY", "127.0.0.1,localhost"),
                ("MIXDOG_DISABLE_MCP", "1"),
                ("MIXDOG_DISABLE_SKILLS", "1"),
                ("MIXDOG_DAEMON_SKIP_MEMORY", "1"),
                ("MIXDOG_DISABLE_CHANNEL_START", "1"),
                ("MIXDOG_SKIP_USER_DATA_BACKUP", "1"),
                ("MIXDOG_DISABLE_STAGED_INSTALL", "1"),
                ("MIXDOG_DISABLE_STAGED_SWAP", "1"),
                ("MIXDOG_FEATURE_WEB_SEARCH", "0"),
                ("MIXDOG_FEATURE_MEMORY", "0"),
                ("MIXDOG_DISABLE_PROVIDER_WARMUP", "1"),
                ("MIXDOG_DISABLE_MODEL_PREFETCH", "1"),
                ("MIXDOG_DISABLE_MODEL_CATALOG_WARMUP", "1"),
                ("RUST_BACKTRACE", "0"),
            ])
            .stdin(Stdio::null())
            .stdout(log.try_clone().expect("the log"))
            .stderr(log);
        #[cfg(windows)]
        std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000);
        command
    }

    fn log(&self) -> PathBuf {
        self.home.path().join("core.log")
    }

    /// Starts a core on the machine's folders and connects to it.
    pub async fn start(&self) -> Core {
        self.start_with(&[]).await
    }

    pub async fn start_with(&self, env: &[(&str, &str)]) -> Core {
        let child = self.spawn(env);
        self.connect(Some(child)).await
    }

    pub fn spawn(&self, env: &[(&str, &str)]) -> Child {
        self.program("one").arg("serve").envs(env.iter().copied()).spawn().expect("mixdogd starts")
    }

    /// What `server-ensure` says when asked for a core of `build`: its report, or the token of the work it would end.
    pub async fn ensure(&self, build: &str, confirm: Option<&str>) -> Result<Value, String> {
        let args = json!({
            "mode": "ensure", "installId": Self::install_id(build), "version": mixdog_cli::VERSION, "build": build,
            "modelLogin": "server", "confirmToken": confirm,
        });
        let out = self.home.path().join("ensure.out");
        // A file, no pipe: the core it starts inherits its handles and would keep a pipe open.
        let file = std::fs::File::create(&out).expect("the output's file");
        let mut command = self.program(build);
        command.arg("server-ensure").arg(base64::engine::general_purpose::STANDARD.encode(args.to_string())).stdout(file);
        let status = tokio::task::spawn_blocking(move || command.status()).await.expect("the wait").expect("server-ensure runs");
        let said = std::fs::read_to_string(&out).expect("the output");
        let line = |tag: &str| said.lines().find_map(|line| line.strip_prefix(tag)).map(|json| serde_json::from_str::<Value>(json).expect("json"));
        if let Some(report) = line("MIXDOG_RESULT ") {
            return Ok(report);
        }
        let drain = line("MIXDOG_DRAIN ").unwrap_or_else(|| panic!("server-ensure ended with {status}: {said}\n{}", self.logged()));
        Err(drain["confirmToken"].as_str().expect("a token").to_owned())
    }

    /// Another program has the process ids the last core and its commands had: every record of one names a process started now, as a
    /// process that got such an id was started after its former holder ended. This test's own may have started within the same tick of
    /// the system's clock as the core, which no process with a reused id can have. It waits for this test to end, or ends with the folder.
    pub fn reuse_process_ids(&self) {
        let test = mixdog_daemon_lifecycle::verdict::current_identity().expect("this process");
        let mut command = self.program("one");
        command.args(["ctl", "wait-exit", "--pid", &test.pid.to_string(), "--start-time", &test.start_ms.to_string()]);
        let other = command.spawn().expect("the other program starts").id();
        let (mut commands, mut agents) = (0, 0);
        for path in files(&self.paths.data_dir) {
            let Ok(mut bytes) = std::fs::read(&path) else { continue };
            if path.to_string_lossy().ends_with(".owner.json") {
                let mut record: Value = serde_json::from_slice(&bytes).expect("a command's record");
                assert!(record["pidStart"].is_string(), "the record names no start of its process: {record}");
                record["pid"] = json!(other);
                std::fs::write(&path, record.to_string()).expect("a command's record");
                commands += 1;
            } else if rename_worker(&mut bytes, other) {
                std::fs::write(&path, bytes).expect("a session's log");
                agents += 1;
            }
        }
        assert_eq!((commands, agents), (1, 1), "the records of the command and of the agent");
    }

    /// Waits until the owner of the background command has stored how it ended: only then does its record say it finished. The core
    /// that finds the command cut does that beside its start, and such an end wakes no turn, so a message sent before it hears nothing.
    pub async fn command_end_stored(&self) {
        until("the command's end in its owner's conversation", async || {
            let records: Vec<PathBuf> = files(&self.paths.data_dir).into_iter().filter(|path| path.to_string_lossy().ends_with(".owner.json")).collect();
            let finished = |path: &PathBuf| {
                std::fs::read(path).ok().and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok()).is_some_and(|record| record["state"] == "finished")
            };
            (!records.is_empty() && records.iter().all(finished)).then_some(())
        })
        .await;
    }

    /// Connects to the core that serves; `child` when the test started it itself.
    pub async fn connect(&self, mut child: Option<Child>) -> Core {
        let pid = child.as_ref().map(Child::id);
        let discovery = self.paths.runtime_root.join(mixdog_app_server_client::discovery::DISCOVERY_FILE);
        until("a core that serves", async || {
            if let Some(child) = &mut child
                && let Some(ended) = child.try_wait().expect("the core's state")
            {
                panic!("the core ended before it served ({ended}):\n{}", self.logged());
            }
            let found: Value = serde_json::from_slice(&std::fs::read(&discovery).ok()?).ok()?;
            (found.pointer("/core/state") == Some(&json!("serving")) && pid.is_none_or(|pid| found["pid"] == json!(pid))).then_some(())
        })
        .await;
        let info = serde_json::from_value(json!({ "name": "mixdog-tui", "version": mixdog_cli::VERSION, "kind": "tui" })).expect("the client's name");
        let connector = Arc::new(WsConnector::new(Arc::new(DiscoveryResolver::new(discovery))));
        let options = ConnectOptions { thread_reducer: Some(Arc::new(Feed)), ..ConnectOptions::new(Target { id: "local".to_owned() }, connector, info) };
        let client = connect(options).await.expect("the core takes the client");
        client.subscribe_app().await.expect("the app feed");
        Core { child, client: Arc::new(client) }
    }

    /// The end of what the cores wrote.
    pub fn logged(&self) -> String {
        let text = String::from_utf8_lossy(&std::fs::read(self.log()).unwrap_or_default()).into_owned();
        let lines: Vec<&str> = text.lines().collect();
        lines[lines.len().saturating_sub(40)..].join("\n")
    }
}

fn files(dir: &Path) -> Vec<PathBuf> {
    // A folder a running core removes under the walk holds nothing.
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries.flat_map(|entry| if entry.file_type().is_ok_and(|kind| kind.is_dir()) { files(&entry.path()) } else { vec![entry.path()] }).collect()
}

/// Appends to a session's log that its agent's row names the process `pid`, when the log holds such a row; whether it does.
fn rename_worker(log: &mut Vec<u8>, pid: u32) -> bool {
    let first = log.get(..ORDINAL_DIGITS).and_then(|digits| u64::from_str_radix(std::str::from_utf8(digits).ok()?, 16).ok());
    let Some(first) = first else { return false };
    let frames = framing::scan(log, 0, 0, first).frames;
    let holds = |frame: &framing::Committed| String::from_utf8_lossy(frame.payload(log)).contains("\"runtimeStart\":\"");
    let Some(last) = frames.last().filter(|_| frames.iter().any(holds)).map(|frame| frame.ordinal) else { return false };
    let change = json!({ "set": {}, "unset": [], "patch": { "worker": { "set": { "runtimePid": pid }, "unset": [] } } });
    log.truncate(framing::written_end(log));
    framing::encode_into(log, last + 1, json!({ "k": "meta", "change": { "inline": change } }).to_string().as_bytes());
    true
}

impl Drop for Machine {
    fn drop(&mut self) {
        if std::thread::panicking() {
            eprintln!("what the cores wrote:\n{}", self.logged());
        }
    }
}

pub struct Core {
    child: Option<Child>,
    pub client: Arc<dyn ProtocolClient>,
}

impl Core {
    /// The core ended itself, at the point it was started to crash at.
    pub async fn crashed(mut self) {
        crashed(self.child.take().expect("a core the test started")).await;
        self.client.close().await;
    }

    /// The system's kill, as a crash or a power cut ends it: nothing of it is asked or told.
    pub async fn kill(mut self) {
        let mut child = self.child.take().expect("a core the test started");
        child.kill().expect("the core is killed");
        child.wait().expect("the core is gone");
        self.client.close().await;
    }

    pub async fn call(&self, method: &str, params: Value) -> Value {
        self.client.call_raw(method, params.clone(), CallOptions::default()).await.unwrap_or_else(|error| panic!("{method} {params}: {error:?}"))
    }

    pub async fn conversation(&self, machine: &Machine) -> ThreadId {
        let started = self
            .call(
                "thread/start",
                json!({
                    "kind": "project", "projectPath": machine.project,
                    "draft": { "route": { "provider": PROVIDER, "model": MODEL } },
                    "session": { "toolProfile": "interactive", "toolMode": "full" },
                }),
            )
            .await;
        ThreadId::from(started["thread"]["id"].as_str().expect("the thread's id"))
    }

    /// The conversation as a person who opens it does.
    pub async fn open(&self, thread: &ThreadId) {
        self.client.resume_thread(thread, ResumeWindow::LastItems { last_items: 50 }).await.expect("the conversation opens");
    }

    /// Waits until the open conversation showed `text`.
    pub async fn shows(&self, thread: &ThreadId, text: &str) {
        until(text, async || self.client.store().thread(thread.as_str())?.state.to_string().contains(text).then_some(())).await;
    }

    pub async fn send(&self, thread: &ThreadId, prompt: &str) -> Value {
        self.call("turn/start", json!({ "threadId": thread, "input": { "prompt": prompt } })).await
    }

    /// The conversation as the model reads it: a line per message, `role: text`, its calls by name.
    pub async fn told(&self, thread: &ThreadId) -> Vec<String> {
        let read = self.call("thread/modelMessages/list", json!({ "threadId": thread, "start": 0 })).await;
        let message = |row: &Value| {
            let text = match &row["content"] {
                Value::String(text) => text.clone(),
                Value::Null => String::new(),
                parts => parts.to_string(),
            };
            format!("{}: {text}", row["role"].as_str().unwrap_or_default())
        };
        read["messages"].as_array().expect("the messages").iter().map(message).collect()
    }

    /// The conversation once `holds` of it.
    pub async fn told_when(&self, thread: &ThreadId, what: &str, holds: impl Fn(&[String]) -> bool) -> Vec<String> {
        let began = Instant::now();
        loop {
            let told = self.told(thread).await;
            if holds(&told) {
                return told;
            }
            assert!(
                began.elapsed() < NEVER,
                "never came: {what}\n{}",
                told.iter().map(|line| line.chars().take(400).collect::<String>()).collect::<Vec<_>>().join("\n")
            );
            tokio::time::sleep(LOOK).await;
        }
    }

    /// The cards of agents and background calls that ended, as the conversation's reader is shown them.
    pub async fn ends_shown(&self, thread: &ThreadId) -> Vec<Value> {
        let shown = self.call("thread/items/list", json!({ "threadId": thread, "limit": 200 })).await;
        let ends = |item: &&Value| item.to_string().contains("\"failed\"");
        shown["data"].as_array().expect("the items").iter().filter(ends).cloned().collect()
    }

    /// How many turns of the conversation its reader is shown as cut.
    pub async fn cuts(&self, thread: &ThreadId) -> usize {
        let shown = self.call("thread/items/list", json!({ "threadId": thread, "limit": 200 })).await;
        shown["data"].as_array().expect("the items").iter().filter(|item| item["type"] == "turnEnd" && item["status"] == "cancelled").count()
    }
}

/// Waits until `core` ended itself.
pub async fn crashed(mut core: Child) {
    until("the core's crash", async || core.try_wait().expect("the core's state")).await;
}

/// How many of `lines` hold `text`.
pub fn count(lines: &[String], text: &str) -> usize {
    lines.iter().filter(|line| line.contains(text)).count()
}
